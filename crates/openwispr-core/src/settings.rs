//! User settings: the cross-platform settings schema, load/save with atomic
//! writes, versioned migration and validation.
//!
//! Field names are identical on every platform (see the spec's "Settings
//! schema"). Every struct uses `#[serde(default)]`, so older or partial files
//! load and unknown fields are ignored. A corrupt file (or one written by a
//! newer version) is backed up as `settings.json.bak` and replaced by defaults
//! with a [`LoadWarning`] the UI shows to the user.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dictionary::Replacement;
use crate::error::SettingsError;
use crate::hotkey_machine::Mode;
use crate::insert::InsertionOptions;

/// Schema version written by this build.
pub const CURRENT_VERSION: u32 = 1;

pub const DEFAULT_HOTKEY: &str = "Ctrl+Shift+Space";
pub const DEFAULT_MAX_RECORDING_SECONDS: u32 = 300;

/// Desktop default local model. Android's Kotlin port uses `base.en-q5_1`.
/// Both IDs must exist in `shared/models.json`.
pub const DEFAULT_LOCAL_MODEL: &str = "base.en";
pub const DEFAULT_LANGUAGE: &str = "en";
pub const DEFAULT_CLOUD_STT_MODEL: &str = "gpt-4o-mini-transcribe";

pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-haiku-5-5";
/// OpenAI cleanup model. Verified 2026-12-23 on the OpenAI models page
/// (developers.openai.com/api/docs/models): `gpt-6-luna` is the current
/// lowest-latency, lowest-cost text model ("most efficient model for focused,
/// high-volume tasks") and supports reasoning effort `none`, which suits the
/// latency-critical cleanup step.
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-6-luna";
pub const DEFAULT_CLEANUP_TIMEOUT_MS: u64 = 4000;

pub const DEFAULT_HISTORY_MAX_ENTRIES: usize = 500;

/// Allowed range for `insertion.restoreDelayMs`.
pub const MIN_RESTORE_DELAY_MS: u64 = 50;
pub const MAX_RESTORE_DELAY_MS: u64 = 2000;

/// Root settings document (`settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub version: u32,
    /// Desktop only.
    pub hotkey: String,
    pub activation_mode: Mode,
    /// Microphone name; `None` means the system default. Desktop only.
    pub input_device: Option<String>,
    pub max_recording_seconds: u32,
    pub stt: SttSettings,
    pub cleanup: CleanupSettings,
    pub dictionary: DictionarySettings,
    pub insertion: InsertionOptions,
    pub history: HistorySettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            hotkey: DEFAULT_HOTKEY.into(),
            activation_mode: Mode::Hold,
            input_device: None,
            max_recording_seconds: DEFAULT_MAX_RECORDING_SECONDS,
            stt: SttSettings::default(),
            cleanup: CleanupSettings::default(),
            dictionary: DictionarySettings::default(),
            insertion: InsertionOptions::default(),
            history: HistorySettings::default(),
        }
    }
}

/// Which speech-to-text engine to use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SttEngine {
    /// whisper.cpp with a downloaded GGML model.
    #[default]
    Local,
    /// Cloud provider with the user's own API key.
    Cloud,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SttSettings {
    pub engine: SttEngine,
    /// Model ID from `shared/models.json`.
    pub local_model: String,
    /// `"en"`, `"auto"` or an ISO-639-1 code.
    pub language: String,
    pub cloud_model: String,
}

impl Default for SttSettings {
    fn default() -> Self {
        Self {
            engine: SttEngine::Local,
            local_model: DEFAULT_LOCAL_MODEL.into(),
            language: DEFAULT_LANGUAGE.into(),
            cloud_model: DEFAULT_CLOUD_STT_MODEL.into(),
        }
    }
}

/// How the transcript is cleaned up before insertion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CleanupMode {
    /// The transcript as returned by the STT engine.
    Raw,
    /// Offline rules (filler removal, spacing, capitalization).
    #[default]
    Rules,
    /// Rules, then an LLM pass with timeout and fallback to the rules output.
    Llm,
}

/// LLM provider for [`CleanupMode::Llm`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CleanupProvider {
    #[default]
    Anthropic,
    Openai,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CleanupSettings {
    pub mode: CleanupMode,
    pub provider: CleanupProvider,
    /// Each provider has its own model field, so switching `provider` never
    /// sends a Claude model ID to OpenAI or the reverse.
    pub anthropic_model: String,
    pub openai_model: String,
    pub timeout_ms: u64,
}

impl Default for CleanupSettings {
    fn default() -> Self {
        Self {
            mode: CleanupMode::Rules,
            provider: CleanupProvider::Anthropic,
            anthropic_model: DEFAULT_ANTHROPIC_MODEL.into(),
            openai_model: DEFAULT_OPENAI_MODEL.into(),
            timeout_ms: DEFAULT_CLEANUP_TIMEOUT_MS,
        }
    }
}

impl CleanupSettings {
    /// Model ID for the selected provider.
    pub fn model(&self) -> &str {
        match self.provider {
            CleanupProvider::Anthropic => &self.anthropic_model,
            CleanupProvider::Openai => &self.openai_model,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DictionarySettings {
    /// Preferred spellings passed to STT and cleanup.
    pub vocabulary: Vec<String>,
    pub replacements: Vec<Replacement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HistorySettings {
    pub enabled: bool,
    pub max_entries: usize,
}

impl Default for HistorySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: DEFAULT_HISTORY_MAX_ENTRIES,
        }
    }
}

/// Why [`Settings::load`] fell back to defaults. Shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadWarning {
    /// The file couldn't be parsed. `backup` is `None` if the copy failed.
    Corrupt { backup: Option<PathBuf> },
    /// The file was written by a newer schema version.
    NewerVersion {
        version: u32,
        backup: Option<PathBuf>,
    },
}

impl LoadWarning {
    /// Where the original file was copied, if the copy succeeded.
    pub fn backup(&self) -> Option<&Path> {
        match self {
            LoadWarning::Corrupt { backup } | LoadWarning::NewerVersion { backup, .. } => {
                backup.as_deref()
            }
        }
    }
}

impl std::fmt::Display for LoadWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadWarning::Corrupt { .. } => {
                f.write_str("The settings file was corrupt, so the defaults are in use.")?
            }
            LoadWarning::NewerVersion { version, .. } => write!(
                f,
                "The settings file is from a newer version of OpenWispr (version {version}), so the defaults are in use."
            )?,
        }
        match self.backup() {
            Some(path) => write!(f, " The old file was saved as {}.", path.display()),
            None => Ok(()),
        }
    }
}

/// Result of [`Settings::load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedSettings {
    pub settings: Settings,
    /// `Some` when the file was unusable and defaults were substituted.
    pub warning: Option<LoadWarning>,
}

impl Settings {
    /// Loads settings from `path`.
    ///
    /// - Missing file: defaults, no warning.
    /// - Corrupt file or newer version: the file is copied to
    ///   `<name>.bak` (e.g. `settings.json.bak`) and defaults are returned
    ///   with a warning. The original is left in place until the next save.
    /// - Older version: migrated to [`CURRENT_VERSION`].
    ///
    /// The result is always [`validate`](Self::validate)d. Only I/O errors
    /// other than "not found" are returned as `Err`.
    pub fn load(path: &Path) -> Result<LoadedSettings, SettingsError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(LoadedSettings {
                    settings: Settings::default(),
                    warning: None,
                });
            }
            Err(err) => return Err(err.into()),
        };

        match Settings::from_json_slice(&bytes) {
            Ok(mut settings) => {
                settings.validate();
                Ok(LoadedSettings {
                    settings,
                    warning: None,
                })
            }
            Err(err) => {
                // Log the error kind only; never the file contents.
                tracing::warn!(error = %err, "settings file unusable, falling back to defaults");
                let backup = backup_path(path);
                let backup = match fs::copy(path, &backup) {
                    Ok(_) => Some(backup),
                    Err(copy_err) => {
                        tracing::warn!(error = %copy_err, "couldn't back up the settings file");
                        None
                    }
                };
                let warning = match err {
                    SettingsError::UnsupportedVersion(version) => {
                        LoadWarning::NewerVersion { version, backup }
                    }
                    _ => LoadWarning::Corrupt { backup },
                };
                Ok(LoadedSettings {
                    settings: Settings::default(),
                    warning: Some(warning),
                })
            }
        }
    }

    /// Parses a settings document, running version migrations. Does not
    /// validate.
    pub fn from_json_slice(bytes: &[u8]) -> Result<Settings, SettingsError> {
        let mut value: Value = serde_json::from_slice(bytes)?;
        // serde would accept a JSON array for a struct; a real file is always
        // an object.
        if !value.is_object() {
            return Err(SettingsError::Invalid(
                "the settings file must contain a JSON object".into(),
            ));
        }
        // Files without a version predate nothing (v1 is the first schema),
        // so they are treated as current: partial files must load.
        let version = match value.get("version") {
            None | Some(Value::Null) => CURRENT_VERSION,
            Some(v) => match v.as_u64() {
                Some(n) => u32::try_from(n).unwrap_or(u32::MAX),
                // Let serde report the type error.
                None => return Ok(serde_json::from_value(value)?),
            },
        };
        if version > CURRENT_VERSION {
            return Err(SettingsError::UnsupportedVersion(version));
        }
        if version < CURRENT_VERSION {
            value = migrate(value, version);
        }
        if let Some(map) = value.as_object_mut() {
            map.insert("version".into(), Value::from(CURRENT_VERSION));
        }
        Ok(serde_json::from_value(value)?)
    }

    /// Writes settings to `path` atomically (temp file in the same
    /// directory, then rename), creating the directory if needed.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        write_atomic(path, &bytes)?;
        Ok(())
    }

    /// Normalizes invalid combinations in place. Returns `true` if anything
    /// changed.
    ///
    /// - An English-only model (`*.en`, `*.en-<quant>`) forces
    ///   `stt.language = "en"`.
    /// - `insertion.restoreDelayMs` is clamped to
    ///   [`MIN_RESTORE_DELAY_MS`]..=[`MAX_RESTORE_DELAY_MS`].
    pub fn validate(&mut self) -> bool {
        let mut changed = false;
        if is_english_only_model(&self.stt.local_model) && self.stt.language != "en" {
            self.stt.language = "en".into();
            changed = true;
        }
        let delay = self
            .insertion
            .restore_delay_ms
            .clamp(MIN_RESTORE_DELAY_MS, MAX_RESTORE_DELAY_MS);
        if delay != self.insertion.restore_delay_ms {
            self.insertion.restore_delay_ms = delay;
            changed = true;
        }
        changed
    }
}

/// `true` for English-only whisper models such as `base.en` or `base.en-q5_1`.
pub fn is_english_only_model(id: &str) -> bool {
    id.ends_with(".en") || id.contains(".en-")
}

/// Migration hook: upgrades a raw settings document from `from` to
/// [`CURRENT_VERSION`]. Add one step per schema bump; each step renames or
/// reshapes fields so that `serde` can read the result.
fn migrate(value: Value, from: u32) -> Value {
    (from..CURRENT_VERSION).fold(value, |value, version| match version {
        // v0 (pre-release files) already has the v1 layout.
        0 => value,
        // Future bumps go here, e.g. `1 => migrate_v1_to_v2(value)`.
        _ => value,
    })
}

/// `settings.json` → `settings.json.bak`.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "settings.json".into());
    name.push(".bak");
    path.with_file_name(name)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path` via a temp file in the same directory followed by
/// a rename, so readers see either the old or the new file, never a partial
/// one. Creates the parent directory if needed.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir)?;

    let tmp = dir.join(format!(
        ".{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // `std::fs::rename` replaces an existing destination on Windows too.
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insert::InsertionMethod;
    use serde_json::json;

    fn settings_path(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("settings.json")
    }

    #[test]
    fn defaults_match_schema() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(
            value,
            json!({
                "version": 1,
                "hotkey": "Ctrl+Shift+Space",
                "activationMode": "hold",
                "inputDevice": null,
                "maxRecordingSeconds": 300,
                "stt": { "engine": "local", "localModel": "base.en", "language": "en", "cloudModel": "gpt-4o-mini-transcribe" },
                "cleanup": { "mode": "rules", "provider": "anthropic", "anthropicModel": "claude-haiku-5-5", "openaiModel": DEFAULT_OPENAI_MODEL, "timeoutMs": 4000 },
                "dictionary": { "vocabulary": [], "replacements": [] },
                "insertion": { "method": "paste", "restoreClipboard": true, "restoreDelayMs": 150, "appendTrailingSpace": true },
                "history": { "enabled": true, "maxEntries": 500 }
            })
        );
    }

    #[test]
    fn openai_model_is_a_real_id() {
        assert!(!DEFAULT_OPENAI_MODEL.contains("verify"));
        assert!(!DEFAULT_OPENAI_MODEL.contains('<'));
        assert!(DEFAULT_OPENAI_MODEL.starts_with("gpt-"));
    }

    #[test]
    fn enums_serialize_lowercase() {
        for (mode, s) in [
            (CleanupMode::Raw, "\"raw\""),
            (CleanupMode::Rules, "\"rules\""),
            (CleanupMode::Llm, "\"llm\""),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), s);
            assert_eq!(serde_json::from_str::<CleanupMode>(s).unwrap(), mode);
        }
        assert!(serde_json::from_str::<CleanupMode>("\"off\"").is_err());
        assert_eq!(
            serde_json::to_string(&CleanupProvider::Openai).unwrap(),
            "\"openai\""
        );
        assert_eq!(
            serde_json::to_string(&SttEngine::Cloud).unwrap(),
            "\"cloud\""
        );
    }

    #[test]
    fn cleanup_model_follows_provider() {
        let mut cleanup = CleanupSettings::default();
        assert_eq!(cleanup.model(), DEFAULT_ANTHROPIC_MODEL);
        cleanup.provider = CleanupProvider::Openai;
        assert_eq!(cleanup.model(), DEFAULT_OPENAI_MODEL);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = Settings::load(&settings_path(&dir)).unwrap();
        assert_eq!(loaded.settings, Settings::default());
        assert!(loaded.warning.is_none());
        assert!(!dir.path().join("settings.json.bak").exists());
    }

    #[test]
    fn partial_file_loads_and_unknown_fields_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path(&dir);
        fs::write(
            &path,
            r#"{
                "hotkey": "Alt+Z",
                "activationMode": "toggle",
                "futureTopLevel": {"x": 1},
                "cleanup": { "mode": "llm", "provider": "openai", "futureField": true },
                "insertion": { "restoreDelayMs": 400 },
                "dictionary": { "vocabulary": ["Tauri"], "replacements": [{"from": "open whisper", "to": "OpenWispr"}] }
            }"#,
        )
        .unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert!(loaded.warning.is_none());
        let s = loaded.settings;
        assert_eq!(s.version, CURRENT_VERSION);
        assert_eq!(s.hotkey, "Alt+Z");
        assert_eq!(s.activation_mode, Mode::Toggle);
        assert_eq!(s.cleanup.mode, CleanupMode::Llm);
        assert_eq!(s.cleanup.provider, CleanupProvider::Openai);
        assert_eq!(s.cleanup.openai_model, DEFAULT_OPENAI_MODEL);
        assert_eq!(s.cleanup.timeout_ms, 4000);
        assert_eq!(s.insertion.restore_delay_ms, 400);
        assert_eq!(s.insertion.method, InsertionMethod::Paste);
        assert!(s.insertion.restore_clipboard);
        assert_eq!(s.dictionary.vocabulary, vec!["Tauri".to_string()]);
        assert_eq!(s.dictionary.replacements[0].to, "OpenWispr");
        assert_eq!(s.stt, SttSettings::default());
        assert_eq!(s.history, HistorySettings::default());
    }

    #[test]
    fn corrupt_file_is_backed_up_and_defaults_returned() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path(&dir);
        fs::write(&path, b"{ not json").unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.settings, Settings::default());
        let backup = dir.path().join("settings.json.bak");
        assert_eq!(
            loaded.warning,
            Some(LoadWarning::Corrupt {
                backup: Some(backup.clone())
            })
        );
        assert_eq!(fs::read(&backup).unwrap(), b"{ not json");
        let message = loaded.warning.unwrap().to_string();
        assert!(message.contains("corrupt"));
        assert!(message.contains("settings.json.bak"));
    }

    #[test]
    fn wrong_types_count_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path(&dir);
        for body in [
            r#"{"insertion": {"restoreDelayMs": "slow"}}"#,
            r#"{"cleanup": {"mode": "off"}}"#,
            r#"{"version": "one"}"#,
            "[]",
            "null",
            "",
        ] {
            fs::write(&path, body).unwrap();
            let loaded = Settings::load(&path).unwrap();
            assert!(
                matches!(loaded.warning, Some(LoadWarning::Corrupt { .. })),
                "{body:?} should be corrupt"
            );
            assert_eq!(loaded.settings, Settings::default());
        }
    }

    #[test]
    fn newer_version_is_backed_up_and_defaults_returned() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path(&dir);
        fs::write(&path, r#"{"version": 99, "hotkey": "Alt+Z"}"#).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.settings, Settings::default());
        assert_eq!(
            loaded.warning,
            Some(LoadWarning::NewerVersion {
                version: 99,
                backup: Some(dir.path().join("settings.json.bak")),
            })
        );
    }

    #[test]
    fn older_version_is_migrated() {
        let settings = Settings::from_json_slice(br#"{"version": 0, "hotkey": "Alt+Z"}"#).unwrap();
        assert_eq!(settings.version, CURRENT_VERSION);
        assert_eq!(settings.hotkey, "Alt+Z");
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("settings.json");
        let mut settings = Settings {
            hotkey: "Ctrl+Alt+D".into(),
            input_device: Some("USB Mic".into()),
            ..Settings::default()
        };
        settings.cleanup.mode = CleanupMode::Raw;
        settings.history.max_entries = 10;
        settings.save(&path).unwrap();

        let loaded = Settings::load(&path).unwrap();
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings, settings);
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path(&dir);
        fs::write(&path, b"old").unwrap();
        Settings::default().save(&path).unwrap();
        let second = Settings {
            hotkey: "Alt+Q".into(),
            ..Settings::default()
        };
        second.save(&path).unwrap();

        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec!["settings.json".to_string()]);
        assert_eq!(Settings::load(&path).unwrap().settings.hotkey, "Alt+Q");
    }

    #[test]
    fn save_failure_leaves_original_intact() {
        let dir = tempfile::tempdir().unwrap();
        // The target is a directory, so the rename fails.
        let path = dir.path().join("settings.json");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), b"x").unwrap();
        assert!(Settings::default().save(&path).is_err());
        assert!(path.join("keep").exists());
        let leftovers = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(leftovers, 1, "temp file must be cleaned up");
    }

    #[test]
    fn english_only_model_forces_english() {
        let mut settings = Settings::default();
        settings.stt.language = "auto".into();
        assert!(settings.validate());
        assert_eq!(settings.stt.language, "en");

        settings.stt.local_model = "base.en-q5_1".into();
        settings.stt.language = "de".into();
        assert!(settings.validate());
        assert_eq!(settings.stt.language, "en");

        settings.stt.local_model = "base".into();
        settings.stt.language = "auto".into();
        assert!(!settings.validate());
        assert_eq!(settings.stt.language, "auto");
    }

    #[test]
    fn english_only_detection() {
        assert!(is_english_only_model("base.en"));
        assert!(is_english_only_model("tiny.en-q5_1"));
        assert!(!is_english_only_model("base"));
        assert!(!is_english_only_model("small"));
        assert!(!is_english_only_model("large-v3-turbo"));
    }

    #[test]
    fn restore_delay_is_clamped() {
        let mut settings = Settings::default();
        assert!(!settings.validate());
        settings.insertion.restore_delay_ms = 0;
        assert!(settings.validate());
        assert_eq!(settings.insertion.restore_delay_ms, MIN_RESTORE_DELAY_MS);
        settings.insertion.restore_delay_ms = 60_000;
        assert!(settings.validate());
        assert_eq!(settings.insertion.restore_delay_ms, MAX_RESTORE_DELAY_MS);
        settings.insertion.restore_delay_ms = 2000;
        assert!(!settings.validate());
    }

    #[test]
    fn load_applies_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_path(&dir);
        fs::write(
            &path,
            r#"{"stt": {"localModel": "base.en", "language": "fr"}, "insertion": {"restoreDelayMs": 5}}"#,
        )
        .unwrap();
        let s = Settings::load(&path).unwrap().settings;
        assert_eq!(s.stt.language, "en");
        assert_eq!(s.insertion.restore_delay_ms, MIN_RESTORE_DELAY_MS);
    }

    #[test]
    fn backup_path_appends_bak() {
        assert_eq!(
            backup_path(Path::new("/cfg/settings.json")),
            PathBuf::from("/cfg/settings.json.bak")
        );
    }
}
