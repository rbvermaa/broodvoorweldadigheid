use std::time::Duration;

use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{
    Attempt, Error, Failure, Image, MAX_ERROR_BODY_CHARS, Output, Reply, Retry, http_client,
    redact_failure, redact_reply, run,
};
use crate::config::ConfigError;
use crate::secret::{ApiKey, redact};

pub const CLAUDE_BASE_URL: &str = "https://api.anthropic.com";
pub const CLAUDE_DEFAULT_MODEL: &str = "claude-opus-5-5";
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Lets the API answer a refused request with its recommended fallback model.
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const MAX_TOKENS: u32 = 16_000;
const EFFORT: &str = "medium";

/// Claude through the native Messages API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeConfig {
    pub base_url: Url,
    pub model: String,
    pub api_key: ApiKey,
    pub timeout: Duration,
}

/// A client for `POST /v1/messages`. Thinking stays at the model's default; effort is
/// set to medium. `temperature` is not sent: the API refuses it.
#[derive(Debug, Clone)]
pub struct ClaudeClient {
    http: reqwest::Client,
    endpoint: Url,
    model: String,
    api_key: ApiKey,
}

#[derive(Deserialize)]
struct Message {
    model: Option<String>,
    stop_reason: Option<String>,
    stop_details: Option<StopDetails>,
    #[serde(default)]
    content: Vec<Block>,
}

#[derive(Deserialize)]
struct StopDetails {
    category: Option<String>,
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

impl ClaudeClient {
    /// # Errors
    /// [`Error::Config`] for a base URL that cannot take the API path, [`Error::Http`]
    /// when the HTTP client cannot be built.
    pub fn new(config: &ClaudeConfig) -> Result<Self, Error> {
        let root = config.base_url.as_str().trim_end_matches('/');
        let endpoint = Url::parse(&format!("{root}/v1/messages"))
            .map_err(|_| ConfigError::BaseUrl("Claude base URL", config.base_url.to_string()))?;
        Ok(Self {
            http: http_client(config.timeout)?,
            endpoint,
            model: config.model.clone(),
            api_key: config.api_key.clone(),
        })
    }

    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    fn request_body<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
        retry: Option<&Retry>,
    ) -> Value {
        let mut content: Vec<Value> = images
            .iter()
            .map(|image| {
                json!({
                    "type": "image",
                    "source": { "type": "base64", "media_type": image.mime, "data": image.base64() },
                })
            })
            .collect();
        content.push(json!({ "type": "text", "text": user }));
        let messages = match retry {
            None => vec![json!({ "role": "user", "content": content })],
            Some(retry) => match &retry.output {
                Some(output) => vec![
                    json!({ "role": "user", "content": content }),
                    json!({ "role": "assistant", "content": output }),
                    json!({ "role": "user", "content": retry.feedback() }),
                ],
                None => {
                    content.push(json!({ "type": "text", "text": retry.feedback() }));
                    vec![json!({ "role": "user", "content": content })]
                }
            },
        };
        json!({
            "model": self.model,
            "max_tokens": MAX_TOKENS,
            "system": system,
            "messages": messages,
            "output_config": {
                "effort": EFFORT,
                "format": { "type": "json_schema", "schema": T::schema() },
            },
            "fallbacks": "default",
        })
    }

    /// Asks Claude for one `T`, retrying once when the output is invalid.
    ///
    /// # Errors
    /// A [`Failure`] with [`Error::Refused`] or [`Error::CutOff`] for those stop reasons,
    /// [`Error::Timeout`], [`Error::Http`] or [`Error::Status`] when the API fails, or
    /// [`Error::InvalidOutput`] when both outputs are invalid.
    pub async fn complete<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
    ) -> Result<Reply<T>, Failure> {
        run(|retry| async move {
            let body = self
                .request_body::<T>(system, user, images, retry.as_ref())
                .to_string();
            self.attempt::<T>(body).await
        })
        .await
        .map(|reply| redact_reply(Some(&self.api_key), reply))
        .map_err(|failure| redact_failure(Some(&self.api_key), failure))
    }

    async fn attempt<T: Output>(&self, body: String) -> Result<Attempt<T>, Error> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(CONTENT_TYPE, "application/json")
            .header(
                HeaderName::from_static("x-api-key"),
                self.api_key.header(""),
            )
            .header(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static(ANTHROPIC_VERSION),
            )
            .header(
                HeaderName::from_static("anthropic-beta"),
                HeaderValue::from_static(FALLBACK_BETA),
            )
            .body(body)
            .send()
            .await?;
        let status = response.status();
        let text = redact(Some(&self.api_key), response.text().await?);
        if !status.is_success() {
            return Err(Error::Status {
                status: status.as_u16(),
                body: text.chars().take(MAX_ERROR_BODY_CHARS).collect(),
            });
        }
        let message = match serde_json::from_str::<Message>(&text) {
            Ok(message) => message,
            Err(error) => return Ok(Attempt::invalid(text, format!("not a message: {error}"))),
        };
        match message.stop_reason.as_deref() {
            Some("refusal") => {
                let category = message.stop_details.and_then(|details| details.category);
                return Ok(Attempt::Final {
                    raw: text,
                    error: Error::Refused { category },
                });
            }
            Some("max_tokens" | "model_context_window_exceeded") => {
                return Ok(Attempt::Final {
                    raw: text,
                    error: Error::CutOff,
                });
            }
            Some("end_turn" | "stop_sequence") => {}
            other => {
                return Ok(Attempt::invalid(
                    text.clone(),
                    format!("unexpected stop reason {other:?}"),
                ));
            }
        }
        let raw: String = message
            .content
            .into_iter()
            .filter(|block| block.kind == "text")
            .filter_map(|block| block.text)
            .collect();
        if raw.trim().is_empty() {
            return Ok(Attempt::invalid(text, "the message has no text".to_owned()));
        }
        let model = message.model.unwrap_or_else(|| self.model.clone());
        Ok(Attempt::of_answer(raw, model))
    }
}
