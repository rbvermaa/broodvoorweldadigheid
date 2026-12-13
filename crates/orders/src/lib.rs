//! Cart, checkout with capacity holds, payment status and the audit log (F3, F4, F4b,
//! F4c), the donation choice and saved donations (F4d), and ticking orders off at pickup
//! (F8), and a customer's data export and erasure (F12). See ADRs 0012, 0030 and 0031.
#![forbid(unsafe_code)]

pub mod again;
pub mod audit;
pub mod cart;
mod checkout;
mod customer;
mod details;
pub mod donations;
mod error;
mod holds;
pub mod limits;
pub mod manage;
mod metrics;
pub mod order;
mod pay_again;
mod payment;
mod pickup;
pub mod privacy;
mod recovery;
mod refunds;
pub mod retention;
mod source;

pub use cart::{Cart, CartError, CartLine, PricedLine};
pub use checkout::{
    HOLD, InShop, OrderedBy, check_customer, checkout, checkout_in_shop, checkout_on_account,
    checkout_replacing, same_as_order, slot_orders, slot_orders_except,
};
pub use customer::{Contact, CustomerInput, MAX_EMAIL_LEN, contact_of_customer, contact_of_order};
pub use details::{
    OrderDetails, PickupDetails, awaiting_pickup, awaiting_pickup_in_slot, details,
    lock_awaiting_pickup, slots_in_use,
};
pub use error::Error;
pub use holds::{cancel_pending, release_expired_holds};
pub use metrics::{
    CheckoutMetrics, checkout_metrics, count_submission, observe_stock, stock_conflict,
};
pub use order::{CancelReason, Channel, Order, OrderLine, OrderNumber, OrderStatus, PaymentMode};
pub use pay_again::{MAX_PAYMENTS, NextPayment, OPEN_GRACE, Unpayable, next_payment, payability};
pub use payment::{
    DonationAllocation, PaidOutcome, Payment, PaymentReceived, PaymentState, RefundReason,
    allocations, latest_payment_status, mark_paid, payment_order, payment_started, payments_of,
    record_payment_status, refunds_due,
};
pub use pickup::{mark_picked_up, undo_picked_up};
pub use recovery::{
    claim_payment_checks, count_failed_webhook, failed_webhooks_yesterday, stalled_checkouts,
    unresolved_payments,
};
pub use refunds::{
    AfterRefund, Cancelled, DayCancelled, DayPreview, RESUME_AFTER, RETRY_AFTER, Refund,
    RefundState, RefundToDo, UNSENT_AFTER, cancel_day, cancel_paid, day_preview, issue, issue_with,
    of_order, open_of_day, refund_due_payment, resumable, resume, to_do,
};
pub use source::Orders;
