/// Who reads the photos of a recipe import (F20, ADR 0061). `Local` and `Local2` are
/// OpenAI-compatible endpoints set by `AI_*` and `AI2_*`; `Claude` and `Gemini` are the
/// optional external services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum AiProvider {
    #[default]
    Local,
    Local2,
    Claude,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown AI provider: {0:?}")]
pub struct UnknownAiProvider(pub String);

impl AiProvider {
    pub const ALL: [Self; 4] = [Self::Local, Self::Local2, Self::Claude, Self::Gemini];

    /// The stored and logged name.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Local2 => "local2",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
        }
    }

    /// # Errors
    /// When `slug` names no provider.
    pub fn from_slug(slug: &str) -> Result<Self, UnknownAiProvider> {
        Self::ALL
            .into_iter()
            .find(|provider| provider.slug() == slug)
            .ok_or_else(|| UnknownAiProvider(slug.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_round_trip() {
        for provider in AiProvider::ALL {
            assert_eq!(AiProvider::from_slug(provider.slug()), Ok(provider));
        }
        assert_eq!(
            AiProvider::from_slug("openai"),
            Err(UnknownAiProvider("openai".to_owned()))
        );
        assert_eq!(AiProvider::default(), AiProvider::Local);
    }
}
