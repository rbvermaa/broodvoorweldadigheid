use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::{Config, ConfigError};
use crate::secret::{ApiKey, redact};

/// Invalid output is asked for again once; the second failure goes to a person.
const ATTEMPTS: usize = 2;
const MAX_TOKENS: u32 = 8192;
/// A longer rejected output is not sent back on the retry; it would crowd the context.
pub(crate) const MAX_ECHO_BYTES: usize = 4096;
pub(crate) const MAX_ERROR_BODY_CHARS: usize = 1000;

/// A reply shape the model must follow: a JSON schema for `response_format`, and checks
/// the schema cannot express.
pub trait Output: DeserializeOwned {
    const SCHEMA_NAME: &'static str;

    fn schema() -> Value;

    /// # Errors
    /// Why the parsed value is not acceptable.
    fn check(&self) -> Result<(), String>;
}

/// How freely the model picks its words, in tenths: 0 gives the same answer each time.
/// Claude takes no temperature; its client leaves it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Temperature(u8);

impl Temperature {
    pub const ZERO: Self = Self(0);

    /// At most 2.0, the most an OpenAI-compatible server takes.
    #[must_use]
    pub const fn tenths(tenths: u8) -> Self {
        Self(if tenths > 20 { 20 } else { tenths })
    }

    fn json(self) -> Value {
        if self.0 == 0 {
            json!(0)
        } else {
            json!(f64::from(self.0) / 10.0)
        }
    }
}

/// An image exactly as uploaded; it goes to the model as base64.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image<'a> {
    pub mime: &'a str,
    pub bytes: &'a [u8],
}

impl Image<'_> {
    #[must_use]
    pub fn base64(&self) -> String {
        STANDARD.encode(self.bytes)
    }

    #[must_use]
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime, self.base64())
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
    /// The body has any API key in it replaced.
    #[error("model server answered {status}: {body}")]
    Status { status: u16, body: String },
    /// The output stayed invalid after the retry.
    #[error("model output is invalid: {reason}")]
    InvalidOutput { reason: String },
    /// The model declined to read the photos (Claude `stop_reason: refusal`).
    #[error("the model refused to answer{}", category.as_deref().map(|c| format!(" ({c})")).unwrap_or_default())]
    Refused { category: Option<String> },
    /// The answer hit the output limit before it was complete.
    #[error("the model's answer was cut off at the output limit")]
    CutOff,
}

/// A failed call, with the outputs rejected before it failed.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct Failure {
    #[source]
    pub error: Error,
    /// Oldest first; also set when the retry failed for another reason. A refused or
    /// cut-off answer is the last one, with the error as its reason.
    pub rejected: Vec<Rejected>,
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Http(error.without_url())
        }
    }
}

pub(crate) enum Attempt<T> {
    /// An answer that ends the call without a retry, such as a refusal; kept for audit.
    Final { raw: String, error: Error },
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
    pub(crate) fn invalid(raw: String, reason: String) -> Self {
        Self::Invalid {
            raw,
            reason,
            echo: false,
        }
    }

    /// The model's own complete `raw` answer, parsed and checked.
    pub(crate) fn of_answer(raw: String, model: String) -> Self
    where
        T: Output,
    {
        let reject = |raw: String, reason: String| Self::Invalid {
            echo: raw.len() <= MAX_ECHO_BYTES,
            raw,
            reason,
        };
        let value = match serde_json::from_str::<T>(&raw) {
            Ok(value) => value,
            Err(error) => return reject(raw, error.to_string()),
        };
        match value.check() {
            Ok(()) => Self::Valid { value, raw, model },
            Err(reason) => reject(raw, reason),
        }
    }
}

/// What the retry tells the model about the rejected output.
pub(crate) struct Retry {
    pub reason: String,
    /// The rejected output, when it is safe to show again.
    pub output: Option<String>,
}

impl Retry {
    pub(crate) fn feedback(&self) -> String {
        format!(
            "Your answer was rejected: {}. Answer again with JSON that follows the schema.",
            self.reason
        )
    }
}

/// Runs `attempt` and, when the output is invalid, once more with a [`Retry`].
pub(crate) async fn run<T, F, Fut>(mut attempt: F) -> Result<Reply<T>, Failure>
where
    F: FnMut(Option<Retry>) -> Fut,
    Fut: Future<Output = Result<Attempt<T>, Error>>,
{
    let mut rejected: Vec<Rejected> = Vec::new();
    let mut echo = false;
    while rejected.len() < ATTEMPTS {
        let retry = rejected.last().map(|last| Retry {
            reason: last.reason.clone(),
            output: echo.then(|| last.raw.clone()),
        });
        match attempt(retry).await {
            Err(error) => return Err(Failure { error, rejected }),
            Ok(Attempt::Final { raw, error }) => {
                rejected.push(Rejected {
                    raw,
                    reason: error.to_string(),
                });
                return Err(Failure { error, rejected });
            }
            Ok(Attempt::Valid { value, raw, model }) => {
                return Ok(Reply {
                    value,
                    raw,
                    model,
                    rejected,
                });
            }
            Ok(Attempt::Invalid {
                raw,
                reason,
                echo: show,
            }) => {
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

/// Removes the key from every decoded string that leaves a client. Server bodies are
/// redacted as they arrive too, but a key written with JSON escapes only shows once decoded.
pub(crate) fn redact_reply<T>(key: Option<&ApiKey>, mut reply: Reply<T>) -> Reply<T> {
    reply.raw = redact(key, reply.raw);
    reply.model = redact(key, reply.model);
    reply.rejected = redact_rejected(key, reply.rejected);
    reply
}

pub(crate) fn redact_failure(key: Option<&ApiKey>, failure: Failure) -> Failure {
    let error = match failure.error {
        Error::Status { status, body } => Error::Status {
            status,
            body: redact(key, body),
        },
        Error::InvalidOutput { reason } => Error::InvalidOutput {
            reason: redact(key, reason),
        },
        Error::Refused { category } => Error::Refused {
            category: category.map(|category| redact(key, category)),
        },
        other => other,
    };
    Failure {
        error,
        rejected: redact_rejected(key, failure.rejected),
    }
}

fn redact_rejected(key: Option<&ApiKey>, rejected: Vec<Rejected>) -> Vec<Rejected> {
    rejected
        .into_iter()
        .map(|Rejected { raw, reason }| Rejected {
            raw: redact(key, raw),
            reason: redact(key, reason),
        })
        .collect()
}

/// The schema written into the prompt, for a server or chat app that cannot enforce it.
pub(crate) fn schema_in_prompt(schema: &Value) -> String {
    let schema = serde_json::to_string_pretty(schema).unwrap_or_else(|_| schema.to_string());
    format!("Answer with only one JSON object that follows this JSON schema:\n{schema}")
}

/// How an OpenAI-compatible server is asked for JSON. Servers that refuse `json_schema`
/// get the next one; the schema then goes into the prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Format {
    JsonSchema,
    JsonObject,
    PromptOnly,
}

impl Format {
    const fn next(self) -> Option<Self> {
        match self {
            Self::JsonSchema => Some(Self::JsonObject),
            Self::JsonObject => Some(Self::PromptOnly),
            Self::PromptOnly => None,
        }
    }
}

/// The format each endpoint accepted, for as long as the process runs.
static FORMATS: LazyLock<Mutex<HashMap<String, Format>>> = LazyLock::new(Mutex::default);

/// A client for `POST /v1/chat/completions` on an OpenAI-compatible server.
#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    endpoint: Url,
    model: String,
    api_key: Option<ApiKey>,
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

pub(crate) fn http_client(timeout: Duration) -> Result<reqwest::Client, Error> {
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(Error::Http)
}

impl Client {
    /// # Errors
    /// [`Error::Config`] for a base URL that cannot take the API path, [`Error::Http`]
    /// when the HTTP client cannot be built.
    pub fn new(config: &Config) -> Result<Self, Error> {
        Self::at(
            config.chat_completions_url()?,
            &config.model,
            config.timeout,
            config.api_key.clone(),
        )
    }

    /// A client for the full chat-completions URL `endpoint`.
    pub(crate) fn at(
        endpoint: Url,
        model: &str,
        timeout: Duration,
        api_key: Option<ApiKey>,
    ) -> Result<Self, Error> {
        Ok(Self {
            http: http_client(timeout)?,
            endpoint,
            model: model.to_owned(),
            api_key,
        })
    }

    #[must_use]
    pub fn model(&self) -> &str {
        &self.model
    }

    fn format(&self) -> Format {
        FORMATS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(self.endpoint.as_str())
            .copied()
            .unwrap_or(Format::JsonSchema)
    }

    /// Only ever moves down the list, so two imports at once cannot undo each other.
    fn remember(&self, format: Format) {
        FORMATS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(self.endpoint.to_string())
            .and_modify(|stored| *stored = (*stored).max(format))
            .or_insert(format);
    }

    /// The JSON body for one attempt. A retry tells the model why its output was rejected,
    /// so at temperature 0 it does not repeat it.
    fn request_body<T: Output>(
        &self,
        format: Format,
        system: &str,
        user: &str,
        images: &[Image<'_>],
        temperature: Temperature,
        retry: Option<&Retry>,
    ) -> Value {
        let mut content = vec![json!({ "type": "text", "text": user })];
        content.extend(
            images.iter().map(
                |image| json!({ "type": "image_url", "image_url": { "url": image.data_url() } }),
            ),
        );
        let system = match format {
            Format::JsonSchema => system.to_owned(),
            Format::JsonObject | Format::PromptOnly => {
                format!("{system}\n\n{}", schema_in_prompt(&T::schema()))
            }
        };
        let mut messages = vec![
            json!({ "role": "system", "content": system }),
            json!({ "role": "user", "content": content }),
        ];
        if let Some(retry) = retry {
            if let Some(output) = &retry.output {
                messages.push(json!({ "role": "assistant", "content": output }));
            }
            messages.push(json!({ "role": "user", "content": retry.feedback() }));
        }
        let mut body = json!({
            "model": self.model,
            "temperature": temperature.json(),
            "max_tokens": MAX_TOKENS,
            "messages": messages,
        });
        match format {
            Format::JsonSchema => {
                body["response_format"] = json!({
                    "type": "json_schema",
                    "json_schema": { "name": T::SCHEMA_NAME, "strict": true, "schema": T::schema() },
                });
            }
            Format::JsonObject => body["response_format"] = json!({ "type": "json_object" }),
            Format::PromptOnly => {}
        }
        body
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
        self.complete_at(system, user, images, Temperature::ZERO)
            .await
    }

    /// [`Client::complete`] at `temperature`.
    ///
    /// # Errors
    /// See [`Client::complete`].
    pub async fn complete_at<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
        temperature: Temperature,
    ) -> Result<Reply<T>, Failure> {
        run(|retry| async move {
            self.attempt::<T>(system, user, images, temperature, retry.as_ref())
                .await
        })
        .await
        .map(|reply| redact_reply(self.api_key.as_ref(), reply))
        .map_err(|failure| redact_failure(self.api_key.as_ref(), failure))
    }

    async fn attempt<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
        temperature: Temperature,
        retry: Option<&Retry>,
    ) -> Result<Attempt<T>, Error> {
        let stored = self.format();
        let mut format = stored;
        loop {
            let body = self
                .request_body::<T>(format, system, user, images, temperature, retry)
                .to_string();
            let mut request = self
                .http
                .post(self.endpoint.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(body);
            if let Some(key) = &self.api_key {
                request = request.header(AUTHORIZATION, key.header("Bearer "));
            }
            let response = request.send().await?;
            let status = response.status();
            let text = redact(self.api_key.as_ref(), response.text().await?);
            if status.as_u16() == 400
                && text.to_ascii_lowercase().contains("response_format")
                && let Some(next) = format.next()
            {
                format = next;
                continue;
            }
            if !status.is_success() {
                return Err(Error::Status {
                    status: status.as_u16(),
                    body: text.chars().take(MAX_ERROR_BODY_CHARS).collect(),
                });
            }
            if format != stored {
                self.remember(format);
            }
            return Ok(self.read(text));
        }
    }

    fn read<T: Output>(&self, text: String) -> Attempt<T> {
        let completion = match serde_json::from_str::<Completion>(&text) {
            Ok(completion) => completion,
            Err(error) => return Attempt::invalid(text, format!("not a chat completion: {error}")),
        };
        let model = completion.model.unwrap_or_else(|| self.model.clone());
        let Some((raw, finish_reason)) = completion
            .choices
            .into_iter()
            .next()
            .and_then(|choice| Some((choice.message.content?, choice.finish_reason)))
        else {
            return Attempt::invalid(text, "the completion has no message".to_owned());
        };
        if finish_reason.as_deref() == Some("length") {
            return Attempt::invalid(raw, "the answer was cut off".to_owned());
        }
        Attempt::of_answer(raw, model)
    }
}
