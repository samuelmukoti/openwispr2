//! Dictation orchestrator (spec *Files*: `pipeline.rs`).
//!
//! ```text
//! stop → trim → min-duration gate → transcribe (cloud → local fallback)
//!      → postprocess → cleanup (raw | rules | llm with timeout + guard)
//!      → re-apply dictionary → insert → history
//! ```
//!
//! Every port is injected ([`Recorder`], [`Transcriber`], [`Cleaner`],
//! [`Inserter`], [`HistorySink`]), so the whole flow runs on Linux with fakes.
//! Progress is reported as [`PipelineEvent`]s through a callback; the overlay
//! is driven from those events only.
//!
//! Privacy: logs carry lengths, durations and error kinds only. Transcript
//! text is never logged, at any level.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use thiserror::Error;
use tokio::time::Instant;

use crate::audio_dsp::{is_no_speech, trim_silence};
use crate::cleanup_guard;
use crate::dictionary::apply_replacements;
use crate::error::{AudioError, CleanupError, InsertError, SttError};
use crate::postprocess::{postprocess, PostProcessOptions};
use crate::providers::{cleanup_context, transcribe_options};
use crate::settings::{CleanupMode, Settings, SttEngine};
use crate::traits::{
    AudioClip, Cleaner, HistoryEntry, HistorySink, InsertOutcome, Inserter, Recorder, Transcriber,
};

/// Notice shown when cloud STT failed and the local model was used instead.
pub const LOCAL_FALLBACK_MESSAGE: &str = "Offline — used local model";

/// History `engine` value for the local whisper model.
pub const ENGINE_LOCAL: &str = "local";
/// History `engine` value for the cloud STT provider.
pub const ENGINE_CLOUD: &str = "cloud";

/// Progress of one dictation. Serialized as
/// `{"type": "<camelCase variant>", "data": <payload>}` for the UI.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum PipelineEvent {
    RecordingStarted,
    /// Microphone level in `[0.0, 1.0]`, forwarded from the recorder adapter.
    Level(f32),
    /// The recording was discarded (accidental tap, Esc).
    Cancelled,
    Transcribing,
    /// Only emitted in `llm` cleanup mode, while the cleaner runs.
    Cleaning,
    Inserted(InsertOutcome),
    Failed(Failure),
    /// Too little speech, or an empty transcript. STT is skipped when the
    /// audio gate catches it.
    NoSpeech,
    /// Non-fatal information, e.g. a fallback was used.
    Notice(Notice),
}

/// Which stage of the pipeline failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FailureKind {
    Recording,
    Transcription,
    Insertion,
}

/// Payload of [`PipelineEvent::Failed`]. `message` is the user-facing error text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoticeKind {
    /// Cloud STT failed and the local model produced the transcript.
    LocalFallback,
    /// LLM cleanup timed out, failed or was rejected; the rules text was used.
    CleanupFallback,
}

/// Payload of [`PipelineEvent::Notice`]. `message` is user-facing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notice {
    pub kind: NoticeKind,
    pub message: String,
}

/// A dictation that could not be completed. Display is user-facing.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PipelineError {
    #[error(transparent)]
    Audio(#[from] AudioError),
    #[error(transparent)]
    Stt(#[from] SttError),
    #[error(transparent)]
    Insert(#[from] InsertError),
}

impl PipelineError {
    pub fn kind(&self) -> FailureKind {
        match self {
            PipelineError::Audio(_) => FailureKind::Recording,
            PipelineError::Stt(_) => FailureKind::Transcription,
            PipelineError::Insert(_) => FailureKind::Insertion,
        }
    }

    fn failure(&self) -> Failure {
        Failure {
            kind: self.kind(),
            message: self.to_string(),
        }
    }
}

/// Successful end of a dictation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessOutcome {
    Inserted(InsertOutcome),
    NoSpeech,
}

/// Receives every [`PipelineEvent`]. Must not block.
pub type EventHandler = Arc<dyn Fn(&PipelineEvent) + Send + Sync>;

/// The dictation orchestrator. Shareable across tasks (`Arc<Pipeline>`).
///
/// Transcribers, the cleaner and settings can be swapped at runtime (after a
/// settings change). A dictation in progress keeps the components it started
/// with.
pub struct Pipeline {
    recorder: Mutex<Box<dyn Recorder>>,
    transcriber: RwLock<Arc<dyn Transcriber>>,
    local_fallback: RwLock<Option<Arc<dyn Transcriber>>>,
    cleaner: RwLock<Option<Arc<dyn Cleaner>>>,
    inserter: Arc<dyn Inserter>,
    history: Arc<dyn HistorySink>,
    settings: RwLock<Settings>,
    on_event: EventHandler,
    next_id: AtomicU64,
}

/// Components captured at the start of [`Pipeline::process`].
struct Snapshot {
    settings: Settings,
    transcriber: Arc<dyn Transcriber>,
    local_fallback: Option<Arc<dyn Transcriber>>,
    cleaner: Option<Arc<dyn Cleaner>>,
}

impl Pipeline {
    /// `transcriber` is the engine selected in settings. Add a local fallback
    /// for cloud STT with [`with_local_fallback`](Self::with_local_fallback)
    /// and an LLM cleaner with [`with_cleaner`](Self::with_cleaner).
    pub fn new(
        recorder: Box<dyn Recorder>,
        transcriber: Arc<dyn Transcriber>,
        inserter: Arc<dyn Inserter>,
        history: Arc<dyn HistorySink>,
        settings: Settings,
    ) -> Self {
        Self {
            recorder: Mutex::new(recorder),
            transcriber: RwLock::new(transcriber),
            local_fallback: RwLock::new(None),
            cleaner: RwLock::new(None),
            inserter,
            history,
            settings: RwLock::new(settings),
            on_event: Arc::new(|_| {}),
            next_id: AtomicU64::new(0),
        }
    }

    /// Local engine used when the primary (cloud) transcriber fails. Only set
    /// it when a local model is installed.
    pub fn with_local_fallback(self, local: Arc<dyn Transcriber>) -> Self {
        self.set_local_fallback(Some(local));
        self
    }

    /// Cleaner used in [`CleanupMode::Llm`].
    pub fn with_cleaner(self, cleaner: Arc<dyn Cleaner>) -> Self {
        self.set_cleaner(Some(cleaner));
        self
    }

    pub fn with_event_handler(
        mut self,
        handler: impl Fn(&PipelineEvent) + Send + Sync + 'static,
    ) -> Self {
        self.on_event = Arc::new(handler);
        self
    }

    pub fn set_settings(&self, settings: Settings) {
        *write(&self.settings) = settings;
    }

    pub fn settings(&self) -> Settings {
        read(&self.settings).clone()
    }

    pub fn set_transcriber(&self, transcriber: Arc<dyn Transcriber>) {
        *write(&self.transcriber) = transcriber;
    }

    pub fn set_local_fallback(&self, local: Option<Arc<dyn Transcriber>>) {
        *write(&self.local_fallback) = local;
    }

    pub fn set_cleaner(&self, cleaner: Option<Arc<dyn Cleaner>>) {
        *write(&self.cleaner) = cleaner;
    }

    /// Starts capture and emits [`PipelineEvent::RecordingStarted`].
    pub fn start(&self) -> Result<(), PipelineError> {
        let result = lock(&self.recorder).start();
        match result {
            Ok(()) => {
                tracing::info!("recording started");
                self.emit(PipelineEvent::RecordingStarted);
                Ok(())
            }
            Err(err) => Err(self.fail(err.into())),
        }
    }

    /// Discards the current recording and emits [`PipelineEvent::Cancelled`].
    pub fn cancel(&self) {
        lock(&self.recorder).cancel();
        tracing::info!("recording cancelled");
        self.emit(PipelineEvent::Cancelled);
    }

    /// Forwards a microphone level from the recorder adapter. Values are
    /// clamped to `[0.0, 1.0]`; NaN becomes `0.0`.
    pub fn report_level(&self, level: f32) {
        let level = if level.is_nan() {
            0.0
        } else {
            level.clamp(0.0, 1.0)
        };
        self.emit(PipelineEvent::Level(level));
    }

    /// Stops capture and runs the rest of the pipeline on the clip.
    pub async fn stop_and_process(&self) -> Result<ProcessOutcome, PipelineError> {
        let stopped = lock(&self.recorder).stop();
        match stopped {
            Ok(clip) => self.process(clip).await,
            Err(err) => Err(self.fail(err.into())),
        }
    }

    /// Runs trim → gate → STT → postprocess → cleanup → insert → history on
    /// an already-recorded 16 kHz clip. Emits `Failed` before returning an error.
    pub async fn process(&self, clip: AudioClip) -> Result<ProcessOutcome, PipelineError> {
        let snapshot = self.snapshot();
        match self.run(clip, snapshot).await {
            Ok(outcome) => Ok(outcome),
            Err(err) => Err(self.fail(err)),
        }
    }

    async fn run(&self, clip: AudioClip, snap: Snapshot) -> Result<ProcessOutcome, PipelineError> {
        let started = Instant::now();
        let settings = &snap.settings;
        let duration_ms = clip.duration_ms();

        // Trim + min-duration gate. Silence never reaches STT, which also
        // avoids whisper's silence hallucinations ("Thank you.").
        let trimmed = AudioClip::new(trim_silence(&clip.samples).to_vec());
        drop(clip);
        if is_no_speech(&trimmed.samples) {
            tracing::info!(duration_ms, "no speech detected; skipping transcription");
            return Ok(self.no_speech());
        }

        // Transcribe, falling back to the local model if the primary fails.
        self.emit(PipelineEvent::Transcribing);
        let opts = transcribe_options(settings);
        let mut engine = engine_name(settings.stt.engine);
        let stt_started = Instant::now();
        let raw = match snap.transcriber.transcribe(&trimmed, &opts).await {
            Ok(text) => text,
            Err(SttError::NoSpeech) => {
                tracing::info!(duration_ms, "transcriber reported no speech");
                return Ok(self.no_speech());
            }
            Err(err) => {
                let Some(local) = &snap.local_fallback else {
                    tracing::warn!(error = %err, engine, "transcription failed");
                    return Err(err.into());
                };
                tracing::warn!(error = %err, engine, "transcription failed; trying the local model");
                match local.transcribe(&trimmed, &opts).await {
                    Ok(text) => {
                        engine = ENGINE_LOCAL;
                        self.emit(PipelineEvent::Notice(Notice {
                            kind: NoticeKind::LocalFallback,
                            message: LOCAL_FALLBACK_MESSAGE.to_owned(),
                        }));
                        text
                    }
                    Err(SttError::NoSpeech) => return Ok(self.no_speech()),
                    Err(local_err) => {
                        tracing::warn!(error = %local_err, "local fallback transcription failed");
                        // The primary error is the one the user can act on.
                        return Err(err.into());
                    }
                }
            }
        };
        tracing::info!(
            engine,
            audio_ms = trimmed.duration_ms(),
            chars = raw.chars().count(),
            elapsed_ms = millis(stt_started.elapsed()),
            "transcribed"
        );

        // Post-process and clean up.
        let text = self.clean(&raw, settings, snap.cleaner.as_deref()).await;
        if text.trim().is_empty() {
            tracing::info!("transcript empty after post-processing");
            return Ok(self.no_speech());
        }

        // Insert. The inserter sleeps (paste-and-restore), so keep it off the
        // async workers.
        let insert_started = Instant::now();
        let inserter = Arc::clone(&self.inserter);
        let to_insert = text.clone();
        let outcome = tokio::task::spawn_blocking(move || inserter.insert(&to_insert))
            .await
            .unwrap_or_else(|_| Err(InsertError::Keyboard("the insertion task panicked".into())))?;
        tracing::info!(
            outcome = outcome_name(&outcome),
            chars = text.chars().count(),
            elapsed_ms = millis(insert_started.elapsed()),
            total_ms = millis(started.elapsed()),
            "inserted"
        );
        self.emit(PipelineEvent::Inserted(outcome.clone()));

        if settings.history.enabled {
            let entry = HistoryEntry {
                id: self.new_id(),
                timestamp: now_ms(),
                text,
                raw_text: raw,
                engine: engine.to_owned(),
                duration_ms,
                outcome: outcome.clone(),
            };
            if let Err(err) = self.history.append(&entry) {
                tracing::warn!(error = %err, "couldn't write the history entry");
            }
        }

        Ok(ProcessOutcome::Inserted(outcome))
    }

    /// Post-processing plus cleanup (spec *Cleanup with timeout + guard +
    /// fallback*). Never fails: every cleanup problem falls back to the rules
    /// text.
    async fn clean(&self, raw: &str, settings: &Settings, cleaner: Option<&dyn Cleaner>) -> String {
        let replacements = &settings.dictionary.replacements;
        let mode = settings.cleanup.mode;
        if mode == CleanupMode::Raw {
            return postprocess(
                raw,
                &PostProcessOptions {
                    remove_fillers: false,
                    replacements: replacements.clone(),
                },
            );
        }
        let rules_text = postprocess(
            raw,
            &PostProcessOptions {
                remove_fillers: true,
                replacements: replacements.clone(),
            },
        );
        if mode == CleanupMode::Rules || rules_text.trim().is_empty() {
            return rules_text;
        }
        let Some(cleaner) = cleaner else {
            tracing::warn!("llm cleanup selected but no cleaner is configured; using rules text");
            return rules_text;
        };

        self.emit(PipelineEvent::Cleaning);
        let ctx = cleanup_context(settings);
        let timeout = Duration::from_millis(settings.cleanup.timeout_ms);
        let cleanup_started = Instant::now();
        let result = match tokio::time::timeout(timeout, cleaner.clean(&rules_text, &ctx)).await {
            Ok(Ok(out)) if cleanup_guard::accept(&rules_text, &out) => Ok(out),
            Ok(Ok(_)) => Err(CleanupError::Rejected),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(CleanupError::Timeout),
        };
        let elapsed_ms = millis(cleanup_started.elapsed());
        match result {
            Ok(out) => {
                // The LLM may have re-spelled a replaced phrase.
                let cleaned = apply_replacements(out.trim(), replacements);
                tracing::info!(
                    input_chars = rules_text.chars().count(),
                    output_chars = cleaned.chars().count(),
                    elapsed_ms,
                    "cleanup accepted"
                );
                cleaned
            }
            Err(err) => {
                tracing::warn!(error = %err, elapsed_ms, "cleanup fell back to rules text");
                self.emit(PipelineEvent::Notice(Notice {
                    kind: NoticeKind::CleanupFallback,
                    message: err.to_string(),
                }));
                rules_text
            }
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            settings: self.settings(),
            transcriber: Arc::clone(&read(&self.transcriber)),
            local_fallback: read(&self.local_fallback).clone(),
            cleaner: read(&self.cleaner).clone(),
        }
    }

    fn no_speech(&self) -> ProcessOutcome {
        self.emit(PipelineEvent::NoSpeech);
        ProcessOutcome::NoSpeech
    }

    fn fail(&self, err: PipelineError) -> PipelineError {
        tracing::warn!(kind = ?err.kind(), error = %err, "dictation failed");
        self.emit(PipelineEvent::Failed(err.failure()));
        err
    }

    fn emit(&self, event: PipelineEvent) {
        (self.on_event)(&event);
    }

    fn new_id(&self) -> String {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{}-{seq}", now_ms())
    }
}

fn engine_name(engine: SttEngine) -> &'static str {
    match engine {
        SttEngine::Local => ENGINE_LOCAL,
        SttEngine::Cloud => ENGINE_CLOUD,
    }
}

fn outcome_name(outcome: &InsertOutcome) -> &'static str {
    match outcome {
        InsertOutcome::Pasted => "pasted",
        InsertOutcome::Typed => "typed",
        InsertOutcome::CopiedOnly { .. } => "copiedOnly",
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, millis)
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_serialize_with_type_tag() {
        let json = |e: &PipelineEvent| serde_json::to_string(e).unwrap();
        assert_eq!(
            json(&PipelineEvent::Transcribing),
            r#"{"type":"transcribing"}"#
        );
        assert_eq!(
            json(&PipelineEvent::Level(0.5)),
            r#"{"type":"level","data":0.5}"#
        );
        assert_eq!(
            json(&PipelineEvent::Inserted(InsertOutcome::CopiedOnly {
                reason: "blocked".into()
            })),
            r#"{"type":"inserted","data":{"kind":"copiedOnly","reason":"blocked"}}"#
        );
        assert_eq!(
            json(&PipelineEvent::Failed(Failure {
                kind: FailureKind::Transcription,
                message: "x".into()
            })),
            r#"{"type":"failed","data":{"kind":"transcription","message":"x"}}"#
        );
    }

    #[test]
    fn error_kinds() {
        assert_eq!(
            PipelineError::from(AudioError::NoDevice).kind(),
            FailureKind::Recording
        );
        assert_eq!(
            PipelineError::from(SttError::Timeout).kind(),
            FailureKind::Transcription
        );
        assert_eq!(
            PipelineError::from(InsertError::Blocked).kind(),
            FailureKind::Insertion
        );
        assert_eq!(
            PipelineError::from(SttError::Unauthorized).to_string(),
            SttError::Unauthorized.to_string()
        );
    }
}
