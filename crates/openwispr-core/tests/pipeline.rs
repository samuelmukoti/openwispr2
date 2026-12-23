//! Pipeline integration tests with fake ports (spec QA rows "Pipeline happy
//! path", "Pipeline cleanup timeout", "Pipeline cloud STT offline → local
//! fallback" and "Pipeline CopiedOnly").
//!
//! Timing tests run on tokio's paused clock, so they never wait on wall time.

use std::cell::RefCell;
use std::f32::consts::PI;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use openwispr_core::pipeline::LOCAL_FALLBACK_MESSAGE;
use openwispr_core::settings::{CleanupMode, Settings, SttEngine};
use openwispr_core::{
    AudioClip, AudioError, Cleaner, CleanupContext, CleanupError, FailureKind, HistoryEntry,
    HistorySink, InsertError, InsertOutcome, Inserter, NoticeKind, Pipeline, PipelineError,
    PipelineEvent, ProcessOutcome, Recorder, Replacement, SttError, TranscribeOptions, Transcriber,
};

const RATE: usize = 16_000;

/// Raw transcript with fillers and a dictionary phrase.
const RAW: &str = "um so I think, uh, we should ship open whisper today";
/// [`RAW`] after rules post-processing and the dictionary.
const RULES: &str = "So I think we should ship OpenWispr today";

// ---------------------------------------------------------------- fakes

struct FakeRecorder {
    clip: Result<AudioClip, AudioError>,
}

impl Recorder for FakeRecorder {
    fn start(&mut self) -> Result<(), AudioError> {
        Ok(())
    }

    fn stop(&mut self) -> Result<AudioClip, AudioError> {
        self.clip.clone()
    }

    fn cancel(&mut self) {}
}

struct FakeTranscriber {
    reply: Result<String, SttError>,
    delay: Duration,
    calls: AtomicUsize,
    clip_lens: Mutex<Vec<usize>>,
    prompts: Mutex<Vec<Option<String>>>,
}

impl FakeTranscriber {
    fn new(reply: Result<&str, SttError>) -> Arc<Self> {
        Self::with_delay(reply, Duration::ZERO)
    }

    fn with_delay(reply: Result<&str, SttError>, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            reply: reply.map(str::to_owned),
            delay,
            calls: AtomicUsize::new(0),
            clip_lens: Mutex::new(Vec::new()),
            prompts: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Transcriber for FakeTranscriber {
    async fn transcribe(
        &self,
        clip: &AudioClip,
        opts: &TranscribeOptions,
    ) -> Result<String, SttError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.clip_lens.lock().unwrap().push(clip.samples.len());
        self.prompts.lock().unwrap().push(opts.prompt.clone());
        tokio::time::sleep(self.delay).await;
        self.reply.clone()
    }
}

struct FakeCleaner {
    reply: Result<String, CleanupError>,
    delay: Duration,
    inputs: Mutex<Vec<String>>,
}

impl FakeCleaner {
    fn new(reply: Result<&str, CleanupError>) -> Arc<Self> {
        Self::with_delay(reply, Duration::ZERO)
    }

    fn with_delay(reply: Result<&str, CleanupError>, delay: Duration) -> Arc<Self> {
        Arc::new(Self {
            reply: reply.map(str::to_owned),
            delay,
            inputs: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait::async_trait]
impl Cleaner for FakeCleaner {
    async fn clean(&self, text: &str, _ctx: &CleanupContext) -> Result<String, CleanupError> {
        self.inputs.lock().unwrap().push(text.to_owned());
        tokio::time::sleep(self.delay).await;
        self.reply.clone()
    }
}

struct FakeInserter {
    reply: Result<InsertOutcome, InsertError>,
    calls: Mutex<Vec<String>>,
}

impl FakeInserter {
    fn new(reply: Result<InsertOutcome, InsertError>) -> Arc<Self> {
        Arc::new(Self {
            reply,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Inserter for FakeInserter {
    fn insert(&self, text: &str) -> Result<InsertOutcome, InsertError> {
        self.calls.lock().unwrap().push(text.to_owned());
        self.reply.clone()
    }
}

#[derive(Default)]
struct FakeHistory {
    entries: Mutex<Vec<HistoryEntry>>,
}

impl FakeHistory {
    fn entries(&self) -> Vec<HistoryEntry> {
        self.entries.lock().unwrap().clone()
    }
}

impl HistorySink for FakeHistory {
    fn append(&self, entry: &HistoryEntry) -> io::Result<()> {
        self.entries.lock().unwrap().push(entry.clone());
        Ok(())
    }
}

// ---------------------------------------------------------------- harness

fn silence(ms: usize) -> Vec<f32> {
    vec![0.0; RATE * ms / 1000]
}

fn tone(ms: usize) -> Vec<f32> {
    (0..RATE * ms / 1000)
        .map(|n| 0.3 * (2.0 * PI * 440.0 * n as f32 / RATE as f32).sin())
        .collect()
}

/// 500 ms silence, `speech_ms` of tone, 500 ms silence.
fn clip_with_speech(speech_ms: usize) -> AudioClip {
    let mut samples = silence(500);
    samples.extend(tone(speech_ms));
    samples.extend(silence(500));
    AudioClip::new(samples)
}

fn settings(mode: CleanupMode) -> Settings {
    let mut s = Settings::default();
    s.cleanup.mode = mode;
    s.cleanup.timeout_ms = 4000;
    s.dictionary.vocabulary = vec!["OpenWispr".into()];
    s.dictionary.replacements = vec![Replacement::new("open whisper", "OpenWispr")];
    s
}

struct Setup {
    settings: Settings,
    clip: Result<AudioClip, AudioError>,
    stt: Arc<FakeTranscriber>,
    local: Option<Arc<FakeTranscriber>>,
    cleaner: Option<Arc<FakeCleaner>>,
    inserter: Arc<FakeInserter>,
}

impl Setup {
    fn new(mode: CleanupMode) -> Self {
        Self {
            settings: settings(mode),
            clip: Ok(clip_with_speech(1000)),
            stt: FakeTranscriber::new(Ok(RAW)),
            local: None,
            cleaner: None,
            inserter: FakeInserter::new(Ok(InsertOutcome::Pasted)),
        }
    }

    fn llm(reply: Result<&str, CleanupError>) -> Self {
        let mut setup = Self::new(CleanupMode::Llm);
        setup.cleaner = Some(FakeCleaner::new(reply));
        setup
    }

    fn build(self) -> Harness {
        // Before any pipeline callsite fires, so interest is never cached
        // without the capture subscriber.
        install_log_capture();
        let events = Arc::new(Mutex::new(Vec::new()));
        let history = Arc::new(FakeHistory::default());
        let sink = Arc::clone(&events);
        let mut pipeline = Pipeline::new(
            Box::new(FakeRecorder { clip: self.clip }),
            self.stt.clone(),
            self.inserter.clone(),
            history.clone(),
            self.settings,
        )
        .with_event_handler(move |e: &PipelineEvent| sink.lock().unwrap().push(e.clone()));
        if let Some(local) = &self.local {
            pipeline = pipeline.with_local_fallback(local.clone());
        }
        if let Some(cleaner) = &self.cleaner {
            pipeline = pipeline.with_cleaner(cleaner.clone());
        }
        Harness {
            pipeline,
            events,
            stt: self.stt,
            local: self.local,
            cleaner: self.cleaner,
            inserter: self.inserter,
            history,
        }
    }
}

struct Harness {
    pipeline: Pipeline,
    events: Arc<Mutex<Vec<PipelineEvent>>>,
    stt: Arc<FakeTranscriber>,
    local: Option<Arc<FakeTranscriber>>,
    cleaner: Option<Arc<FakeCleaner>>,
    inserter: Arc<FakeInserter>,
    history: Arc<FakeHistory>,
}

impl Harness {
    /// start → stop_and_process.
    async fn dictate(&self) -> Result<ProcessOutcome, PipelineError> {
        self.pipeline.start().expect("start");
        self.pipeline.stop_and_process().await
    }

    fn events(&self) -> Vec<PipelineEvent> {
        self.events.lock().unwrap().clone()
    }

    fn has_failed(&self) -> bool {
        self.events()
            .iter()
            .any(|e| matches!(e, PipelineEvent::Failed(_)))
    }

    fn notices(&self) -> Vec<NoticeKind> {
        self.events()
            .iter()
            .filter_map(|e| match e {
                PipelineEvent::Notice(n) => Some(n.kind),
                _ => None,
            })
            .collect()
    }

    fn cleaner_inputs(&self) -> Vec<String> {
        self.cleaner
            .as_ref()
            .map(|c| c.inputs.lock().unwrap().clone())
            .unwrap_or_default()
    }
}

// ---------------------------------------------------------------- tests

#[tokio::test(start_paused = true)]
async fn happy_path_events_text_and_history() {
    let mut setup = Setup::llm(Ok("So I think we should ship open whisper today."));
    setup.stt = FakeTranscriber::with_delay(Ok(RAW), Duration::from_millis(700));
    let h = setup.build();

    let outcome = h.dictate().await.unwrap();

    assert_eq!(outcome, ProcessOutcome::Inserted(InsertOutcome::Pasted));
    assert_eq!(
        h.events(),
        vec![
            PipelineEvent::RecordingStarted,
            PipelineEvent::Transcribing,
            PipelineEvent::Cleaning,
            PipelineEvent::Inserted(InsertOutcome::Pasted),
        ]
    );
    // Postprocessed (fillers, capitalization, dictionary) then cleaned, with
    // the dictionary re-applied to the cleaner output.
    assert_eq!(h.cleaner_inputs(), vec![RULES.to_owned()]);
    let expected = "So I think we should ship OpenWispr today.";
    assert_eq!(h.inserter.calls(), vec![expected.to_owned()]);

    // STT got the trimmed clip (1 s speech + 200 ms padding each side) and
    // the vocabulary prompt.
    let len = h.stt.clip_lens.lock().unwrap()[0];
    assert!((1400 * 16..=1430 * 16).contains(&len), "trimmed len {len}");
    assert_eq!(
        h.stt.prompts.lock().unwrap()[0].as_deref(),
        Some("OpenWispr")
    );

    let entries = h.history.entries();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.text, expected);
    assert_eq!(entry.raw_text, RAW);
    assert_eq!(entry.engine, "local");
    assert_eq!(entry.duration_ms, 2000);
    assert_eq!(entry.outcome, InsertOutcome::Pasted);
    assert!(!entry.id.is_empty());
}

#[tokio::test(start_paused = true)]
async fn rules_mode_skips_the_cleaner() {
    let mut setup = Setup::new(CleanupMode::Rules);
    // Configured but must not be called outside llm mode.
    setup.cleaner = Some(FakeCleaner::new(Ok("something else entirely")));
    let h = setup.build();

    h.dictate().await.unwrap();

    assert_eq!(h.inserter.calls(), vec![RULES.to_owned()]);
    assert!(h.cleaner_inputs().is_empty());
    assert!(!h.events().contains(&PipelineEvent::Cleaning));
}

#[tokio::test(start_paused = true)]
async fn raw_mode_keeps_fillers_but_applies_dictionary() {
    let h = Setup::new(CleanupMode::Raw).build();

    h.dictate().await.unwrap();

    assert_eq!(
        h.inserter.calls(),
        vec!["um so I think, uh, we should ship OpenWispr today".to_owned()]
    );
}

#[tokio::test(start_paused = true)]
async fn cleanup_timeout_inserts_rules_text_within_budget() {
    let mut setup = Setup::new(CleanupMode::Llm);
    setup.cleaner = Some(FakeCleaner::with_delay(
        Ok("So I think we should ship OpenWispr today."),
        Duration::from_secs(30),
    ));
    let h = setup.build();

    let t0 = tokio::time::Instant::now();
    let outcome = h.dictate().await.unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(outcome, ProcessOutcome::Inserted(InsertOutcome::Pasted));
    assert_eq!(h.inserter.calls(), vec![RULES.to_owned()]);
    assert!(
        elapsed >= Duration::from_millis(4000) && elapsed <= Duration::from_millis(4100),
        "inserted after {elapsed:?}"
    );
    assert!(!h.has_failed());
    assert_eq!(h.notices(), vec![NoticeKind::CleanupFallback]);
    assert_eq!(h.history.entries()[0].text, RULES);
}

#[tokio::test(start_paused = true)]
async fn guard_rejections_fall_back_to_rules_text() {
    let long_answer = "Sure! Here is a detailed plan for shipping OpenWispr today, \
                       including testing, packaging, release notes and a launch announcement.";
    let cases: [(&str, Result<&str, CleanupError>); 4] = [
        ("long answer", Ok(long_answer)),
        ("empty", Ok("   ")),
        ("echoed tags", Ok("<transcript>So I think</transcript>")),
        ("truncated", Err(CleanupError::Truncated)),
    ];
    for (name, reply) in cases {
        let h = Setup::llm(reply).build();

        let outcome = h.dictate().await.unwrap();

        assert_eq!(
            outcome,
            ProcessOutcome::Inserted(InsertOutcome::Pasted),
            "{name}"
        );
        assert_eq!(h.inserter.calls(), vec![RULES.to_owned()], "{name}");
        assert!(!h.has_failed(), "{name}");
        assert_eq!(h.notices(), vec![NoticeKind::CleanupFallback], "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn valid_cleanup_has_dictionary_reapplied() {
    // The LLM fixes punctuation but spells the product name its own way.
    let h = Setup::llm(Ok("So, I think we should ship Open Whisper today!")).build();

    h.dictate().await.unwrap();

    assert_eq!(
        h.inserter.calls(),
        vec!["So, I think we should ship OpenWispr today!".to_owned()]
    );
    assert!(h.notices().is_empty());
}

#[tokio::test(start_paused = true)]
async fn cloud_failure_falls_back_to_local_with_notice() {
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.settings.stt.engine = SttEngine::Cloud;
    setup.stt = FakeTranscriber::new(Err(SttError::Network("offline".into())));
    setup.local = Some(FakeTranscriber::new(Ok("hello from the local model")));
    let h = setup.build();

    let outcome = h.dictate().await.unwrap();

    assert_eq!(outcome, ProcessOutcome::Inserted(InsertOutcome::Pasted));
    assert_eq!(h.stt.calls(), 1);
    assert_eq!(h.local.as_ref().unwrap().calls(), 1);
    assert_eq!(
        h.inserter.calls(),
        vec!["hello from the local model".to_owned()]
    );
    let notice = h
        .events()
        .into_iter()
        .find_map(|e| match e {
            PipelineEvent::Notice(n) => Some(n),
            _ => None,
        })
        .expect("notice emitted");
    assert_eq!(notice.kind, NoticeKind::LocalFallback);
    assert_eq!(notice.message, LOCAL_FALLBACK_MESSAGE);
    assert!(!h.has_failed());
    assert_eq!(h.history.entries()[0].engine, "local");
}

#[tokio::test(start_paused = true)]
async fn cloud_failure_without_local_model_fails_and_keeps_nothing() {
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.settings.stt.engine = SttEngine::Cloud;
    setup.stt = FakeTranscriber::new(Err(SttError::Unauthorized));
    let h = setup.build();

    let err = h.dictate().await.unwrap_err();

    assert_eq!(err, PipelineError::Stt(SttError::Unauthorized));
    let failed = h
        .events()
        .into_iter()
        .find_map(|e| match e {
            PipelineEvent::Failed(f) => Some(f),
            _ => None,
        })
        .expect("failed event");
    assert_eq!(failed.kind, FailureKind::Transcription);
    assert_eq!(failed.message, SttError::Unauthorized.to_string());
    assert!(h.inserter.calls().is_empty());
    assert!(h.history.entries().is_empty());
}

#[tokio::test(start_paused = true)]
async fn successful_cloud_transcription_records_cloud_engine() {
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.settings.stt.engine = SttEngine::Cloud;
    setup.local = Some(FakeTranscriber::new(Ok("unused")));
    let h = setup.build();

    h.dictate().await.unwrap();

    assert_eq!(h.local.as_ref().unwrap().calls(), 0);
    assert!(h.notices().is_empty());
    assert_eq!(h.history.entries()[0].engine, "cloud");
}

#[tokio::test(start_paused = true)]
async fn copied_only_is_surfaced_and_recorded() {
    let copied = InsertOutcome::CopiedOnly {
        reason: "target window is elevated or blocked input".into(),
    };
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.inserter = FakeInserter::new(Ok(copied.clone()));
    let h = setup.build();

    let outcome = h.dictate().await.unwrap();

    assert_eq!(outcome, ProcessOutcome::Inserted(copied.clone()));
    assert!(h
        .events()
        .contains(&PipelineEvent::Inserted(copied.clone())));
    assert!(!h.has_failed());
    assert_eq!(h.history.entries()[0].outcome, copied);
}

#[tokio::test(start_paused = true)]
async fn no_speech_skips_transcription() {
    for (name, clip) in [
        ("silence", AudioClip::new(silence(2000))),
        ("too short", clip_with_speech(150)),
        ("empty", AudioClip::default()),
    ] {
        let mut setup = Setup::new(CleanupMode::Rules);
        setup.clip = Ok(clip);
        let h = setup.build();

        let outcome = h.dictate().await.unwrap();

        assert_eq!(outcome, ProcessOutcome::NoSpeech, "{name}");
        assert_eq!(
            h.events(),
            vec![PipelineEvent::RecordingStarted, PipelineEvent::NoSpeech],
            "{name}"
        );
        assert_eq!(h.stt.calls(), 0, "{name}");
        assert!(h.inserter.calls().is_empty(), "{name}");
        assert!(h.history.entries().is_empty(), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn artifact_only_transcript_is_no_speech() {
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.stt = FakeTranscriber::new(Ok(" [BLANK_AUDIO] "));
    let h = setup.build();

    assert_eq!(h.dictate().await.unwrap(), ProcessOutcome::NoSpeech);
    assert!(h.events().contains(&PipelineEvent::NoSpeech));
    assert!(h.inserter.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn history_disabled_writes_nothing() {
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.settings.history.enabled = false;
    let h = setup.build();

    h.dictate().await.unwrap();

    assert_eq!(h.inserter.calls().len(), 1);
    assert!(h.history.entries().is_empty());
}

#[tokio::test(start_paused = true)]
async fn recorder_and_inserter_errors_emit_failed() {
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.clip = Err(AudioError::Disconnected);
    let h = setup.build();
    assert_eq!(
        h.dictate().await.unwrap_err(),
        PipelineError::Audio(AudioError::Disconnected)
    );
    assert_eq!(h.stt.calls(), 0);
    assert!(h.has_failed());

    let mut setup = Setup::new(CleanupMode::Rules);
    setup.inserter = FakeInserter::new(Err(InsertError::Clipboard("busy".into())));
    let h = setup.build();
    let err = h.dictate().await.unwrap_err();
    assert_eq!(err.kind(), FailureKind::Insertion);
    assert!(h.has_failed());
    assert!(h.history.entries().is_empty());
}

#[tokio::test(start_paused = true)]
async fn level_cancel_and_runtime_settings() {
    let h = Setup::new(CleanupMode::Rules).build();
    h.pipeline.report_level(0.4);
    h.pipeline.report_level(3.0);
    h.pipeline.report_level(f32::NAN);
    h.pipeline.cancel();
    assert_eq!(
        h.events(),
        vec![
            PipelineEvent::Level(0.4),
            PipelineEvent::Level(1.0),
            PipelineEvent::Level(0.0),
            PipelineEvent::Cancelled,
        ]
    );

    // Swapping settings at runtime affects the next dictation.
    let mut raw = h.pipeline.settings();
    raw.cleanup.mode = CleanupMode::Raw;
    raw.dictionary.replacements.clear();
    h.pipeline.set_settings(raw);
    h.dictate().await.unwrap();
    assert_eq!(h.inserter.calls(), vec![RAW.to_owned()]);
}

// ------------------------------------------------- privacy: tracing capture

// A thread-scoped subscriber (`set_default`) is unreliable here: tracing
// caches per-callsite interest globally, and tests running in parallel on
// other threads race with it. Instead one global INFO subscriber is installed
// before any pipeline is built, and it writes into a per-thread buffer. Every
// test runs on its own current-thread runtime, so each capture only sees that
// test's events.

thread_local! {
    static CAPTURE: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

/// Writes into the current thread's capture buffer, if one is active.
struct ThreadLogWriter;

impl io::Write for ThreadLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        CAPTURE.with_borrow_mut(|capture| {
            if let Some(out) = capture {
                out.extend_from_slice(buf);
            }
        });
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn install_log_capture() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(|| ThreadLogWriter)
            .finish();
        tracing::subscriber::set_global_default(subscriber)
            .expect("no other global subscriber in this test binary");
    });
}

/// Starts capturing INFO+ logs emitted on this thread.
fn start_capture() {
    CAPTURE.set(Some(Vec::new()));
}

fn take_capture() -> String {
    String::from_utf8(CAPTURE.take().unwrap_or_default()).expect("utf-8 logs")
}

#[tokio::test(start_paused = true)]
async fn no_transcript_text_is_logged_at_info_or_above() {
    install_log_capture();
    start_capture();

    const SECRET_RAW: &str = "um the quokka password is zebracorn";
    const SECRET_CLEAN: &str = "The quokka password is zebracorn.";
    const SECRET_LOCAL: &str = "platypus marmalade";

    // Accepted LLM cleanup.
    let mut setup = Setup::llm(Ok(SECRET_CLEAN));
    setup.stt = FakeTranscriber::new(Ok(SECRET_RAW));
    setup.build().dictate().await.unwrap();

    // Rejected cleanup + CopiedOnly.
    let mut setup = Setup::llm(Ok("<transcript>quokka zebracorn</transcript>"));
    setup.stt = FakeTranscriber::new(Ok(SECRET_RAW));
    setup.inserter = FakeInserter::new(Ok(InsertOutcome::CopiedOnly {
        reason: "blocked".into(),
    }));
    setup.build().dictate().await.unwrap();

    // Cloud failure → local fallback.
    let mut setup = Setup::new(CleanupMode::Rules);
    setup.settings.stt.engine = SttEngine::Cloud;
    setup.stt = FakeTranscriber::new(Err(SttError::Timeout));
    setup.local = Some(FakeTranscriber::new(Ok(SECRET_LOCAL)));
    setup.build().dictate().await.unwrap();

    let output = take_capture();
    // The capture works: the pipeline did log lengths/durations.
    assert!(
        output.contains("inserted"),
        "no pipeline logs captured: {output:?}"
    );
    assert!(output.contains("chars="), "lengths are logged");
    for word in ["quokka", "zebracorn", "password", "platypus", "marmalade"] {
        assert!(
            !output.contains(word),
            "transcript word {word:?} leaked into logs:\n{output}"
        );
    }
}
