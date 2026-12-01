use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::Url;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::{Config, ConfigError};

/// Invalid output is asked for again once; the second failure goes to a person.
const ATTEMPTS: u8 = 2;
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

#[derive(Debug, Clone, PartialEq)]
pub struct Reply<T> {
    pub value: T,
    /// The model's text as received, for the audit record.
    pub raw: String,
    /// The model the server says answered, or the configured one.
    pub model: String,
    /// 1, or 2 when the first output was invalid.
    pub attempts: u8,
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
    /// The output stayed invalid after the retry. `raw` is the last output.
    #[error("model output is invalid: {reason}")]
    InvalidOutput { raw: String, reason: String },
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
    },
}

impl<T> Attempt<T> {
    fn invalid(raw: String, reason: String) -> Self {
        Self::Invalid { raw, reason }
    }
}

#[derive(Deserialize)]
struct Completion {
    model: Option<String>,
    choices: Vec<Choice>,
}

#[derive(Deserialize)]
struct Choice {
    message: Message,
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

    /// The JSON body sent for one attempt.
    #[must_use]
    pub fn request_body<T: Output>(&self, system: &str, user: &str, images: &[Image<'_>]) -> Value {
        let mut content = vec![json!({ "type": "text", "text": user })];
        content.extend(
            images.iter().map(
                |image| json!({ "type": "image_url", "image_url": { "url": image.data_url() } }),
            ),
        );
        json!({
            "model": self.model,
            "temperature": 0,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": content },
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": T::SCHEMA_NAME, "strict": true, "schema": T::schema() },
            },
        })
    }

    /// Asks the model for one `T`, retrying once when the output is invalid.
    ///
    /// # Errors
    /// [`Error::Timeout`], [`Error::Http`] or [`Error::Status`] when the server fails;
    /// [`Error::InvalidOutput`] when both outputs are invalid.
    pub async fn complete<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
    ) -> Result<Reply<T>, Error> {
        let body = self.request_body::<T>(system, user, images).to_string();
        let mut attempt = 1;
        loop {
            match self.attempt::<T>(&body).await? {
                Attempt::Valid { value, raw, model } => {
                    return Ok(Reply {
                        value,
                        raw,
                        model,
                        attempts: attempt,
                    });
                }
                Attempt::Invalid { raw, reason } if attempt >= ATTEMPTS => {
                    return Err(Error::InvalidOutput { raw, reason });
                }
                Attempt::Invalid { .. } => attempt += 1,
            }
        }
    }

    async fn attempt<T: Output>(&self, body: &str) -> Result<Attempt<T>, Error> {
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_owned())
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
        let Some(raw) = completion
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message.content)
        else {
            return Ok(Attempt::invalid(
                text,
                "the completion has no message".to_owned(),
            ));
        };
        let value = match serde_json::from_str::<T>(&raw) {
            Ok(value) => value,
            Err(error) => return Ok(Attempt::invalid(raw, error.to_string())),
        };
        Ok(match value.check() {
            Ok(()) => Attempt::Valid { value, raw, model },
            Err(reason) => Attempt::invalid(raw, reason),
        })
    }
}
