use std::time::Duration;

use reqwest::Url;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);

const BASE_URL: &str = "AI_BASE_URL";
const MODEL: &str = "AI_MODEL";
const TIMEOUT_SECS: &str = "AI_TIMEOUT_SECS";

/// Where the OpenAI-compatible model server is. `base_url` is the server root; a trailing
/// `/v1` is allowed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub base_url: Url,
    pub model: String,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is set but {1} is not")]
    Incomplete(&'static str, &'static str),
    #[error("{BASE_URL} is not an http(s) URL: {0}")]
    BaseUrl(String),
    #[error("{TIMEOUT_SECS} is not a positive number of seconds: {0}")]
    Timeout(String),
}

impl Config {
    /// `Ok(None)` when neither `AI_BASE_URL` nor `AI_MODEL` is set: AI is not set up.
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
        let get = |name| var(name).filter(|value| !value.trim().is_empty());
        let (base_url, model) = match (get(BASE_URL), get(MODEL)) {
            (None, None) => return Ok(None),
            (Some(_), None) => return Err(ConfigError::Incomplete(BASE_URL, MODEL)),
            (None, Some(_)) => return Err(ConfigError::Incomplete(MODEL, BASE_URL)),
            (Some(base_url), Some(model)) => (base_url, model),
        };
        let base_url = Url::parse(base_url.trim())
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
            .ok_or_else(|| ConfigError::BaseUrl(base_url.clone()))?;
        let timeout = match get(TIMEOUT_SECS) {
            None => DEFAULT_TIMEOUT,
            Some(secs) => secs
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|&secs| secs > 0)
                .map(Duration::from_secs)
                .ok_or(ConfigError::Timeout(secs))?,
        };
        Ok(Some(Self {
            base_url,
            model: model.trim().to_owned(),
            timeout,
        }))
    }

    pub(crate) fn chat_completions_url(&self) -> Result<Url, ConfigError> {
        let root = self.base_url.as_str().trim_end_matches('/');
        let root = root.strip_suffix("/v1").unwrap_or(root);
        Url::parse(&format!("{root}/v1/chat/completions"))
            .map_err(|_| ConfigError::BaseUrl(self.base_url.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Result<Option<Config>, ConfigError> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_vars(|name| {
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
        assert_eq!(
            config.chat_completions_url().unwrap().as_str(),
            "http://127.0.0.1:8081/v1/chat/completions"
        );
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
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(matches!(
            vars(&[(BASE_URL, "ftp://x"), (MODEL, "m")]),
            Err(ConfigError::BaseUrl(_))
        ));
        assert!(matches!(
            vars(&[(BASE_URL, "not a url"), (MODEL, "m")]),
            Err(ConfigError::BaseUrl(_))
        ));
        for bad in ["0", "-1", "soon"] {
            assert_eq!(
                vars(&[(BASE_URL, "http://x"), (MODEL, "m"), (TIMEOUT_SECS, bad)]),
                Err(ConfigError::Timeout(bad.to_owned()))
            );
        }
        let config = vars(&[(BASE_URL, "http://x"), (MODEL, "m"), (TIMEOUT_SECS, "30")])
            .unwrap()
            .unwrap();
        assert_eq!(config.timeout, Duration::from_secs(30));
    }
}
