//! OpenAI cloud speech-to-text: `POST {base}/v1/audio/transcriptions`.
//!
//! The clip is uploaded as a 16-bit PCM WAV (`file` = `audio.wav`,
//! `audio/wav`) with the `model`, plus `language` (omitted for auto-detect)
//! and `prompt` (omitted when the vocabulary is empty).

use std::fmt;
use std::time::Duration;

use reqwest::header::AUTHORIZATION;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;

use super::{language_code, ClientConfig};
use crate::error::SttError;
use crate::traits::{AudioClip, TranscribeOptions, Transcriber};
use crate::wav::encode_wav;

pub const TRANSCRIPTIONS_PATH: &str = "/v1/audio/transcriptions";
/// File name of the uploaded clip.
pub const UPLOAD_FILE_NAME: &str = "audio.wav";

const BASE_TIMEOUT: Duration = Duration::from_secs(15);

/// Request timeout for a clip of `duration_ms`: 15 s plus 1 s per started
/// 10 s of audio.
pub fn request_timeout(duration_ms: u64) -> Duration {
    BASE_TIMEOUT + Duration::from_secs(duration_ms.div_ceil(10_000))
}

#[derive(Deserialize)]
struct TranscriptionResponse {
    text: String,
}

/// OpenAI transcription client.
#[derive(Clone)]
pub struct OpenAiTranscriber {
    config: ClientConfig,
}

impl OpenAiTranscriber {
    pub fn new(config: ClientConfig) -> Self {
        Self { config }
    }

    fn form(&self, clip: &AudioClip, opts: &TranscribeOptions) -> Result<Form, SttError> {
        let wav = encode_wav(&clip.samples, clip.sample_rate);
        let file = Part::bytes(wav)
            .file_name(UPLOAD_FILE_NAME)
            .mime_str("audio/wav")
            .map_err(|e| SttError::Engine(e.without_url().to_string()))?;
        let mut form = Form::new()
            .part("file", file)
            .text("model", self.config.model.clone());
        if let Some(language) = opts.language.as_deref().and_then(language_code) {
            form = form.text("language", language.to_owned());
        }
        if let Some(prompt) = opts.prompt.as_deref().filter(|p| !p.trim().is_empty()) {
            form = form.text("prompt", prompt.to_owned());
        }
        Ok(form)
    }
}

impl fmt::Debug for OpenAiTranscriber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiTranscriber")
            .field("config", &self.config)
            .finish()
    }
}

#[async_trait::async_trait]
impl Transcriber for OpenAiTranscriber {
    async fn transcribe(
        &self,
        clip: &AudioClip,
        opts: &TranscribeOptions,
    ) -> Result<String, SttError> {
        let auth = self
            .config
            .key_header("Bearer ")
            .ok_or(SttError::MissingApiKey)?;
        let response = self
            .config
            .client
            .post(self.config.url(TRANSCRIPTIONS_PATH))
            .header(AUTHORIZATION, auth)
            .timeout(request_timeout(clip.duration_ms()))
            .multipart(self.form(clip, opts)?)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            tracing::warn!(status = status.as_u16(), "OpenAI transcription failed");
            return Err(SttError::from_status(status.as_u16()));
        }
        let body: TranscriptionResponse = response.json().await?;
        Ok(body.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_grows_one_second_per_ten_seconds_of_audio() {
        assert_eq!(request_timeout(0), Duration::from_secs(15));
        assert_eq!(request_timeout(1), Duration::from_secs(16));
        assert_eq!(request_timeout(10_000), Duration::from_secs(16));
        assert_eq!(request_timeout(10_001), Duration::from_secs(17));
        assert_eq!(request_timeout(300_000), Duration::from_secs(45));
    }

    #[test]
    fn debug_redacts_key() {
        let t = OpenAiTranscriber::new(ClientConfig::new(
            "sk-secret",
            "http://h",
            reqwest::Client::new(),
            "gpt-4o-mini-transcribe",
        ));
        let text = format!("{t:?}");
        assert!(!text.contains("sk-secret"));
        assert!(text.contains("gpt-4o-mini-transcribe"));
    }
}
