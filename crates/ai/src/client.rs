use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::{Config, ConfigError};

/// Invalid output is asked for again once; the second failure goes to a person.
const ATTEMPTS: usize = 2;
const MAX_TOKENS: u32 = 8192;
/// A longer rejected output is not sent back on the retry; it would crowd the context.
const MAX_ECHO_BYTES: usize = 4096;
const MAX_ERROR_BODY_CHARS: usize = 1000;

/// A reply shape the model must follow: a JSON schema for `response_format`, and checks
/// the schema cannot express.
pub trait Output: DeserializeOwned {
    const SCHEMA_NAME: &'static str;

    fn schema() -> Value;

    /// # Errors
    /// Why the parsed value is not acceptable.
    fn check(&self) -> Result<(), String>;
}

/// An image exactly as uploaded; it goes to the model as a base64 data URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image<'a> {
    pub mime: &'a str,
    pub bytes: &'a [u8],
}

impl Image<'_> {
    #[must_use]
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime, STANDARD.encode(self.bytes))
    }
}

/// An output the model gave that was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub raw: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply<T> {
    pub value: T,
    /// The model's text as received, for the audit record.
    pub raw: String,
    /// The model the server says answered, or the configured one.
    pub model: String,
    /// Outputs rejected before this one, oldest first.
    pub rejected: Vec<Rejected>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("model server unreachable: {0}")]
    Http(#[source] reqwest::Error),
    #[error("model server did not answer in time")]
    Timeout,
    #[error("model server answered {status}: {body}")]
    Status { status: u16, body: String },
    /// The output stayed invalid after the retry.
    #[error("model output is invalid: {reason}")]
    InvalidOutput { reason: String },
}

/// A failed [`Client::complete`], with the outputs rejected before it failed.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct Failure {
    #[source]
    pub error: Error,
    /// Oldest first; also set when the retry failed for another reason.
    pub rejected: Vec<Rejected>,
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Http(error)
        }
    }
}

/// A client for `POST /v1/chat/completions` on an OpenAI-compatible server.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    endpoint: Url,
    model: String,
}

enum Attempt<T> {
    Valid {
        value: T,
        raw: String,
        model: String,
    },
    Invalid {
        raw: String,
        reason: String,
        /// The model's own message, short and not cut off: safe to show it again.
        echo: bool,
    },
}

impl<T> Attempt<T> {
    fn invalid(raw: String, reason: String) -> Self {
        Self::Invalid {
            raw,
            reason,
            echo: false,
        }
    }
}

/// What the retry tells the model about the rejected output.
struct Retry<'a> {
    reason: &'a str,
    output: Option<&'a str>,
}

#[derive(Deserialize)]
struct Completion {
    model: Option<String>,
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
}

impl Client {
    /// # Errors
    /// [`Error::Config`] for a base URL that cannot take the API path, [`Error::Http`]
    /// when the HTTP client cannot be built.
    pub fn new(config: &Config) -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .timeout(config.timeout)
            .build()
            .map_err(Error::Http)?;
        Ok(Self {
            http,
            endpoint: config.chat_completions_url()?,
            model: config.model.clone(),
        })
    }

    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    /// The JSON body for one attempt. A retry tells the model why its output was rejected,
    /// so at temperature 0 it does not repeat it.
    fn request_body<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
        retry: Option<&Retry<'_>>,
    ) -> Value {
        let mut content = vec![json!({ "type": "text", "text": user })];
        content.extend(
            images.iter().map(
                |image| json!({ "type": "image_url", "image_url": { "url": image.data_url() } }),
            ),
        );
        let mut messages = vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": content }),
        ];
        if let Some(retry) = retry {
            if let Some(output) = retry.output {
                messages.push(json!({ "role": "assistant", "content": output }));
            }
            messages.push(json!({
                "role": "user",
                "content": format!(
                    "Your answer was rejected: {}. Answer again with JSON that follows the schema.",
                    retry.reason
                ),
            }));
        }
        json!({
            "model": self.model,
            "temperature": 0,
            "max_tokens": MAX_TOKENS,
            "messages": messages,
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": T::SCHEMA_NAME, "strict": true, "schema": T::schema() },
            },
        })
    }

    /// Asks the model for one `T`, retrying once when the output is invalid.
    ///
    /// # Errors
    /// A [`Failure`] with [`Error::Timeout`], [`Error::Http`] or [`Error::Status`] when the
    /// server fails, or [`Error::InvalidOutput`] when both outputs are invalid.
    pub async fn complete<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
    ) -> Result<Reply<T>, Failure> {
        let mut rejected: Vec<Rejected> = Vec::new();
        let mut echo = false;
        while rejected.len() < ATTEMPTS {
            let retry = rejected.last().map(|last| Retry {
                reason: &last.reason,
                output: echo.then_some(last.raw.as_str()),
            });
            let body = self
                .request_body::<T>(system, user, images, retry.as_ref())
                .to_string();
            let attempt = match self.attempt::<T>(body).await {
                Ok(attempt) => attempt,
                Err(error) => return Err(Failure { error, rejected }),
            };
            match attempt {
                Attempt::Valid { value, raw, model } => {
                    return Ok(Reply {
                        value,
                        raw,
                        model,
                        rejected,
                    });
                }
                Attempt::Invalid {
                    raw,
                    reason,
                    echo: show,
                } => {
                    echo = show;
                    rejected.push(Rejected { raw, reason });
                }
            }
        }
        let reason = rejected
            .last()
            .map(|r| r.reason.clone())
            .unwrap_or_default();
        Err(Failure {
            error: Error::InvalidOutput { reason },
            rejected,
        })
    }

    async fn attempt<T: Output>(&self, body: String) -> Result<Attempt<T>, Error> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            return Err(Error::Status {
                status: status.as_u16(),
                body: text.chars().take(MAX_ERROR_BODY_CHARS).collect(),
            });
        }
        let completion = match serde_json::from_str::<Completion>(&text) {
            Ok(completion) => completion,
            Err(error) => {
                return Ok(Attempt::invalid(
                    text,
                    format!("not a chat completion: {error}"),
                ));
            }
        };
        let model = completion.model.unwrap_or_else(|| self.model.clone());
        let Some((raw, finish_reason)) = completion
            .choices
            .into_iter()
            .next()
            .and_then(|choice| Some((choice.message.content?, choice.finish_reason)))
        else {
            return Ok(Attempt::invalid(
                text,
                "the completion has no message".to_owned(),
            ));
        };
        let cut_off = finish_reason.as_deref() == Some("length");
        let reject = |raw: String, reason: String| Attempt::Invalid {
            echo: !cut_off && raw.len() <= MAX_ECHO_BYTES,
            raw,
            reason,
        };
        if cut_off {
            return Ok(reject(raw, "the answer was cut off".to_owned()));
        }
        let value = match serde_json::from_str::<T>(&raw) {
            Ok(value) => value,
            Err(error) => return Ok(reject(raw, error.to_string())),
        };
        Ok(match value.check() {
            Ok(()) => Attempt::Valid { value, raw, model },
            Err(reason) => reject(raw, reason),
        })
    }
}
