//! Local speech-to-text with whisper.cpp (through whisper-rs 0.16), behind
//! [`openwispr_core::Transcriber`].
//!
//! The GGML model is loaded once, either by [`LocalWhisper::load`] (the
//! background warm-up at startup) or by the first dictation, which waits for
//! it. It then stays in memory together with one decoder state behind a
//! [`Mutex`]. Every call builds a fresh [`FullParams`] (it borrows the
//! language and is consumed by `full()`), and decoding runs in
//! [`tokio::task::spawn_blocking`] so it never blocks the async runtime.
//!
//! CPU only by default. The crate's `vulkan` feature turns on whisper-rs's
//! Vulkan backend, and `WhisperContextParameters::default()` then uses the GPU.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use openwispr_core::{AudioClip, SttError, TranscribeOptions, Transcriber, SAMPLE_RATE};
use tokio::sync::OnceCell;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

/// Upper bound for decoder threads. More rarely speeds up whisper.cpp.
const MAX_THREADS: usize = 8;
/// Used when the number of CPUs can't be determined (whisper.cpp's default).
const FALLBACK_THREADS: usize = 4;

/// whisper.cpp transcriber for one GGML model file.
pub struct LocalWhisper {
    model_path: PathBuf,
    engine: OnceCell<Arc<Engine>>,
}

/// The loaded model and its single decoder state.
struct Engine {
    /// The model weights, loaded once. `state` holds its own reference too;
    /// this field keeps the "context + state" pairing explicit.
    _context: WhisperContext,
    /// One state: dictations are sequential, and a second state would double
    /// the decoder memory.
    state: Mutex<WhisperState>,
}

impl LocalWhisper {
    /// Doesn't touch the file. Call [`load`](Self::load) to warm the model up.
    pub fn new(model_path: impl Into<PathBuf>) -> Self {
        Self {
            model_path: model_path.into(),
            engine: OnceCell::new(),
        }
    }

    /// The model file this transcriber loads.
    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    /// True once the model is loaded and dictation won't wait for it.
    pub fn is_ready(&self) -> bool {
        self.engine.initialized()
    }

    /// Loads the model if it isn't loaded yet. Concurrent callers, including
    /// [`transcribe`](Transcriber::transcribe), wait for the same load. After a
    /// failure, the next call tries again.
    ///
    /// Errors: [`SttError::ModelNotInstalled`] when the file is missing, and
    /// [`SttError::Engine`] when whisper.cpp can't load it (e.g. a corrupt file).
    pub async fn load(&self) -> Result<(), SttError> {
        self.engine().await.map(drop)
    }

    async fn engine(&self) -> Result<Arc<Engine>, SttError> {
        self.engine
            .get_or_try_init(|| async {
                let path = self.model_path.clone();
                let engine = tokio::task::spawn_blocking(move || Engine::load(&path))
                    .await
                    .map_err(join_error)??;
                Ok(Arc::new(engine))
            })
            .await
            .cloned()
    }
}

#[async_trait::async_trait]
impl Transcriber for LocalWhisper {
    async fn transcribe(
        &self,
        clip: &AudioClip,
        opts: &TranscribeOptions,
    ) -> Result<String, SttError> {
        if clip.samples.is_empty() {
            return Err(SttError::NoSpeech);
        }
        if clip.sample_rate != SAMPLE_RATE {
            return Err(SttError::Engine(format!(
                "expected {SAMPLE_RATE} Hz audio, got {} Hz",
                clip.sample_rate
            )));
        }

        let engine = self.engine().await?;
        let samples = clip.samples.clone();
        let language = opts.language.clone();
        let prompt = opts.prompt.clone();
        tokio::task::spawn_blocking(move || {
            engine.transcribe(&samples, language.as_deref(), prompt.as_deref())
        })
        .await
        .map_err(join_error)?
    }
}

impl Engine {
    fn load(path: &Path) -> Result<Self, SttError> {
        if !path.is_file() {
            return Err(SttError::ModelNotInstalled);
        }
        // Route whisper.cpp/GGML logs into `tracing`. Only the first call has an effect.
        whisper_rs::install_logging_hooks();

        let context = WhisperContext::new_with_params(path, WhisperContextParameters::default())
            .map_err(|err| SttError::Engine(format!("couldn't load the speech model ({err})")))?;
        let state = context.create_state().map_err(|err| {
            SttError::Engine(format!("couldn't create the decoder state ({err})"))
        })?;
        tracing::info!(model = %path.display(), "local whisper model loaded");
        Ok(Self {
            _context: context,
            state: Mutex::new(state),
        })
    }

    /// Blocking. `language` is an ISO-639-1 code, `None` auto-detects.
    /// `prompt` is the dictionary vocabulary.
    fn transcribe(
        &self,
        samples: &[f32],
        language: Option<&str>,
        prompt: Option<&str>,
    ) -> Result<String, SttError> {
        // whisper-rs panics on interior NULs, so drop such values.
        let language = language.filter(|lang| !lang.is_empty() && !lang.contains('\0'));
        let prompt = prompt.map(|prompt| prompt.replace('\0', ""));

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(thread_count());
        params.set_translate(false);
        params.set_language(language);
        if let Some(prompt) = prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
            params.set_initial_prompt(prompt);
        }
        // Each dictation stands alone: don't feed the previous text back in.
        params.set_no_context(true);
        params.set_no_timestamps(true);
        // Fewer "[Music]"/blank hallucinations. Post-processing strips the rest.
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        // whisper.cpp would otherwise print the transcript to stdout.
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        let mut state = self.state.lock().map_err(|_| {
            SttError::Engine("the decoder is unusable after an earlier failure".into())
        })?;
        state
            .full(params, samples)
            .map_err(|err| SttError::Engine(err.to_string()))?;

        let mut text = String::new();
        for segment in state.as_iter() {
            let piece = segment
                .to_str_lossy()
                .map_err(|err| SttError::Engine(err.to_string()))?;
            text.push_str(&piece);
        }
        Ok(text.trim().to_owned())
    }
}

fn thread_count() -> i32 {
    let cpus = std::thread::available_parallelism().map_or(FALLBACK_THREADS, |n| n.get());
    // At most MAX_THREADS, so the cast can't truncate.
    cpus.clamp(1, MAX_THREADS) as i32
}

fn join_error(err: tokio::task::JoinError) -> SttError {
    if err.is_panic() {
        SttError::Engine("whisper.cpp crashed".into())
    } else {
        SttError::Engine("the transcription was cancelled".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn missing_model_is_not_installed() {
        let whisper = LocalWhisper::new("does/not/exist/ggml-base.en.bin");
        assert!(!whisper.is_ready());
        assert_eq!(block_on(whisper.load()), Err(SttError::ModelNotInstalled));
        assert!(!whisper.is_ready());

        let clip = AudioClip::new(vec![0.1; 16_000]);
        let result = block_on(whisper.transcribe(&clip, &TranscribeOptions::default()));
        assert_eq!(result, Err(SttError::ModelNotInstalled));
    }

    #[test]
    fn empty_clip_is_no_speech_without_loading() {
        let whisper = LocalWhisper::new("does/not/exist.bin");
        let result =
            block_on(whisper.transcribe(&AudioClip::default(), &TranscribeOptions::default()));
        assert_eq!(result, Err(SttError::NoSpeech));
    }

    #[test]
    fn thread_count_is_bounded() {
        let n = thread_count();
        assert!((1..=MAX_THREADS as i32).contains(&n));
    }
}
