use std::net::IpAddr;
use std::time::Duration;

use reqwest::Url;

use crate::secret::ApiKey;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);

/// The variables of one OpenAI-compatible endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vars {
    pub base_url: &'static str,
    pub model: &'static str,
    pub api_key: &'static str,
    pub label: &'static str,
    pub timeout: &'static str,
}

/// The first endpoint: the model on the owner's Mac, or a hosted one such as Hetzner.
pub const AI: Vars = Vars {
    base_url: "AI_BASE_URL",
    model: "AI_MODEL",
    api_key: "AI_API_KEY",
    label: "AI_LABEL",
    timeout: "AI_TIMEOUT_SECS",
};

/// A second endpoint, so the Mac and a hosted one can both be set up.
pub const AI2: Vars = Vars {
    base_url: "AI2_BASE_URL",
    model: "AI2_MODEL",
    api_key: "AI2_API_KEY",
    label: "AI2_LABEL",
    timeout: "AI2_TIMEOUT_SECS",
};

/// Where an OpenAI-compatible model server is. `base_url` is the server root; a trailing
/// `/v1` is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub base_url: Url,
    pub model: String,
    pub timeout: Duration,
    /// Sent as `Authorization: Bearer`; a server on the LAN needs none.
    pub api_key: Option<ApiKey>,
    /// The name staff see, such as "Hetzner".
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is set but {1} is not")]
    Incomplete(&'static str, &'static str),
    #[error("{0} is not an http(s) URL: {1}")]
    BaseUrl(&'static str, String),
    #[error("{0} is plain http while an API key is set for it; use https, or a localhost address")]
    PlainHttpWithKey(&'static str),
    #[error("{0} is not a positive number of seconds: {1}")]
    Timeout(&'static str, String),
    /// The key has characters an HTTP header cannot carry; the value is never shown.
    #[error("{0} is not a usable API key")]
    ApiKey(&'static str),
}

impl Config {
    /// The endpoint from `AI_*`. `Ok(None)` when neither `AI_BASE_URL` nor `AI_MODEL` is
    /// set: it is not set up.
    ///
    /// # Errors
    /// When only one of the two is set, or a value does not parse.
    pub fn from_env() -> Result<Option<Self>, ConfigError> {
        Self::from_vars(|name| std::env::var(name).ok())
    }

    /// [`Config::from_env`] with the variables from `var`; an empty value counts as unset.
    ///
    /// # Errors
    /// See [`Config::from_env`].
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, ConfigError> {
        Self::from_named_vars(&AI, var)
    }

    /// The endpoint named by `names`, such as [`AI2`].
    ///
    /// # Errors
    /// See [`Config::from_env`].
    pub fn from_named_vars(
        names: &Vars,
        var: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, ConfigError> {
        let get = |name| var(name).filter(|value| !value.trim().is_empty());
        let (base_url, model) = match (get(names.base_url), get(names.model)) {
            (None, None) => return Ok(None),
            (Some(_), None) => return Err(ConfigError::Incomplete(names.base_url, names.model)),
            (None, Some(_)) => return Err(ConfigError::Incomplete(names.model, names.base_url)),
            (Some(base_url), Some(model)) => (base_url, model),
        };
        let base_url = Url::parse(base_url.trim())
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
            .ok_or_else(|| ConfigError::BaseUrl(names.base_url, base_url.clone()))?;
        let api_key = api_key(names.api_key, get(names.api_key))?;
        if api_key.is_some() && base_url.scheme() == "http" && !is_this_machine(&base_url) {
            return Err(ConfigError::PlainHttpWithKey(names.base_url));
        }
        Ok(Some(Self {
            base_url,
            model: model.trim().to_owned(),
            timeout: timeout(names.timeout, get(names.timeout))?,
            api_key,
            label: get(names.label).map(|label| label.trim().to_owned()),
        }))
    }

    pub(crate) fn chat_completions_url(&self) -> Result<Url, ConfigError> {
        let root = self.base_url.as_str().trim_end_matches('/');
        let root = root.strip_suffix("/v1").unwrap_or(root);
        Url::parse(&format!("{root}/v1/chat/completions"))
            .map_err(|_| ConfigError::BaseUrl("base URL", self.base_url.to_string()))
    }
}

fn is_this_machine(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    host == "localhost"
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `None` when unset.
pub(crate) fn api_key(
    name: &'static str,
    key: Option<String>,
) -> Result<Option<ApiKey>, ConfigError> {
    key.map(|key| ApiKey::new(&key).ok_or(ConfigError::ApiKey(name)))
        .transpose()
}

pub(crate) fn timeout(name: &'static str, secs: Option<String>) -> Result<Duration, ConfigError> {
    match secs {
        None => Ok(DEFAULT_TIMEOUT),
        Some(secs) => secs
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&secs| secs > 0)
            .map(Duration::from_secs)
            .ok_or(ConfigError::Timeout(name, secs)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_URL: &str = AI.base_url;
    const MODEL: &str = AI.model;
    const TIMEOUT_SECS: &str = AI.timeout;

    fn vars(pairs: &[(&str, &str)]) -> Result<Option<Config>, ConfigError> {
        named(&AI, pairs)
    }

    fn named(names: &Vars, pairs: &[(&str, &str)]) -> Result<Option<Config>, ConfigError> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_named_vars(names, |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn unset_means_not_set_up() {
        assert_eq!(vars(&[]), Ok(None));
        assert_eq!(vars(&[(BASE_URL, " "), (MODEL, "")]), Ok(None));
    }

    #[test]
    fn both_set_gives_a_config_with_the_default_timeout() {
        let config = vars(&[(BASE_URL, "http://127.0.0.1:8081"), (MODEL, " qwen ")])
            .unwrap()
            .unwrap();
        assert_eq!(config.base_url.as_str(), "http://127.0.0.1:8081/");
        assert_eq!(config.model, "qwen");
        assert_eq!(config.timeout, DEFAULT_TIMEOUT);
        assert_eq!(config.api_key, None);
        assert_eq!(config.label, None);
        assert_eq!(
            config.chat_completions_url().unwrap().as_str(),
            "http://127.0.0.1:8081/v1/chat/completions"
        );
    }

    #[test]
    fn a_hosted_endpoint_has_a_key_and_a_label() {
        let config = named(
            &AI2,
            &[
                ("AI2_BASE_URL", "https://inference.example/v1"),
                ("AI2_MODEL", "glm-5.3-flash"),
                ("AI2_API_KEY", " hz-key "),
                ("AI2_LABEL", " Hetzner "),
                ("AI2_TIMEOUT_SECS", "60"),
                (BASE_URL, "http://ignored"),
            ],
        )
        .unwrap()
        .unwrap();
        assert_eq!(config.api_key, ApiKey::new("hz-key"));
        assert_eq!(config.label.as_deref(), Some("Hetzner"));
        assert_eq!(config.timeout, Duration::from_secs(60));
        assert_eq!(
            config.chat_completions_url().unwrap().as_str(),
            "https://inference.example/v1/chat/completions"
        );
        assert!(!format!("{config:?}").contains("hz-key"));
    }

    #[test]
    fn a_path_prefix_is_kept() {
        let config = vars(&[(BASE_URL, "https://ai.lan/llm/"), (MODEL, "m")])
            .unwrap()
            .unwrap();
        assert_eq!(
            config.chat_completions_url().unwrap().as_str(),
            "https://ai.lan/llm/v1/chat/completions"
        );
    }

    #[test]
    fn a_trailing_v1_is_not_doubled() {
        let config = vars(&[(BASE_URL, "http://127.0.0.1:8081/v1/"), (MODEL, "m")])
            .unwrap()
            .unwrap();
        assert_eq!(
            config.chat_completions_url().unwrap().as_str(),
            "http://127.0.0.1:8081/v1/chat/completions"
        );
    }

    #[test]
    fn one_without_the_other_is_an_error() {
        assert_eq!(
            vars(&[(BASE_URL, "http://x")]),
            Err(ConfigError::Incomplete(BASE_URL, MODEL))
        );
        assert_eq!(
            vars(&[(MODEL, "m")]),
            Err(ConfigError::Incomplete(MODEL, BASE_URL))
        );
        assert_eq!(
            named(&AI2, &[("AI2_MODEL", "m")]),
            Err(ConfigError::Incomplete("AI2_MODEL", "AI2_BASE_URL"))
        );
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(matches!(
            vars(&[(BASE_URL, "ftp://x"), (MODEL, "m")]),
            Err(ConfigError::BaseUrl(BASE_URL, _))
        ));
        assert!(matches!(
            vars(&[(BASE_URL, "not a url"), (MODEL, "m")]),
            Err(ConfigError::BaseUrl(BASE_URL, _))
        ));
        for bad in ["0", "-1", "soon"] {
            assert_eq!(
                vars(&[(BASE_URL, "http://x"), (MODEL, "m"), (TIMEOUT_SECS, bad)]),
                Err(ConfigError::Timeout(TIMEOUT_SECS, bad.to_owned()))
            );
        }
        let config = vars(&[(BASE_URL, "http://x"), (MODEL, "m"), (TIMEOUT_SECS, "30")])
            .unwrap()
            .unwrap();
        assert_eq!(config.timeout, Duration::from_secs(30));
    }

    #[test]
    fn a_key_is_only_sent_over_https_or_to_this_machine() {
        let with_key = |url: &str| {
            named(
                &AI2,
                &[
                    ("AI2_BASE_URL", url),
                    ("AI2_MODEL", "m"),
                    ("AI2_API_KEY", "hz-key"),
                ],
            )
        };
        for remote in [
            "http://inference.example/v1",
            "http://192.168.1.20:8081",
            "http://host.docker.internal:8081",
            "http://localhost.example",
        ] {
            assert_eq!(
                with_key(remote),
                Err(ConfigError::PlainHttpWithKey("AI2_BASE_URL")),
                "{remote}"
            );
        }
        for allowed in [
            "https://inference.example/v1",
            "http://localhost:8081",
            "http://127.0.0.1:8081",
            "http://127.0.0.2",
            "http://[::1]:8081",
        ] {
            assert!(with_key(allowed).unwrap().is_some(), "{allowed}");
        }
        assert!(
            vars(&[(BASE_URL, "http://host.docker.internal:8081"), (MODEL, "m")])
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_refusal_names_the_variable_but_not_the_key() {
        let message = ConfigError::PlainHttpWithKey("AI2_BASE_URL").to_string();
        assert!(message.contains("AI2_BASE_URL"), "{message}");
        assert!(message.contains("https"), "{message}");
    }
}
