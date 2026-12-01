use domain::InvalidPriceRange;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("invalid pay-what-you-want price: {0}")]
    Price(#[from] InvalidPriceRange),
    #[error("allergen data changed since it was reviewed")]
    AllergensChanged,
    /// The product is made from a recipe; only the values it computes can be approved.
    #[error("only computed allergen data can be approved for this product")]
    ComputedOnly,
    /// Something still names the object, so it cannot be deleted.
    #[error("still in use")]
    InUse,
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
