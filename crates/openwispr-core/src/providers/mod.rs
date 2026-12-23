//! Cloud provider HTTP clients and the factory that builds them from
//! [`Settings`] plus the user's API keys.
//!
//! - [`OpenAiTranscriber`]: OpenAI `/v1/audio/transcriptions` (cloud STT).
//! - [`AnthropicCleaner`]: Anthropic `/v1/messages` (LLM cleanup).
//! - [`OpenAiCleaner`]: OpenAI `/v1/chat/completions` (LLM cleanup).
//!
//! Every client is built from a [`ClientConfig`] (`{api_key, base_url,
//! client, model}`), so tests point `base_url` at a mock server. Keys are
//! never logged: the `Debug` impls redact them and the auth headers are
//! marked sensitive.

pub mod anthropic_cleanup;
pub mod openai_cleanup;
pub mod openai_stt;

use std::fmt;
use std::sync::Arc;

use reqwest::header::HeaderValue;

use crate::dictionary::vocabulary_prompt;
use crate::error::{CleanupError, SttError};
use crate::settings::{CleanupMode, CleanupProvider, Settings, SttEngine};
use crate::traits::{Cleaner, CleanupContext, TranscribeOptions, Transcriber};

pub use anthropic_cleanup::{AnthropicCleaner, DEFAULT_ANTHROPIC_VERSION};
pub use openai_cleanup::OpenAiCleaner;
pub use openai_stt::OpenAiTranscriber;

pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com";
pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";

/// Placeholder printed instead of an API key.
pub(crate) const REDACTED: &str = "[redacted]";

/// Connection settings shared by every provider client.
#[derive(Clone)]
pub struct ClientConfig {
    pub api_key: String,
    /// Scheme and host, e.g. `https://api.openai.com`. A trailing `/` is ignored.
    pub base_url: String,
    pub client: reqwest::Client,
    pub model: String,
}

impl ClientConfig {
    pub fn new(
        api_key: impl Into<String>,
        base_url: impl Into<String>,
        client: reqwest::Client,
        model: impl Into<String>,
    ) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: base_url.into(),
            client,
            model: model.into(),
        }
    }

    /// `{base_url}{path}` with exactly one `/` between them.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url.trim_end_matches('/'))
    }

    /// The key as a sensitive header value, or `None` if it is blank or
    /// contains characters a header can't carry.
    pub(crate) fn key_header(&self, prefix: &str) -> Option<HeaderValue> {
        let key = self.api_key.trim();
        if key.is_empty() {
            return None;
        }
        let mut value = HeaderValue::from_str(&format!("{prefix}{key}")).ok()?;
        value.set_sensitive(true);
        Some(value)
    }
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("api_key", &REDACTED)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// API keys read from the keystore (or server env) at call time.
#[derive(Clone, Default)]
pub struct ApiKeys {
    pub openai: Option<String>,
    pub anthropic: Option<String>,
}

impl fmt::Debug for ApiKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mask = |k: &Option<String>| k.as_ref().map(|_| REDACTED);
        f.debug_struct("ApiKeys")
            .field("openai", &mask(&self.openai))
            .field("anthropic", &mask(&self.anthropic))
            .finish()
    }
}

/// Where the providers live, and the `anthropic-version` header override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub openai_base_url: String,
    pub anthropic_base_url: String,
    /// Overrides [`DEFAULT_ANTHROPIC_VERSION`] when set.
    pub anthropic_version: Option<String>,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            openai_base_url: DEFAULT_OPENAI_BASE_URL.into(),
            anthropic_base_url: DEFAULT_ANTHROPIC_BASE_URL.into(),
            anthropic_version: None,
        }
    }
}

/// Builds the cloud [`Transcriber`] and [`Cleaner`] selected by [`Settings`].
#[derive(Debug, Clone)]
pub struct ProviderFactory {
    pub client: reqwest::Client,
    pub keys: ApiKeys,
    pub endpoints: Endpoints,
}

impl ProviderFactory {
    pub fn new(client: reqwest::Client, keys: ApiKeys, endpoints: Endpoints) -> Self {
        Self {
            client,
            keys,
            endpoints,
        }
    }

    /// The cloud transcriber for `stt.engine = "cloud"`, or `Ok(None)` for
    /// the local engine (local whisper lives in the platform crates).
    pub fn transcriber(
        &self,
        settings: &Settings,
    ) -> Result<Option<Arc<dyn Transcriber>>, SttError> {
        if settings.stt.engine != SttEngine::Cloud {
            return Ok(None);
        }
        let key = present(&self.keys.openai).ok_or(SttError::MissingApiKey)?;
        Ok(Some(Arc::new(OpenAiTranscriber::new(ClientConfig::new(
            key,
            &self.endpoints.openai_base_url,
            self.client.clone(),
            &settings.stt.cloud_model,
        )))))
    }

    /// The LLM cleaner for `cleanup.mode = "llm"`, or `Ok(None)` for the
    /// `raw` and `rules` modes.
    pub fn cleaner(&self, settings: &Settings) -> Result<Option<Arc<dyn Cleaner>>, CleanupError> {
        if settings.cleanup.mode != CleanupMode::Llm {
            return Ok(None);
        }
        let model = settings.cleanup.model();
        let cleaner: Arc<dyn Cleaner> = match settings.cleanup.provider {
            CleanupProvider::Anthropic => {
                let key = present(&self.keys.anthropic).ok_or(CleanupError::MissingApiKey)?;
                let config = ClientConfig::new(
                    key,
                    &self.endpoints.anthropic_base_url,
                    self.client.clone(),
                    model,
                );
                let mut cleaner = AnthropicCleaner::new(config);
                if let Some(version) = &self.endpoints.anthropic_version {
                    cleaner = cleaner.with_api_version(version);
                }
                Arc::new(cleaner)
            }
            CleanupProvider::Openai => {
                let key = present(&self.keys.openai).ok_or(CleanupError::MissingApiKey)?;
                Arc::new(OpenAiCleaner::new(ClientConfig::new(
                    key,
                    &self.endpoints.openai_base_url,
                    self.client.clone(),
                    model,
                )))
            }
        };
        Ok(Some(cleaner))
    }
}

/// STT options from settings: no language for `"auto"`, and no prompt when
/// the vocabulary is empty.
pub fn transcribe_options(settings: &Settings) -> TranscribeOptions {
    TranscribeOptions {
        language: language_code(&settings.stt.language).map(str::to_owned),
        prompt: vocabulary_prompt(&settings.dictionary.vocabulary),
    }
}

/// Cleanup context from settings.
pub fn cleanup_context(settings: &Settings) -> CleanupContext {
    CleanupContext {
        vocabulary: settings.dictionary.vocabulary.clone(),
    }
}

/// `None` for `"auto"` or a blank language, otherwise the trimmed code.
pub(crate) fn language_code(language: &str) -> Option<&str> {
    let language = language.trim();
    (!language.is_empty() && !language.eq_ignore_ascii_case("auto")).then_some(language)
}

fn present(key: &Option<String>) -> Option<&str> {
    key.as_deref().map(str::trim).filter(|k| !k.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factory(keys: ApiKeys) -> ProviderFactory {
        ProviderFactory::new(reqwest::Client::new(), keys, Endpoints::default())
    }

    fn all_keys() -> ApiKeys {
        ApiKeys {
            openai: Some("sk-openai-secret".into()),
            anthropic: Some("sk-ant-secret".into()),
        }
    }

    #[test]
    fn url_joins_with_one_slash() {
        let c = ClientConfig::new("k", "http://h:1/", reqwest::Client::new(), "m");
        assert_eq!(c.url("/v1/messages"), "http://h:1/v1/messages");
        let c = ClientConfig::new("k", "http://h:1", reqwest::Client::new(), "m");
        assert_eq!(c.url("/v1/messages"), "http://h:1/v1/messages");
    }

    #[test]
    fn key_header_rejects_blank_and_invalid_keys() {
        let mut c = ClientConfig::new("  ", "http://h", reqwest::Client::new(), "m");
        assert!(c.key_header("").is_none());
        c.api_key = "bad\nkey".into();
        assert!(c.key_header("Bearer ").is_none());
        c.api_key = " sk-1 ".into();
        let value = c.key_header("Bearer ").unwrap();
        assert_eq!(value, "Bearer sk-1");
        assert!(value.is_sensitive());
    }

    #[test]
    fn debug_impls_redact_keys() {
        let c = ClientConfig::new("sk-secret", "http://h", reqwest::Client::new(), "m");
        let f = factory(all_keys());
        for text in [
            format!("{c:?}"),
            format!("{f:?}"),
            format!("{:?}", all_keys()),
        ] {
            assert!(!text.contains("secret"), "{text}");
            assert!(text.contains(REDACTED), "{text}");
        }
        assert!(!format!("{:?}", ApiKeys::default()).contains(REDACTED));
    }

    #[test]
    fn local_engine_has_no_cloud_transcriber() {
        let settings = Settings::default();
        assert!(factory(all_keys())
            .transcriber(&settings)
            .unwrap()
            .is_none());
    }

    #[test]
    fn cloud_engine_needs_openai_key() {
        let mut settings = Settings::default();
        settings.stt.engine = SttEngine::Cloud;
        assert!(factory(all_keys())
            .transcriber(&settings)
            .unwrap()
            .is_some());
        let blank = ApiKeys {
            openai: Some("   ".into()),
            ..ApiKeys::default()
        };
        assert_eq!(
            factory(blank).transcriber(&settings).err(),
            Some(SttError::MissingApiKey)
        );
    }

    #[test]
    fn cleaner_only_in_llm_mode_with_matching_key() {
        let mut settings = Settings::default();
        assert!(factory(all_keys()).cleaner(&settings).unwrap().is_none());
        settings.cleanup.mode = CleanupMode::Raw;
        assert!(factory(all_keys()).cleaner(&settings).unwrap().is_none());

        settings.cleanup.mode = CleanupMode::Llm;
        assert!(factory(all_keys()).cleaner(&settings).unwrap().is_some());
        let openai_only = ApiKeys {
            openai: Some("sk".into()),
            anthropic: None,
        };
        assert_eq!(
            factory(openai_only.clone()).cleaner(&settings).err(),
            Some(CleanupError::MissingApiKey)
        );
        settings.cleanup.provider = CleanupProvider::Openai;
        assert!(factory(openai_only).cleaner(&settings).unwrap().is_some());
        assert_eq!(
            factory(ApiKeys::default()).cleaner(&settings).err(),
            Some(CleanupError::MissingApiKey)
        );
    }

    #[test]
    fn transcribe_options_from_settings() {
        let mut settings = Settings::default();
        assert_eq!(
            transcribe_options(&settings),
            TranscribeOptions {
                language: Some("en".into()),
                prompt: None
            }
        );
        settings.stt.language = "auto".into();
        settings.dictionary.vocabulary = vec!["OpenWispr".into(), " ".into(), "Tauri".into()];
        let opts = transcribe_options(&settings);
        assert_eq!(opts.language, None);
        assert_eq!(
            opts.prompt.as_deref(),
            vocabulary_prompt(&settings.dictionary.vocabulary).as_deref()
        );
        assert!(opts.prompt.unwrap().contains("OpenWispr"));
        assert_eq!(cleanup_context(&settings).vocabulary.len(), 3);
    }

    #[test]
    fn language_code_handles_auto_and_blank() {
        assert_eq!(language_code("auto"), None);
        assert_eq!(language_code("AUTO"), None);
        assert_eq!(language_code(" "), None);
        assert_eq!(language_code(" de "), Some("de"));
    }
}
