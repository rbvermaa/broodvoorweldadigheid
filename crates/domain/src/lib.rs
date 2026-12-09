#![forbid(unsafe_code)]

mod ai_provider;
mod allergen;
mod clock;
mod dough;
pub mod dough_temp;
mod ids;
mod money;
mod note;
mod payment;
mod pwyw;
pub mod retention;
mod staff;
mod totals;
mod vat;

pub use ai_provider::{AiProvider, UnknownAiProvider};
pub use allergen::{Allergen, UnknownAllergen};
pub use clock::{Clock, bakery_time_zone, in_bakery_time};
pub use dough::DoughLoss;
pub use dough_temp::{DoughTarget, Friction};
pub use ids::*;
pub use money::{Money, MoneyError};
pub use note::{NoteTooLong, OrderNote};
pub use payment::{
    CreatedPayment, CreatedRefund, FeeCursor, FeeKind, FeePage, IdempotencyKey, InvalidToken,
    NewPayment, PaymentError, PaymentFee, PaymentMethod, PaymentProvider, PaymentSnapshot,
    PaymentStatus, ProviderFuture, ProviderPaymentId, ProviderRefundId, RefundRequest,
    RefundStatus,
};
pub use pwyw::{InvalidPriceRange, PayWhatYouWant, PriceRefused};
pub use staff::shown_staff_name;
pub use totals::{Line, RateTotal, VatTotals};
pub use vat::{UnknownVatRate, VatRate};

pub const TIME_ZONE: &str = "Europe/Amsterdam";
