use domain::{MoneyError, ProductId};

use crate::cart::CartError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error(transparent)]
    Cart(#[from] CartError),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("the bake day has no online ordering")]
    ProductionOnly,
    #[error("the bake day is not open for orders")]
    NotOpen,
    #[error("the order deadline has passed")]
    PastDeadline,
    #[error("the bake day is done or cancelled")]
    DayFinal,
    #[error("the pickup slot is not on this bake day")]
    SlotNotOnDay,
    #[error("the pickup slot is full")]
    SlotFull,
    #[error("only {remaining} left of product {product_id:?}")]
    CapacityExceeded {
        product_id: ProductId,
        remaining: u32,
    },
    #[error("an order that is {0} cannot be picked up")]
    NotPickable(crate::OrderStatus),
    #[error("the order to replace is no longer pending")]
    NotReplaceable,
    #[error("the order is {0}")]
    WrongStatus(crate::OrderStatus),
    #[error("the order is invoiced")]
    Invoiced,
    #[error("the order cannot be paid again: {0:?}")]
    Unpayable(crate::pay_again::Unpayable),
    #[error("too many orders are waiting for payment for this email or client address")]
    TooManyHolds,
    #[error("the order total is zero")]
    FreeOrder,
    #[error("the customer has no business account that may order on account")]
    NotOnAccount,
    #[error("the payment is recorded for another order")]
    PaymentOfOtherOrder,
    #[error("the payment is not due for a refund")]
    NotRefundDue,
    #[error("the provider reports part of the payment refunded already")]
    PartlyRefunded,
    #[error("amount out of range")]
    Money(#[from] MoneyError),
    #[error(transparent)]
    Catalog(#[from] catalog::Error),
    #[error(transparent)]
    BakeDays(bakedays::Error),
    #[error("stored data is invalid: {0}")]
    Corrupt(String),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
}

impl From<bakedays::Error> for Error {
    fn from(err: bakedays::Error) -> Self {
        match err {
            bakedays::Error::CapacityExceeded {
                product_id,
                remaining,
            } => Self::CapacityExceeded {
                product_id,
                remaining,
            },
            bakedays::Error::Db(err) => Self::Db(err),
            other => Self::BakeDays(other),
        }
    }
}

impl From<db::time::OutOfRange> for Error {
    fn from(err: db::time::OutOfRange) -> Self {
        Self::Corrupt(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_errors_keep_their_meaning() {
        let product_id = ProductId::new(7);
        assert!(matches!(
            Error::from(bakedays::Error::CapacityExceeded {
                product_id,
                remaining: 2
            }),
            Error::CapacityExceeded { product_id: p, remaining: 2 } if p == product_id
        ));
        assert!(matches!(
            Error::from(bakedays::Error::Db(sqlx::Error::RowNotFound)),
            Error::Db(sqlx::Error::RowNotFound)
        ));
        assert!(matches!(
            Error::from(bakedays::Error::Final),
            Error::BakeDays(bakedays::Error::Final)
        ));
        assert!(matches!(
            Error::from(db::time::OutOfRange("date")),
            Error::Corrupt(text) if text == "date out of range"
        ));
    }
}
