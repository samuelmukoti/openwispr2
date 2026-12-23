//! Anthropic LLM cleanup: `POST {base}/v1/messages`.
//!
//! Request: headers `x-api-key`, `anthropic-version`, `content-type:
//! application/json`; body `{model, max_tokens, system, messages: [user]}`
//! with the shared [`SYSTEM_PROMPT`] and the [`user_message`] built by the
//! cleanup guard. Response: the `text` of every `content[]` block with
//! `type == "text"`, concatenated. `stop_reason == "max_tokens"` is
//! [`CleanupError::Truncated`].

use std::fmt;

use reqwest::header::{HeaderValue, CONTENT_TYPE};
use serde::{Deserialize, Serialize};

use super::ClientConfig;
use crate::cleanup_guard::{max_tokens, user_message, SYSTEM_PROMPT};
use crate::error::CleanupError;
use crate::traits::{Cleaner, CleanupContext};

pub const MESSAGES_PATH: &str = "/v1/messages";
/// Default `anthropic-version` header, confirmed against the Claude platform
/// docs. Override it with [`AnthropicCleaner::with_api_version`].
pub const DEFAULT_ANTHROPIC_VERSION: &str = "2026-10-21";

#[derive(Serialize)]
struct MessagesRequest<'a> {
    model: &'a str,
    max_tokens: u32,
    system: &'a str,
    messages: [Message<'a>; 1],
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'a str,
    content: String,
}

#[derive(Deserialize)]
struct MessagesResponse {
    #[serde(default)]
    content: Vec<ContentBlock>,
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
}

/// Anthropic Messages API cleanup client.
#[derive(Clone)]
pub struct AnthropicCleaner {
    config: ClientConfig,
    api_version: String,
}

impl AnthropicCleaner {
    pub fn new(config: ClientConfig) -> Self {
        Self {
            config,
            api_version: DEFAULT_ANTHROPIC_VERSION.into(),
        }
    }

    /// Sends `version` as the `anthropic-version` header instead of the default.
    pub fn with_api_version(mut self, version: impl Into<String>) -> Self {
        self.api_version = version.into();
        self
    }

    pub fn api_version(&self) -> &str {
        &self.api_version
    }
}

impl fmt::Debug for AnthropicCleaner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnthropicCleaner")
            .field("config", &self.config)
            .field("api_version", &self.api_version)
            .finish()
    }
}

#[async_trait::async_trait]
impl Cleaner for AnthropicCleaner {
    async fn clean(&self, text: &str, ctx: &CleanupContext) -> Result<String, CleanupError> {
        let key = self
            .config
            .key_header("")
            .ok_or(CleanupError::MissingApiKey)?;
        let request = MessagesRequest {
            model: &self.config.model,
            max_tokens: max_tokens(text),
            system: SYSTEM_PROMPT,
            messages: [Message {
                role: "user",
                content: user_message(text, &ctx.vocabulary),
            }],
        };
        let response = self
            .config
            .client
            .post(self.config.url(MESSAGES_PATH))
            .header("x-api-key", key)
            .header("anthropic-version", self.api_version.as_str())
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .json(&request)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            tracing::warn!(status = status.as_u16(), "Anthropic cleanup failed");
            return Err(CleanupError::from_status(status.as_u16()));
        }
        let body: MessagesResponse = response.json().await?;
        match body.stop_reason.as_deref() {
            Some("max_tokens") => return Err(CleanupError::Truncated),
            Some("refusal") => return Err(CleanupError::Rejected),
            _ => {}
        }
        let cleaned: String = body
            .content
            .into_iter()
            .filter(|block| block.kind == "text")
            .filter_map(|block| block.text)
            .collect();
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            return Err(CleanupError::EmptyResponse);
        }
        Ok(cleaned.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_defaults_and_overrides() {
        let config = ClientConfig::new("sk-ant-secret", "http://h", reqwest::Client::new(), "m");
        let cleaner = AnthropicCleaner::new(config);
        assert_eq!(cleaner.api_version(), "2026-10-21");
        let cleaner = cleaner.with_api_version("2027-01-01");
        assert_eq!(cleaner.api_version(), "2027-01-01");
        assert!(!format!("{cleaner:?}").contains("sk-ant-secret"));
    }
}
