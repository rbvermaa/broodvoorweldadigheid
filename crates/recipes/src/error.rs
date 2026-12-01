use domain::RecipeVersionId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("the name is already in use")]
    Duplicate,
    /// A frozen version uses it, and the change would alter that version's figures.
    #[error("a frozen recipe version uses it")]
    InUse,
    /// The lines changed since the page that asked for the change showed them.
    #[error("the recipe changed since it was shown")]
    Stale,
    /// The version is frozen; only a draft can change.
    #[error("the recipe version is frozen")]
    Frozen,
    /// The recipe already has a draft; edit that one.
    #[error("recipe already has draft version {0:?}")]
    DraftExists(RecipeVersionId),
    /// Sub-recipes nest deeper than [`crate::MAX_NESTING`], or a recipe uses itself.
    #[error("sub-recipes nest too deep or use the recipe itself")]
    Nesting,
    /// A percentage other than 100% on the only flour line of a version (ADR 0053).
    #[error("the only flour line is 100%")]
    FlourOnly,
    /// A flour line set so high that the other flour lines would not keep 0.001% each;
    /// the highest it can be.
    #[error("a flour line can be at most {0:?}")]
    FlourTooHigh(crate::formula::Pct),
    /// The own flour lines of this version, the one asked for or a draft sub-recipe it
    /// uses, add up to `sum` instead of 100%.
    #[error("the flour lines of version {version:?} add up to {sum:?}, not 100%")]
    FlourNotHundred {
        version: RecipeVersionId,
        sum: crate::formula::Pct,
    },
    /// A formula or one of its sub-recipes has no lines, so nothing can be weighed.
    #[error("recipe has no lines to weigh")]
    Unweighable,
    /// The computed allergen data or the recipe changed since it was reviewed.
    #[error("allergen data changed since it was reviewed")]
    AllergensChanged,
    #[error(transparent)]
    Catalog(catalog::Error),
    #[error("stored data is invalid: {0}")]
    Corrupt(String),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

impl From<db::time::OutOfRange> for Error {
    fn from(err: db::time::OutOfRange) -> Self {
        Self::Corrupt(err.to_string())
    }
}

impl From<crate::formula::UnknownCode> for Error {
    fn from(err: crate::formula::UnknownCode) -> Self {
        Self::Corrupt(err.to_string())
    }
}

/// A unique violation becomes [`Error::Duplicate`].
pub(crate) fn unique(err: sqlx::Error) -> Error {
    match &err {
        sqlx::Error::Database(db) if db.is_unique_violation() => Error::Duplicate,
        _ => Error::Db(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_read_well_in_the_log() {
        let cases = [
            (Error::NotFound, "not found"),
            (Error::Invalid("name"), "invalid name"),
            (Error::Duplicate, "the name is already in use"),
            (Error::InUse, "a frozen recipe version uses it"),
            (Error::Frozen, "the recipe version is frozen"),
            (Error::Stale, "the recipe changed since it was shown"),
            (
                Error::DraftExists(RecipeVersionId::new(7)),
                "recipe already has draft version",
            ),
            (
                Error::Nesting,
                "sub-recipes nest too deep or use the recipe itself",
            ),
            (Error::FlourOnly, "the only flour line is 100%"),
            (
                Error::FlourTooHigh(crate::formula::Pct::from_thousandths(99_999)),
                "a flour line can be at most",
            ),
            (
                Error::FlourNotHundred {
                    version: RecipeVersionId::new(3),
                    sum: crate::formula::Pct::from_thousandths(1),
                },
                "the flour lines of version",
            ),
            (Error::Unweighable, "recipe has no lines to weigh"),
            (
                Error::AllergensChanged,
                "allergen data changed since it was reviewed",
            ),
            (Error::Catalog(catalog::Error::NotFound), "not found"),
            (Error::Db(sqlx::Error::RowNotFound), "database error: "),
        ];
        for (error, text) in cases {
            assert!(error.to_string().starts_with(text), "{error}");
        }
    }

    #[test]
    fn bad_stored_values_are_corrupt() {
        let time = Error::from(db::time::OutOfRange("timestamp"));
        assert!(matches!(&time, Error::Corrupt(_)), "{time:?}");
        assert!(time.to_string().starts_with("stored data is invalid: "));
        let code = Error::from(crate::formula::UnknownCode("meel".to_owned()));
        assert!(
            matches!(&code, Error::Corrupt(m) if m.contains("meel")),
            "{code:?}"
        );
    }
}
