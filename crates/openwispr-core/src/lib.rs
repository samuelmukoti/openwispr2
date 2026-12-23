//! Platform-independent core of OpenWispr: pipeline ports, typed errors and
//! (in later modules) DSP, post-processing, providers, settings and history.
//!
//! This crate must not depend on Tauri, cpal, enigo, whisper-rs or the
//! `windows` crate, so `cargo test -p openwispr-core` runs on a bare Linux box.

pub mod audio_dsp;
pub mod cleanup_guard;
pub mod dictionary;
pub mod error;
pub mod history;
pub mod hotkey_machine;
pub mod insert;
pub mod models;
pub mod pipeline;
pub mod postprocess;
pub mod providers;
pub mod settings;
pub mod traits;
pub mod wav;

pub use dictionary::{apply_replacements, vocabulary_prompt, Replacement, Replacer};
pub use error::{AudioError, CleanupError, InsertError, ModelError, SettingsError, SttError};
pub use history::HistoryStore;
pub use hotkey_machine::{Action, HotkeyEvent, HotkeyMachine, Mode, Phase, MIN_HOLD_MS};
pub use insert::{
    ClipboardImage, ClipboardPort, InsertionMethod, InsertionOptions, KeyboardPort, PasteInserter,
    Sleeper, ThreadSleeper,
};
pub use models::{Manifest, ModelInfo, Platform};
pub use pipeline::{
    EventHandler, Failure, FailureKind, Notice, NoticeKind, Pipeline, PipelineError, PipelineEvent,
    ProcessOutcome,
};
pub use postprocess::{postprocess, PostProcessOptions};
pub use providers::{
    AnthropicCleaner, ApiKeys, ClientConfig, Endpoints, OpenAiCleaner, OpenAiTranscriber,
    ProviderFactory, DEFAULT_ANTHROPIC_VERSION,
};
pub use settings::{
    CleanupMode, CleanupProvider, CleanupSettings, DictionarySettings, HistorySettings,
    LoadWarning, LoadedSettings, Settings, SttEngine, SttSettings,
};
pub use traits::{
    AudioClip, Cleaner, CleanupContext, HistoryEntry, HistorySink, InsertOutcome, Inserter,
    Recorder, TranscribeOptions, Transcriber, SAMPLE_RATE,
};
