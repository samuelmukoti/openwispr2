//! Managed application state ([`AppState`]) and the operations the commands,
//! the hotkey handler and the tray share.
//!
//! - Settings live in memory behind an [`RwLock`] and on disk at
//!   `app_config_dir()/settings.json` (atomic writes through
//!   [`Settings::save`]). [`AppState::apply`] pushes a changed document into
//!   the recorder, hotkey machine, history store, inserter and pipeline.
//! - The pipeline owns the recorder through [`SharedRecorder`], so the state
//!   keeps its own handle to the same [`CpalRecorder`] (device changes).
//! - STT engines and the LLM cleaner are rebuilt from settings plus the
//!   keyring on every apply. A missing model or API key becomes a transcriber
//!   or cleaner that fails with the matching user-facing error, so the overlay
//!   tells the user what to fix instead of silently doing nothing.
//! - The global hotkey registration lives in [`HotkeyRegistration`]. A new
//!   combo is always registered before the old one is released, so a conflict
//!   keeps the old binding working.
//!
//! API keys are read from the keyring only when the selected engine or
//! cleanup mode needs one, and are never logged or stored here.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use openwispr_core::insert::{InsertionOptions, PasteInserter};
use openwispr_core::models::{self, ModelInfo};
use openwispr_core::pipeline::{EventHandler, Failure, FailureKind, PipelineEvent};
use openwispr_core::settings::CURRENT_VERSION;
use openwispr_core::{
    ApiKeys, AudioClip, AudioError, Cleaner, CleanupContext, CleanupError, CleanupMode, Endpoints,
    HistoryStore, HotkeyEvent, HotkeyMachine, InsertError, InsertOutcome, Inserter, Phase,
    Pipeline, ProviderFactory, Recorder, Settings, SttEngine, SttError, TranscribeOptions,
    Transcriber,
};
use tauri::{AppHandle, Manager};

use crate::audio::CpalRecorder;
use crate::insert::{EnigoKeyboard, TauriClipboard};
use crate::secrets;
use crate::stt_local::LocalWhisper;

/// Event carrying every [`PipelineEvent`] to the webviews.
pub const PIPELINE_EVENT: &str = "pipeline://state";
/// Event carrying model download progress ([`crate::commands::ModelProgress`]).
pub const MODEL_PROGRESS_EVENT: &str = "model://progress";

/// Settings file inside `app_config_dir()`.
pub const SETTINGS_FILE: &str = "settings.json";
/// History file inside `app_data_dir()`.
pub const HISTORY_FILE: &str = "history.jsonl";
/// Model directory inside `app_data_dir()`.
pub const MODELS_DIR: &str = "models";

/// Connect timeout for model downloads and provider requests. Request
/// timeouts are set per call by the provider clients.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything the commands and the hotkey handler share. Managed by Tauri
/// (`app.manage(state)`), so every field is `Send + Sync`.
pub struct AppState {
    pub settings: RwLock<Settings>,
    pub settings_path: PathBuf,
    /// Why the settings file couldn't be used at startup (corrupt, newer
    /// version, unreadable). Cleared by the next successful save.
    pub load_warning: Mutex<Option<String>>,
    pub models_dir: PathBuf,
    pub history: Arc<HistoryStore>,
    pub machine: Mutex<HotkeyMachine>,
    pub pipeline: Arc<Pipeline>,
    /// The local whisper engine for `stt.localModel`, when that model is
    /// installed. Kept across applies so the loaded model stays warm.
    pub local: RwLock<Option<Arc<LocalWhisper>>>,
    /// The recorder the pipeline uses (shared with [`SharedRecorder`]).
    pub recorder: Arc<Mutex<CpalRecorder>>,
    pub inserter: Arc<DesktopInserter>,
    /// IDs of the models currently downloading.
    pub downloads: Mutex<HashSet<String>>,
    pub hotkey: Mutex<HotkeyRegistration>,
    /// Serializes read-modify-write cycles on the settings file.
    pub save_lock: Mutex<()>,
    pub http: reqwest::Client,
    pub on_event: EventHandler,
}

impl AppState {
    /// Loads settings and builds the pipeline. `on_event` receives every
    /// pipeline event (the caller forwards them to the overlay).
    ///
    /// A corrupt or unreadable settings file never fails startup: defaults
    /// are used and the reason is kept in [`load_warning`](Self::load_warning).
    pub fn new(app: &AppHandle, on_event: EventHandler) -> Result<Self, String> {
        let paths = app.path();
        let config_dir = paths
            .app_config_dir()
            .map_err(|err| format!("Couldn't find the settings folder: {err}"))?;
        let data_dir = paths
            .app_data_dir()
            .map_err(|err| format!("Couldn't find the app data folder: {err}"))?;
        let settings_path = config_dir.join(SETTINGS_FILE);

        let (settings, warning) = match Settings::load(&settings_path) {
            Ok(loaded) => (loaded.settings, loaded.warning.map(|w| w.to_string())),
            Err(err) => {
                tracing::warn!(error = %err, "couldn't read the settings file; using defaults");
                (
                    Settings::default(),
                    Some(format!("{err} The defaults are in use.")),
                )
            }
        };

        let http = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|err| format!("Couldn't initialize the HTTP client: {err}"))?;

        let history = Arc::new(HistoryStore::new(
            data_dir.join(HISTORY_FILE),
            settings.history,
        ));
        let recorder = Arc::new(Mutex::new(new_recorder(app, &settings)));
        let inserter = Arc::new(DesktopInserter::new(
            app.clone(),
            settings.insertion.clone(),
        ));

        let forward = Arc::clone(&on_event);
        let pipeline = Pipeline::new(
            Box::new(SharedRecorder(Arc::clone(&recorder))),
            Arc::new(UnavailableTranscriber(SttError::ModelNotInstalled)),
            Arc::clone(&inserter) as Arc<dyn Inserter>,
            Arc::clone(&history) as Arc<dyn openwispr_core::HistorySink>,
            settings.clone(),
        )
        .with_event_handler(move |event| forward(event));

        let state = Self {
            machine: Mutex::new(HotkeyMachine::new(settings.activation_mode)),
            settings: RwLock::new(settings.clone()),
            settings_path,
            load_warning: Mutex::new(warning),
            models_dir: data_dir.join(MODELS_DIR),
            history,
            pipeline: Arc::new(pipeline),
            local: RwLock::new(None),
            recorder,
            inserter,
            downloads: Mutex::new(HashSet::new()),
            hotkey: Mutex::new(HotkeyRegistration::default()),
            save_lock: Mutex::new(()),
            http,
            on_event,
        };
        state.apply_engines(&settings);
        Ok(state)
    }

    /// A copy of the current settings.
    pub fn settings(&self) -> Settings {
        read(&self.settings).clone()
    }

    pub fn load_warning(&self) -> Option<String> {
        lock(&self.load_warning).clone()
    }

    /// Writes `settings` to disk atomically, then makes it current and
    /// applies it. Callers hold [`save_lock`](Self::save_lock).
    pub fn persist(&self, settings: Settings) -> Result<(), String> {
        settings.save(&self.settings_path).map_err(|err| {
            tracing::warn!(error = %err, "couldn't save settings");
            err.to_string()
        })?;
        *lock(&self.load_warning) = None;
        *write(&self.settings) = settings.clone();
        self.apply(&settings);
        Ok(())
    }

    /// Pushes `settings` into every component. The hotkey itself is changed
    /// through [`HotkeyRegistration`], not here.
    pub fn apply(&self, settings: &Settings) {
        lock(&self.recorder).set_device(settings.input_device.clone());
        lock(&self.machine).set_mode(settings.activation_mode);
        self.history.set_settings(settings.history);
        self.inserter.set_options(settings.insertion.clone());
        self.pipeline.set_settings(settings.clone());
        self.apply_engines(settings);
    }

    /// Rebuilds the transcriber, local fallback and cleaner from `settings`,
    /// the installed models and the keyring. Call after a settings change,
    /// an API key change or a model download/delete.
    pub fn apply_engines(&self, settings: &Settings) {
        let local = self.refresh_local(settings);
        let needs_keys =
            settings.stt.engine == SttEngine::Cloud || settings.cleanup.mode == CleanupMode::Llm;
        let keys = if needs_keys {
            secrets::load_api_keys()
        } else {
            ApiKeys::default()
        };
        let factory = ProviderFactory::new(self.http.clone(), keys, Endpoints::default());

        let local_dyn = local.map(|l| l as Arc<dyn Transcriber>);
        let (transcriber, fallback): (Arc<dyn Transcriber>, _) = match settings.stt.engine {
            SttEngine::Local => (
                local_dyn.unwrap_or_else(|| unavailable(SttError::ModelNotInstalled)),
                None,
            ),
            SttEngine::Cloud => match factory.transcriber(settings) {
                Ok(Some(cloud)) => (cloud, local_dyn),
                Ok(None) => (
                    local_dyn.unwrap_or_else(|| unavailable(SttError::ModelNotInstalled)),
                    None,
                ),
                // No key: say so instead of quietly falling back to local.
                Err(err) => (unavailable(err), None),
            },
        };
        let cleaner = match factory.cleaner(settings) {
            Ok(cleaner) => cleaner,
            Err(err) => Some(Arc::new(UnavailableCleaner(err)) as Arc<dyn Cleaner>),
        };

        self.pipeline.set_transcriber(transcriber);
        self.pipeline.set_local_fallback(fallback);
        self.pipeline.set_cleaner(cleaner);
    }

    /// Keeps [`local`](Self::local) in sync with `stt.localModel`: reuses
    /// the loaded engine for the same file, drops it when the model is gone.
    fn refresh_local(&self, settings: &Settings) -> Option<Arc<LocalWhisper>> {
        let mut local = write(&self.local);
        let wanted = models::find(&settings.stt.local_model)
            .ok()
            .filter(|info| info.is_installed_in(&self.models_dir))
            .map(|info| info.path_in(&self.models_dir));
        match wanted {
            None => *local = None,
            Some(path) => {
                if local.as_ref().map(|l| l.model_path()) != Some(path.as_path()) {
                    *local = Some(Arc::new(LocalWhisper::new(path)));
                }
            }
        }
        local.clone()
    }

    /// Loads the local model in the background so the first dictation
    /// doesn't wait. Does nothing when no model is installed.
    pub fn warm_local_model(&self) {
        let Some(local) = read(&self.local).clone() else {
            return;
        };
        if local.is_ready() {
            return;
        }
        tauri::async_runtime::spawn(async move {
            match local.load().await {
                Ok(()) => tracing::info!("local whisper model loaded"),
                Err(err) => tracing::warn!(error = %err, "couldn't load the local whisper model"),
            }
        });
    }

    /// `true` when `info` is installed in the models directory.
    pub fn is_installed(&self, info: &ModelInfo) -> bool {
        info.is_installed_in(&self.models_dir)
    }

    pub fn is_downloading(&self, id: &str) -> bool {
        lock(&self.downloads).contains(id)
    }

    /// `true` while a dictation is recording or processing.
    pub fn is_busy(&self) -> bool {
        lock(&self.machine).phase() != Phase::Idle
    }

    /// Discards an in-progress recording, e.g. before the hotkey is
    /// suspended (its key-up would never arrive). Processing is left alone.
    pub fn cancel_recording(&self) {
        let mut machine = lock(&self.machine);
        if matches!(machine.phase(), Phase::Recording { .. }) {
            machine.on(HotkeyEvent::Cancel, 0);
            drop(machine);
            self.pipeline.cancel();
        }
        // The key-up may never arrive once the hotkey is unregistered; clear
        // the held flag so the next press isn't treated as key-repeat.
        let mut machine = lock(&self.machine);
        if machine.is_key_down() && machine.phase() == Phase::Idle {
            machine.on(HotkeyEvent::Released, 0);
        }
    }

    /// A fatal stream error (unplugged microphone). The recorder has already
    /// cancelled the capture; return the machine to Idle and tell the user.
    fn on_recording_error(&self, err: AudioError) {
        let mut machine = lock(&self.machine);
        if matches!(machine.phase(), Phase::Recording { .. }) {
            machine.on(HotkeyEvent::Cancel, 0);
        }
        drop(machine);
        tracing::warn!(error = %err, "recording stopped by a stream error");
        (self.on_event)(&PipelineEvent::Failed(Failure {
            kind: FailureKind::Recording,
            message: err.to_string(),
        }));
    }

    /// Takes the save lock. Poisoning is ignored: the guarded data is `()`.
    pub fn lock_saves(&self) -> MutexGuard<'_, ()> {
        lock(&self.save_lock)
    }

    pub fn lock_hotkey(&self) -> MutexGuard<'_, HotkeyRegistration> {
        lock(&self.hotkey)
    }
}

/// Builds the recorder with level and error callbacks that look the state up
/// at call time (the pipeline doesn't exist yet when the recorder is built).
fn new_recorder(app: &AppHandle, settings: &Settings) -> CpalRecorder {
    let level_app = app.clone();
    let error_app = app.clone();
    CpalRecorder::new(settings.input_device.clone())
        .with_level_callback(move |level| {
            if let Some(state) = level_app.try_state::<AppState>() {
                state.pipeline.report_level(level);
            }
        })
        .with_error_callback(move |err| {
            if let Some(state) = error_app.try_state::<AppState>() {
                state.on_recording_error(err);
            }
        })
}

/// Settings version and validation shared by every command that saves.
///
/// Normalizes what [`Settings::validate`] fixes (English-only models force
/// `en`, the restore delay is clamped) and rejects values the app can't use.
pub fn validate(settings: &mut Settings) -> Result<(), String> {
    settings.version = CURRENT_VERSION;
    settings.validate();
    settings.hotkey = settings.hotkey.trim().to_owned();
    hotkey::parse(&settings.hotkey)?;
    models::find(&settings.stt.local_model).map_err(|err| err.to_string())?;
    if settings.stt.language.trim().is_empty() {
        return Err("Choose a transcription language (or \"auto\").".into());
    }
    if settings.max_recording_seconds == 0 {
        return Err("The maximum recording length must be at least 1 second.".into());
    }
    if settings.cleanup.timeout_ms == 0 {
        return Err("The cleanup timeout must be at least 1 ms.".into());
    }
    settings.input_device = settings
        .input_device
        .take()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    Ok(())
}

/// Which accelerator is registered with the OS, and whether the hotkey is
/// suspended while Settings captures a new combo.
#[derive(Debug, Default)]
pub struct HotkeyRegistration {
    /// The accelerator currently registered, exactly as stored in settings.
    pub active: Option<String>,
    pub suspended: bool,
}

impl HotkeyRegistration {
    /// Registers `accelerator`, then unregisters the previous one. If the
    /// new combo can't be registered (taken by another app), the previous
    /// binding stays active and the error is returned.
    pub fn replace(&mut self, app: &AppHandle, accelerator: &str) -> Result<(), String> {
        let new = hotkey::parse(accelerator)?;
        let old = self.active.clone();
        let same = old
            .as_deref()
            .and_then(|old| hotkey::parse(old).ok())
            .is_some_and(|old| old == new);
        if !same {
            hotkey::register(app, accelerator).map_err(|err| match &old {
                Some(old) => format!("{err} {old} is still active."),
                None => err,
            })?;
            if let Some(old) = &old {
                if let Err(err) = hotkey::unregister(app, old) {
                    tracing::warn!(error = %err, "couldn't unregister the previous hotkey");
                }
            }
        }
        self.active = Some(accelerator.to_owned());
        self.suspended = false;
        Ok(())
    }

    /// Unregisters the active hotkey so the combo reaches the webview.
    pub fn suspend(&mut self, app: &AppHandle) -> Result<(), String> {
        if let Some(active) = self.active.take() {
            if let Err(err) = hotkey::unregister(app, &active) {
                self.active = Some(active);
                return Err(err);
            }
        }
        self.suspended = true;
        Ok(())
    }

    /// Re-registers `accelerator` (the saved hotkey) after a suspension.
    /// Does nothing when it is already active.
    pub fn resume(&mut self, app: &AppHandle, accelerator: &str) -> Result<(), String> {
        let result = if self.active.is_some() {
            Ok(())
        } else {
            self.replace(app, accelerator)
        };
        self.suspended = false;
        result
    }
}

/// OS registration through `tauri-plugin-global-shortcut`. Events go to the
/// plugin's global handler (installed with the plugin in `lib.rs`).
#[cfg(desktop)]
pub mod hotkey {
    use tauri::AppHandle;
    use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

    /// Parses an accelerator such as `Ctrl+Shift+Space`.
    pub fn parse(accelerator: &str) -> Result<Shortcut, String> {
        accelerator
            .trim()
            .parse::<Shortcut>()
            .map_err(|err| format!("\"{accelerator}\" isn't a valid hotkey: {err}"))
    }

    pub fn register(app: &AppHandle, accelerator: &str) -> Result<(), String> {
        let shortcut = parse(accelerator)?;
        app.global_shortcut().register(shortcut).map_err(|err| {
            tracing::warn!(error = %err, "hotkey registration failed");
            format!("Couldn't register {accelerator}. Another app is probably using it; choose a different combination.")
        })
    }

    pub fn unregister(app: &AppHandle, accelerator: &str) -> Result<(), String> {
        let shortcut = parse(accelerator)?;
        if !app.global_shortcut().is_registered(shortcut) {
            return Ok(());
        }
        app.global_shortcut()
            .unregister(shortcut)
            .map_err(|err| format!("Couldn't unregister {accelerator}: {err}"))
    }
}

/// Global hotkeys don't exist on mobile targets.
#[cfg(mobile)]
pub mod hotkey {
    use tauri::AppHandle;

    const UNSUPPORTED: &str = "Global hotkeys aren't supported on this platform.";

    pub fn parse(accelerator: &str) -> Result<String, String> {
        Ok(accelerator.trim().to_owned())
    }

    pub fn register(_app: &AppHandle, _accelerator: &str) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn unregister(_app: &AppHandle, _accelerator: &str) -> Result<(), String> {
        Ok(())
    }
}

/// [`Recorder`] handed to the pipeline. Shares the [`CpalRecorder`] with
/// [`AppState::recorder`], so settings changes reach the pipeline's recorder.
pub struct SharedRecorder(pub Arc<Mutex<CpalRecorder>>);

impl Recorder for SharedRecorder {
    fn start(&mut self) -> Result<(), AudioError> {
        lock(&self.0).start()
    }

    fn stop(&mut self) -> Result<AudioClip, AudioError> {
        lock(&self.0).stop()
    }

    fn cancel(&mut self) {
        lock(&self.0).cancel();
    }
}

/// [`Inserter`] whose options follow the settings. Builds a
/// [`PasteInserter`] per insertion (both adapters are cheap handles).
pub struct DesktopInserter {
    app: AppHandle,
    options: RwLock<InsertionOptions>,
}

impl DesktopInserter {
    pub fn new(app: AppHandle, options: InsertionOptions) -> Self {
        Self {
            app,
            options: RwLock::new(options),
        }
    }

    pub fn set_options(&self, options: InsertionOptions) {
        *write(&self.options) = options;
    }
}

impl Inserter for DesktopInserter {
    fn insert(&self, text: &str) -> Result<InsertOutcome, InsertError> {
        let options = read(&self.options).clone();
        PasteInserter::new(
            TauriClipboard::new(self.app.clone()),
            EnigoKeyboard::new(),
            options,
        )
        .insert(text)
    }
}

/// Transcriber for an engine that can't run (no model, no API key). Every
/// dictation fails with the stored error, which the overlay shows.
struct UnavailableTranscriber(SttError);

fn unavailable(err: SttError) -> Arc<dyn Transcriber> {
    Arc::new(UnavailableTranscriber(err))
}

#[async_trait::async_trait]
impl Transcriber for UnavailableTranscriber {
    async fn transcribe(
        &self,
        _clip: &AudioClip,
        _opts: &TranscribeOptions,
    ) -> Result<String, SttError> {
        Err(self.0.clone())
    }
}

/// Cleaner for `llm` mode without a usable provider (no API key). The
/// pipeline falls back to the rules text and shows this error as a notice.
struct UnavailableCleaner(CleanupError);

#[async_trait::async_trait]
impl Cleaner for UnavailableCleaner {
    async fn clean(&self, _text: &str, _ctx: &CleanupContext) -> Result<String, CleanupError> {
        Err(self.0.clone())
    }
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_normalizes_and_rejects() {
        let mut settings = Settings {
            hotkey: "  Ctrl+Shift+Space ".into(),
            input_device: Some("   ".into()),
            ..Settings::default()
        };
        settings.stt.language = "de".into();
        validate(&mut settings).unwrap();
        assert_eq!(settings.hotkey, "Ctrl+Shift+Space");
        assert_eq!(settings.input_device, None);
        // base.en is English-only.
        assert_eq!(settings.stt.language, "en");

        let mut bad = Settings::default();
        bad.stt.local_model = "nope".into();
        assert!(validate(&mut bad).is_err());

        let mut bad = Settings {
            hotkey: "Ctrl+Shift+NotAKey".into(),
            ..Settings::default()
        };
        assert!(validate(&mut bad)
            .unwrap_err()
            .contains("isn't a valid hotkey"));

        let mut bad = Settings {
            max_recording_seconds: 0,
            ..Settings::default()
        };
        assert!(validate(&mut bad).is_err());
    }
}
