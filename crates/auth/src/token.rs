//! The secret in an emailed login link: 32 random bytes, base64url. Only its SHA-256 is
//! stored, so the token table alone cannot be used to sign in.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sha2::{Digest, Sha256};

const TOKEN_BYTES: usize = 32;
/// base64url without padding of [`TOKEN_BYTES`].
const TOKEN_LEN: usize = 43;

/// Whoever holds it can sign in once, so it is never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkToken(String);

impl LinkToken {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for LinkToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LinkToken(<redacted>)")
    }
}

fn hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// `None` for anything that cannot be one of our tokens, so junk never reaches the
/// database.
pub(crate) fn token_hash(token: &str) -> Option<Vec<u8>> {
    (token.len() == TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then(|| hash(token))
}

pub(crate) fn new_token() -> (LinkToken, Vec<u8>) {
    let mut bytes = [0_u8; TOKEN_BYTES];
    rand::rng().fill(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let hash = hash(&token);
    (LinkToken(token), hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_43_url_safe_characters_and_hash_to_32_bytes() {
        let (token, stored) = new_token();
        assert_eq!(token.as_str().len(), TOKEN_LEN);
        assert_eq!(stored.len(), 32);
        assert_eq!(token_hash(token.as_str()), Some(stored));
        assert_ne!(new_token().0, token);
    }

    #[test]
    fn junk_tokens_never_reach_the_database() {
        assert_eq!(token_hash(""), None);
        assert_eq!(token_hash(&"a".repeat(42)), None);
        assert_eq!(token_hash(&"a".repeat(44)), None);
        assert_eq!(token_hash(&format!("{}!", "a".repeat(42))), None);
        assert!(token_hash(&"a".repeat(43)).is_some());
    }
}
