use std::time::Duration;

use domain::AiProvider;
use reqwest::Url;

use crate::claude::{CLAUDE_BASE_URL, CLAUDE_DEFAULT_MODEL, ClaudeClient, ClaudeConfig};
use crate::client::{Client, Error, Failure, Image, Output, Reply, Temperature};
use crate::config::{AI, AI2, Config, ConfigError, api_key, timeout};
use crate::secret::ApiKey;

pub const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";
pub const GEMINI_DEFAULT_MODEL: &str = "gemini-4-hydrogen";

const ANTHROPIC_API_KEY: &str = "ANTHROPIC_API_KEY";
const CLAUDE_MODEL: &str = "CLAUDE_MODEL";
const CLAUDE_TIMEOUT_SECS: &str = "CLAUDE_TIMEOUT_SECS";
const GEMINI_API_KEY: &str = "GEMINI_API_KEY";
const GEMINI_MODEL: &str = "GEMINI_MODEL";
const GEMINI_TIMEOUT_SECS: &str = "GEMINI_TIMEOUT_SECS";

/// Gemini through Google's OpenAI-compatible endpoint, with the same client as the local
/// model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeminiConfig {
    /// Ends in `/openai/`; the client adds `chat/completions`.
    pub base_url: Url,
    pub model: String,
    pub api_key: ApiKey,
    pub timeout: Duration,
}

/// Every provider that is set up. A provider counts only when its key (Claude, Gemini)
/// or its URL and model (the OpenAI-compatible endpoints) are set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Providers {
    pub local: Option<Config>,
    pub local2: Option<Config>,
    pub claude: Option<ClaudeConfig>,
    pub gemini: Option<GeminiConfig>,
}

/// A configured provider, for a "Read with" choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub provider: AiProvider,
    /// `AI_LABEL` or `AI2_LABEL`; `None` means the page names it.
    pub label: Option<String>,
    pub model: String,
}

impl Providers {
    /// # Errors
    /// When an OpenAI-compatible endpoint is half set up, or a value does not parse.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// [`Providers::from_env`] with the variables from `var`; an empty value counts as
    /// unset.
    ///
    /// # Errors
    /// See [`Providers::from_env`].
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let get = |name: &str| var(name).filter(|value| !value.trim().is_empty());
        let model = |name: &str, default: &str| {
            get(name).map_or_else(|| default.to_owned(), |model| model.trim().to_owned())
        };
        let claude = match api_key(ANTHROPIC_API_KEY, get(ANTHROPIC_API_KEY))? {
            None => None,
            Some(api_key) => Some(ClaudeConfig {
                base_url: Url::parse(CLAUDE_BASE_URL).expect("a valid constant URL"),
                model: model(CLAUDE_MODEL, CLAUDE_DEFAULT_MODEL),
                api_key,
                timeout: timeout(CLAUDE_TIMEOUT_SECS, get(CLAUDE_TIMEOUT_SECS))?,
            }),
        };
        let gemini = match api_key(GEMINI_API_KEY, get(GEMINI_API_KEY))? {
            None => None,
            Some(api_key) => Some(GeminiConfig {
                base_url: Url::parse(GEMINI_BASE_URL).expect("a valid constant URL"),
                model: model(GEMINI_MODEL, GEMINI_DEFAULT_MODEL),
                api_key,
                timeout: timeout(GEMINI_TIMEOUT_SECS, get(GEMINI_TIMEOUT_SECS))?,
            }),
        };
        Ok(Self {
            local: Config::from_named_vars(&AI, &var)?,
            local2: Config::from_named_vars(&AI2, &var)?,
            claude,
            gemini,
        })
    }

    /// The providers that are set up, in [`AiProvider::ALL`] order.
    #[must_use]
    pub fn configured(&self) -> Vec<Choice> {
        let local = |provider, config: &Option<Config>| {
            config.as_ref().map(|config| Choice {
                provider,
                label: config.label.clone(),
                model: config.model.clone(),
            })
        };
        [
            local(AiProvider::Local, &self.local),
            local(AiProvider::Local2, &self.local2),
            self.claude.as_ref().map(|config| Choice {
                provider: AiProvider::Claude,
                label: None,
                model: config.model.clone(),
            }),
            self.gemini.as_ref().map(|config| Choice {
                provider: AiProvider::Gemini,
                label: None,
                model: config.model.clone(),
            }),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// `preferred` when it is set up, else the first that is; `None` when none is.
    #[must_use]
    pub fn pick(&self, preferred: AiProvider) -> Option<AiProvider> {
        let configured = self.configured();
        configured
            .iter()
            .find(|choice| choice.provider == preferred)
            .or_else(|| configured.first())
            .map(|choice| choice.provider)
    }

    /// A client for `provider`; `Ok(None)` when it is not set up.
    ///
    /// # Errors
    /// See [`Client::new`].
    pub fn provider(&self, provider: AiProvider) -> Result<Option<Provider>, Error> {
        Ok(match provider {
            AiProvider::Local => self
                .local
                .as_ref()
                .map(Client::new)
                .transpose()?
                .map(Provider::Local),
            AiProvider::Local2 => self
                .local2
                .as_ref()
                .map(Client::new)
                .transpose()?
                .map(Provider::Local2),
            AiProvider::Claude => self
                .claude
                .as_ref()
                .map(ClaudeClient::new)
                .transpose()?
                .map(Provider::Claude),
            AiProvider::Gemini => self
                .gemini
                .as_ref()
                .map(gemini_client)
                .transpose()?
                .map(Provider::Gemini),
        })
    }
}

fn gemini_client(config: &GeminiConfig) -> Result<Client, Error> {
    let root = config.base_url.as_str().trim_end_matches('/');
    let endpoint = Url::parse(&format!("{root}/chat/completions"))
        .map_err(|_| ConfigError::BaseUrl("Gemini base URL", config.base_url.to_string()))?;
    Client::at(
        endpoint,
        &config.model,
        config.timeout,
        Some(config.api_key.clone()),
    )
}

/// The model that reads a recipe import or drafts a post. Every provider gets the same prompt, schema,
/// retry-once rule and [`Output::check`].
#[derive(Debug, Clone)]
pub enum Provider {
    Local(Client),
    Local2(Client),
    Claude(ClaudeClient),
    Gemini(Client),
}

impl Provider {
    #[must_use]
    pub fn kind(&self) -> AiProvider {
        match self {
            Self::Local(_) => AiProvider::Local,
            Self::Local2(_) => AiProvider::Local2,
            Self::Claude(_) => AiProvider::Claude,
            Self::Gemini(_) => AiProvider::Gemini,
        }
    }

    /// The configured model.
    #[must_use]
    pub fn model(&self) -> &str {
        match self {
            Self::Local(client) | Self::Local2(client) | Self::Gemini(client) => client.model(),
            Self::Claude(client) => client.model(),
        }
    }

    /// The model asked for, as `ai_task.model` keeps it: `claude:claude-opus-5-5`.
    #[must_use]
    pub fn task_model(&self) -> String {
        tagged(self.kind(), self.model())
    }

    /// Asks the model for one `T`, retrying once when the output is invalid.
    /// [`Reply::model`] is tagged like [`Provider::task_model`].
    ///
    /// # Errors
    /// See [`Client::complete`] and [`ClaudeClient::complete`].
    pub async fn complete<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
    ) -> Result<Reply<T>, Failure> {
        self.complete_at(system, user, images, Temperature::ZERO)
            .await
    }

    /// [`Provider::complete`] at `temperature`. Claude takes none and gets none.
    ///
    /// # Errors
    /// See [`Provider::complete`].
    pub async fn complete_at<T: Output>(
        &self,
        system: &str,
        user: &str,
        images: &[Image<'_>],
        temperature: Temperature,
    ) -> Result<Reply<T>, Failure> {
        let mut reply = match self {
            Self::Local(client) | Self::Local2(client) | Self::Gemini(client) => {
                client
                    .complete_at::<T>(system, user, images, temperature)
                    .await
            }
            Self::Claude(client) => client.complete::<T>(system, user, images).await,
        }?;
        reply.model = tagged(self.kind(), &reply.model);
        Ok(reply)
    }
}

fn tagged(provider: AiProvider, model: &str) -> String {
    format!("{}:{model}", provider.slug())
}

impl From<Client> for Provider {
    fn from(client: Client) -> Self {
        Self::Local(client)
    }
}
