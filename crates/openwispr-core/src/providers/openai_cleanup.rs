//! OpenAI LLM cleanup: `POST {base}/v1/chat/completions`.
//!
//! Request: `Authorization: Bearer`, body `{model, messages: [system, user]}`
//! with the shared [`SYSTEM_PROMPT`] and the cleanup guard's
//! [`user_message`]. Response: `choices[0].message.content`. A
//! `finish_reason` other than `"stop"` or a null/empty content is an error.

use std::fmt;

use reqwest::header::AUTHORIZATION;
use serde::{Deserialize, Serialize};

use super::ClientConfig;
use crate::cleanup_guard::{user_message, SYSTEM_PROMPT};
use crate::error::CleanupError;
use crate::traits::{Cleaner, CleanupContext};

pub const CHAT_COMPLETIONS_PATH: &str = "/v1/chat/completions";

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: [ChatMessage<'a>; 2],
}

#[derive(Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Option<ResponseMessage>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ResponseMessage {
    content: Option<String>,
}

/// OpenAI Chat Completions cleanup client.
#[derive(Clone)]
pub struct OpenAiCleaner {
    config: ClientConfig,
}

impl OpenAiCleaner {
    pub fn new(config: ClientConfig) -> Self {
        Self { config }
    }
}

impl fmt::Debug for OpenAiCleaner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCleaner")
            .field("config", &self.config)
            .finish()
    }
}

#[async_trait::async_trait]
impl Cleaner for OpenAiCleaner {
    async fn clean(&self, text: &str, ctx: &CleanupContext) -> Result<String, CleanupError> {
        let auth = self
            .config
            .key_header("Bearer ")
            .ok_or(CleanupError::MissingApiKey)?;
        let user = user_message(text, &ctx.vocabulary);
        let request = ChatRequest {
            model: &self.config.model,
            messages: [
                ChatMessage {
                    role: "system",
                    content: SYSTEM_PROMPT,
                },
                ChatMessage {
                    role: "user",
                    content: &user,
                },
            ],
        };
        let response = self
            .config
            .client
            .post(self.config.url(CHAT_COMPLETIONS_PATH))
            .header(AUTHORIZATION, auth)
            .json(&request)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            tracing::warn!(status = status.as_u16(), "OpenAI cleanup failed");
            return Err(CleanupError::from_status(status.as_u16()));
        }
        let body: ChatResponse = response.json().await?;
        let choice = body
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| CleanupError::InvalidResponse("no choices".into()))?;
        match choice.finish_reason.as_deref() {
            Some("stop") => {}
            Some("length") => return Err(CleanupError::Truncated),
            Some("content_filter") => return Err(CleanupError::Rejected),
            other => {
                return Err(CleanupError::InvalidResponse(format!(
                    "finish_reason {}",
                    other.unwrap_or("null")
                )))
            }
        }
        let content = choice.message.and_then(|m| m.content).unwrap_or_default();
        let content = content.trim();
        if content.is_empty() {
            return Err(CleanupError::EmptyResponse);
        }
        Ok(content.to_owned())
    }
}
