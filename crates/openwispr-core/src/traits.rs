//! Ports of the dictation pipeline. Platform crates implement them as thin
//! adapters (cpal, whisper-rs, enigo, …); tests implement them as fakes.

use serde::{Deserialize, Serialize};

use crate::error::{AudioError, CleanupError, InsertError, SttError};

/// Sample rate of every [`AudioClip`] handed to a [`Transcriber`].
pub const SAMPLE_RATE: u32 = 16_000;

/// Recorded audio: 16 kHz mono `f32` samples in `[-1.0, 1.0]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioClip {
    pub samples: Vec<f32>,
    /// Always [`SAMPLE_RATE`] (16 000).
    pub sample_rate: u32,
}

impl AudioClip {
    /// Wraps samples that are already 16 kHz mono.
    pub fn new(samples: Vec<f32>) -> Self {
        Self {
            samples,
            sample_rate: SAMPLE_RATE,
        }
    }

    /// Length of the clip in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        self.samples.len() as u64 * 1000 / u64::from(self.sample_rate)
    }
}

/// Per-call speech-to-text options.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscribeOptions {
    /// ISO-639-1 language code. `None` means auto-detect (setting `"auto"`).
    pub language: Option<String>,
    /// Initial prompt built from the dictionary vocabulary. `None` when the
    /// vocabulary is empty.
    pub prompt: Option<String>,
}

/// Context passed to the LLM cleaner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupContext {
    /// Preferred spellings. Sent in `<vocabulary>` tags; omitted when empty.
    pub vocabulary: Vec<String>,
}

/// Captures microphone audio.
pub trait Recorder: Send {
    fn start(&mut self) -> Result<(), AudioError>;
    /// Stops capture and returns the clip, already 16 kHz mono f32.
    fn stop(&mut self) -> Result<AudioClip, AudioError>;
    /// Stops capture and discards the audio.
    fn cancel(&mut self);
}

/// Converts speech to text (local whisper or a cloud provider).
#[async_trait::async_trait]
pub trait Transcriber: Send + Sync {
    async fn transcribe(
        &self,
        clip: &AudioClip,
        opts: &TranscribeOptions,
    ) -> Result<String, SttError>;
}

/// Optional LLM cleanup of the rules-processed transcript.
#[async_trait::async_trait]
pub trait Cleaner: Send + Sync {
    async fn clean(&self, text: &str, ctx: &CleanupContext) -> Result<String, CleanupError>;
}

/// How the text reached the target application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InsertOutcome {
    Pasted,
    Typed,
    /// Injection was impossible; the text was left on the clipboard.
    CopiedOnly {
        reason: String,
    },
}

/// Inserts text into the focused application. Blocking (it may sleep), so
/// async callers run it in `spawn_blocking`.
pub trait Inserter: Send + Sync {
    fn insert(&self, text: &str) -> Result<InsertOutcome, InsertError>;
}

/// One dictation in the local history. Field names match the cross-platform
/// schema (`{id, timestamp, text, rawText, engine, durationMs, outcome}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    /// Unix epoch milliseconds.
    pub timestamp: u64,
    /// Final inserted text.
    pub text: String,
    /// Raw transcript before post-processing and cleanup.
    pub raw_text: String,
    /// STT engine that produced the transcript, e.g. `"local"` or `"cloud"`.
    pub engine: String,
    /// Recording length in milliseconds.
    pub duration_ms: u64,
    pub outcome: InsertOutcome,
}

/// Persists finished dictations. Implementations must honor the
/// "history disabled" setting by not writing anything.
pub trait HistorySink: Send + Sync {
    fn append(&self, entry: &HistoryEntry) -> std::io::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_duration() {
        assert_eq!(AudioClip::new(vec![0.0; 16_000]).duration_ms(), 1000);
        assert_eq!(AudioClip::new(vec![0.0; 4_800]).duration_ms(), 300);
        assert_eq!(AudioClip::default().duration_ms(), 0);
    }

    #[test]
    fn insert_outcome_serialization() {
        let json = serde_json::to_string(&InsertOutcome::CopiedOnly {
            reason: "blocked".into(),
        })
        .unwrap();
        assert_eq!(json, r#"{"kind":"copiedOnly","reason":"blocked"}"#);
        assert_eq!(
            serde_json::to_string(&InsertOutcome::Pasted).unwrap(),
            r#"{"kind":"pasted"}"#
        );
    }

    #[test]
    fn history_entry_uses_camel_case() {
        let entry = HistoryEntry {
            id: "1".into(),
            timestamp: 0,
            text: "Hi".into(),
            raw_text: "hi".into(),
            engine: "local".into(),
            duration_ms: 1200,
            outcome: InsertOutcome::Typed,
        };
        let value = serde_json::to_value(&entry).unwrap();
        assert!(value.get("rawText").is_some());
        assert!(value.get("durationMs").is_some());
        let back: HistoryEntry = serde_json::from_value(value).unwrap();
        assert_eq!(back, entry);
    }
}
