//! Platform-independent core of OpenWispr: pipeline ports, typed errors and
//! (in later modules) DSP, post-processing, providers, settings and history.
//!
//! This crate must not depend on Tauri, cpal, enigo, whisper-rs or the
//! `windows` crate, so `cargo test -p openwispr-core` runs on a bare Linux box.

pub mod error;
pub mod traits;

pub use error::{AudioError, CleanupError, InsertError, ModelError, SettingsError, SttError};
pub use traits::{
    AudioClip, Cleaner, CleanupContext, HistoryEntry, HistorySink, InsertOutcome, Inserter,
    Recorder, TranscribeOptions, Transcriber, SAMPLE_RATE,
};
