//! `#[tauri::command]` handlers for the settings and history windows.
//!
//! Every command returns `Result<T, String>`: the error is a user-facing
//! message the UI shows as is. DTOs serialize in camelCase, matching the
//! settings schema. `src/api.ts` mirrors these signatures.
//!
//! - Commands that block for a noticeable time (model download, microphone
//!   test, device enumeration) are `async` and keep the work off the main
//!   thread. The rest are quick and run synchronously.
//! - API keys go in and never come back out: only `has_api_key` reports
//!   whether one is set.
//! - Every save goes through [`AppState::persist`] (atomic write, then apply)
//!   while holding the save lock, so concurrent saves can't interleave.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use openwispr_core::models::{self, ModelInfo, Platform};
use openwispr_core::settings::is_english_only_model;
use openwispr_core::{HistoryEntry, Recorder, Settings};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::audio::{self, CpalRecorder};
use crate::secrets::{self, Provider};
use crate::state::{self, hotkey, AppState, MODEL_PROGRESS_EVENT};

/// Minimum interval between `model://progress` events (the final one is
/// always sent).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Length of the microphone test capture.
const MIC_TEST_DURATION: Duration = Duration::from_millis(1500);

/// Settings plus the startup load warning (corrupt or newer file), which
/// stays until the next successful save.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    pub settings: Settings,
    pub warning: Option<String>,
}

/// One manifest model with its local state.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDto {
    pub id: String,
    pub size_bytes: u64,
    /// ISO language codes, or `"*"` for multilingual models.
    pub languages: Vec<String>,
    /// English-only models force `stt.language = "en"`.
    pub english_only: bool,
    /// Recommended for desktop in the manifest.
    pub recommended: bool,
    pub installed: bool,
    pub downloading: bool,
}

/// Payload of `model://progress`. `downloaded` never decreases.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProgress {
    pub id: String,
    pub downloaded: u64,
    pub total: u64,
}

/// Result of [`test_microphone`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicLevel {
    /// Peak absolute sample in `0.0..=1.0`.
    pub peak: f32,
    pub duration_ms: u64,
}

fn snapshot(state: &AppState) -> SettingsSnapshot {
    SettingsSnapshot {
        settings: state.settings(),
        warning: state.load_warning(),
    }
}

fn model_dto(state: &AppState, info: &ModelInfo) -> ModelDto {
    ModelDto {
        id: info.id.clone(),
        size_bytes: info.size_bytes,
        languages: info.languages.clone(),
        english_only: is_english_only_model(&info.id),
        recommended: info.recommended_for.contains(&Platform::Desktop),
        installed: state.is_installed(info),
        downloading: state.is_downloading(&info.id),
    }
}

fn find_model(id: &str) -> Result<&'static ModelInfo, String> {
    models::find(id).map_err(|err| err.to_string())
}

fn provider(id: &str) -> Result<Provider, String> {
    id.parse::<Provider>().map_err(|err| err.to_string())
}

fn join_error(err: impl std::fmt::Display) -> String {
    format!("The background task failed: {err}")
}

// ---------------------------------------------------------------------------
// Settings and hotkey
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> SettingsSnapshot {
    snapshot(&state)
}

/// Validates, saves atomically and applies `settings`. Returns the saved
/// (normalized) document. A changed hotkey is registered first; if that
/// fails nothing is saved and the old hotkey stays active.
#[tauri::command]
pub fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<SettingsSnapshot, String> {
    let mut settings = settings;
    state::validate(&mut settings)?;

    let _saving = state.lock_saves();
    let previous = state.settings();
    let hotkey_changed = settings.hotkey != previous.hotkey;
    // While suspended, the new combo is registered by `resume_hotkey`.
    let swap = |accelerator: &str| -> Result<(), String> {
        let mut registration = state.lock_hotkey();
        if registration.suspended {
            Ok(())
        } else {
            registration.replace(&app, accelerator)
        }
    };
    if hotkey_changed {
        swap(&settings.hotkey)?;
    }
    if let Err(err) = state.persist(settings) {
        if hotkey_changed {
            if let Err(revert) = swap(&previous.hotkey) {
                tracing::warn!(error = %revert, "couldn't restore the previous hotkey");
            }
        }
        return Err(err);
    }
    #[cfg(desktop)]
    crate::tray::sync_engine(&app, state.settings().stt.engine);
    Ok(snapshot(&state))
}

/// Registers `accelerator` as the dictation hotkey, then releases the old
/// one, and saves it. On a conflict the old binding keeps working and the
/// error says so. Also ends a suspension.
#[tauri::command]
pub fn set_hotkey(
    app: AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> Result<SettingsSnapshot, String> {
    let accelerator = accelerator.trim().to_owned();
    hotkey::parse(&accelerator)?;

    let _saving = state.lock_saves();
    let mut settings = state.settings();
    let previous = std::mem::replace(&mut settings.hotkey, accelerator.clone());
    state.lock_hotkey().replace(&app, &accelerator)?;
    if let Err(err) = state.persist(settings) {
        if let Err(revert) = state.lock_hotkey().replace(&app, &previous) {
            tracing::warn!(error = %revert, "couldn't restore the previous hotkey");
        }
        return Err(err);
    }
    Ok(snapshot(&state))
}

/// Unregisters the hotkey while Settings captures a new combo, so the keys
/// reach the webview. A recording in progress is discarded (its key-up
/// would never arrive).
#[tauri::command]
pub fn suspend_hotkey(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    state.cancel_recording();
    state.lock_hotkey().suspend(&app)
}

/// Re-registers the saved hotkey after [`suspend_hotkey`]. Safe to call when
/// it isn't suspended.
#[tauri::command]
pub fn resume_hotkey(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let accelerator = state.settings().hotkey;
    state.lock_hotkey().resume(&app, &accelerator)
}

// ---------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------

/// Input device names, as stored in `inputDevice`.
#[tauri::command]
pub async fn list_input_devices() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(audio::list_input_devices)
        .await
        .map_err(join_error)?
        .map_err(|err| err.to_string())
}

static MIC_TEST_RUNNING: AtomicBool = AtomicBool::new(false);

/// Clears [`MIC_TEST_RUNNING`] when the test ends, however it ends.
struct MicTestGuard;

impl Drop for MicTestGuard {
    fn drop(&mut self) {
        MIC_TEST_RUNNING.store(false, Ordering::Release);
    }
}

/// Records [`MIC_TEST_DURATION`] from `device` (`null` = system default)
/// and returns the peak level. The audio is discarded.
#[tauri::command]
pub async fn test_microphone(
    state: State<'_, AppState>,
    device: Option<String>,
) -> Result<MicLevel, String> {
    if state.is_busy() {
        return Err("Finish the current dictation before testing the microphone.".into());
    }
    if MIC_TEST_RUNNING.swap(true, Ordering::AcqRel) {
        return Err("A microphone test is already running.".into());
    }
    let _guard = MicTestGuard;

    let device = device
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    let clip = tauri::async_runtime::spawn_blocking(move || {
        let mut recorder = CpalRecorder::new(device);
        recorder.start()?;
        std::thread::sleep(MIC_TEST_DURATION);
        recorder.stop()
    })
    .await
    .map_err(join_error)?
    .map_err(|err| err.to_string())?;

    Ok(MicLevel {
        peak: peak(&clip.samples),
        duration_ms: clip.duration_ms(),
    })
}

/// Peak absolute sample, clamped to `0.0..=1.0`. NaN samples are ignored.
fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0_f32, |max, sample| max.max(sample.abs()))
        .min(1.0)
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

/// Every manifest model, with its installed and downloading flags.
#[tauri::command]
pub fn list_models(state: State<'_, AppState>) -> Vec<ModelDto> {
    models::all_models()
        .iter()
        .map(|info| model_dto(&state, info))
        .collect()
}

/// Removes `id` from the in-progress set when the download ends.
struct DownloadGuard<'a> {
    state: &'a AppState,
    id: String,
}

impl<'a> DownloadGuard<'a> {
    fn start(state: &'a AppState, id: &str) -> Result<Self, String> {
        let mut downloads = state
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !downloads.insert(id.to_owned()) {
            return Err(format!("The model \"{id}\" is already downloading."));
        }
        Ok(Self {
            state,
            id: id.to_owned(),
        })
    }
}

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        self.state
            .downloads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// Downloads and SHA-256-verifies model `id`, emitting `model://progress`.
/// A hash mismatch deletes the file and returns an error. When `id` is the
/// selected local model, it is loaded in the background right away.
#[tauri::command]
pub async fn download_model(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<ModelDto, String> {
    let info = find_model(&id)?;
    let guard = DownloadGuard::start(&state, &info.id)?;

    let progress_id = info.id.clone();
    let mut last_emit: Option<Instant> = None;
    let progress = move |downloaded: u64, total: u64| {
        let now = Instant::now();
        let done = downloaded >= total;
        if done || last_emit.is_none_or(|last| now.duration_since(last) >= PROGRESS_INTERVAL) {
            last_emit = Some(now);
            let payload = ModelProgress {
                id: progress_id.clone(),
                downloaded,
                total,
            };
            if let Err(err) = app.emit(MODEL_PROGRESS_EVENT, payload) {
                tracing::debug!(error = %err, "couldn't emit model progress");
            }
        }
    };
    let result = models::download(&state.http, info, &state.models_dir, progress).await;
    drop(guard);
    result.map_err(|err| err.to_string())?;

    let settings = state.settings();
    if settings.stt.local_model == info.id {
        state.apply_engines(&settings);
        state.warm_local_model();
    }
    Ok(model_dto(&state, info))
}

/// Deletes model `id` (and any partial download).
#[tauri::command]
pub fn delete_model(state: State<'_, AppState>, id: String) -> Result<ModelDto, String> {
    let info = find_model(&id)?;
    if state.is_downloading(&info.id) {
        return Err(format!(
            "The model \"{}\" is downloading. Wait for it to finish first.",
            info.id
        ));
    }
    info.delete_from(&state.models_dir)
        .map_err(|err| err.to_string())?;
    let settings = state.settings();
    if settings.stt.local_model == info.id {
        state.apply_engines(&settings);
    }
    Ok(model_dto(&state, info))
}

// ---------------------------------------------------------------------------
// API keys
// ---------------------------------------------------------------------------

/// Stores the key for `provider` (`"openai"` or `"anthropic"`). The key is
/// never returned or logged.
#[tauri::command]
pub fn set_api_key(
    state: State<'_, AppState>,
    provider: String,
    key: String,
) -> Result<(), String> {
    secrets::set(self::provider(&provider)?, &key).map_err(|err| err.to_string())?;
    state.apply_engines(&state.settings());
    Ok(())
}

/// Whether a key is stored for `provider`. Never returns the key.
#[tauri::command]
pub fn has_api_key(provider: String) -> Result<bool, String> {
    secrets::has(self::provider(&provider)?).map_err(|err| err.to_string())
}

#[tauri::command]
pub fn delete_api_key(state: State<'_, AppState>, provider: String) -> Result<(), String> {
    secrets::delete(self::provider(&provider)?).map_err(|err| err.to_string())?;
    state.apply_engines(&state.settings());
    Ok(())
}

// ---------------------------------------------------------------------------
// History and clipboard
// ---------------------------------------------------------------------------

/// History entries, newest first.
#[tauri::command]
pub fn get_history(state: State<'_, AppState>) -> Result<Vec<HistoryEntry>, String> {
    let mut entries = state.history.list().map_err(history_error)?;
    entries.reverse();
    Ok(entries)
}

/// Deletes one entry. Returns `false` if it no longer existed.
#[tauri::command]
pub fn delete_history_entry(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    state.history.delete(&id).map_err(history_error)
}

#[tauri::command]
pub fn clear_history(state: State<'_, AppState>) -> Result<(), String> {
    state.history.clear().map_err(history_error)
}

fn history_error(err: std::io::Error) -> String {
    format!("Couldn't access the history file: {err}")
}

/// Copies `text` to the clipboard (History "Copy"). The webview has no
/// clipboard permission of its own.
#[tauri::command]
pub fn copy_text(app: AppHandle, text: String) -> Result<(), String> {
    app.clipboard()
        .write_text(text)
        .map_err(|err| format!("Couldn't copy to the clipboard: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_is_clamped_and_ignores_nan() {
        assert_eq!(peak(&[]), 0.0);
        assert_eq!(peak(&[0.1, -0.5, 0.25]), 0.5);
        assert_eq!(peak(&[f32::NAN, 0.2]), 0.2);
        assert_eq!(peak(&[-3.0]), 1.0);
    }

    #[test]
    fn dtos_serialize_in_camel_case() {
        let progress = serde_json::to_value(ModelProgress {
            id: "base.en".into(),
            downloaded: 1,
            total: 2,
        })
        .unwrap();
        assert_eq!(progress["downloaded"], 1);
        let level = serde_json::to_value(MicLevel {
            peak: 0.5,
            duration_ms: 1500,
        })
        .unwrap();
        assert_eq!(level["durationMs"], 1500);
        let snapshot = serde_json::to_value(SettingsSnapshot {
            settings: Settings::default(),
            warning: None,
        })
        .unwrap();
        assert_eq!(snapshot["settings"]["hotkey"], "Ctrl+Shift+Space");
        assert!(snapshot["warning"].is_null());
    }

    #[test]
    fn model_list_covers_the_default_model() {
        let info = find_model(openwispr_core::settings::DEFAULT_LOCAL_MODEL).unwrap();
        assert!(info.recommended_for.contains(&Platform::Desktop));
        assert!(find_model("nope").is_err());
    }
}
