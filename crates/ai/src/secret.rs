use reqwest::header::HeaderValue;

const REDACTED: &str = "[redacted]";

/// An API key from the environment. It has no `Display`, its `Debug` hides it, and
/// [`ApiKey::redact`] removes it from any text that came back from a server, so it never
/// reaches a log line, an error or `ai_task`.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey([redacted])")
    }
}

impl ApiKey {
    /// `None` for a blank key, or one with characters an HTTP header cannot carry.
    #[must_use]
    pub fn new(key: &str) -> Option<Self> {
        let key = key.trim();
        (!key.is_empty() && HeaderValue::from_str(key).is_ok()).then(|| Self(key.to_owned()))
    }

    /// The key as a header value marked sensitive, so reqwest leaves it out of its own
    /// debug output. `prefix` is plain ASCII, such as `"Bearer "`.
    pub(crate) fn header(&self, prefix: &str) -> HeaderValue {
        let mut value = HeaderValue::from_str(&format!("{prefix}{}", self.0))
            .unwrap_or_else(|_| HeaderValue::from_static(""));
        value.set_sensitive(true);
        value
    }

    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        text.replace(&self.0, REDACTED)
    }
}

pub(crate) fn redact(key: Option<&ApiKey>, text: String) -> String {
    match key {
        Some(key) if text.contains(&key.0) => key.redact(&text),
        _ => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_never_shows() {
        let key = ApiKey::new(" sk-secret-123 ").unwrap();
        assert_eq!(format!("{key:?}"), "ApiKey([redacted])");
        assert_eq!(
            key.redact("bad key sk-secret-123, sk-secret-123"),
            "bad key [redacted], [redacted]"
        );
        assert_eq!(
            redact(Some(&key), "x sk-secret-123".to_owned()),
            "x [redacted]"
        );
        assert_eq!(redact(None, "x".to_owned()), "x");
        assert!(key.header("Bearer ").is_sensitive());
        assert_eq!(ApiKey::new("  "), None);
        assert_eq!(ApiKey::new("bad\nkey"), None);
    }
}
