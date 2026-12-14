//! Paying an unpaid order again from its status page (F5, ADR 0074).

use bakedays::days;
use domain::{Clock, OrderId, PaymentMethod, PaymentStatus};
use jiff::{SignedDuration, Timestamp};
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::order::{self, Order, OrderStatus};
use crate::payment::{PaymentState, payments_of};

/// Most payments one order can start: the first and three more (ADR 0074).
pub const MAX_PAYMENTS: usize = 4;

/// How long a newly started payment that is still open counts as the customer paying it
/// right now: iDEAL stays open while they are in their bank app, and Mollie sends no
/// webhook until it ends (ADR 0074).
pub const OPEN_GRACE: SignedDuration = SignedDuration::from_mins(2);

/// Why an order cannot start another payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unpayable {
    /// Paid, cancelled or otherwise no longer waiting for payment.
    NotPending,
    /// Its hold has run out, so its bread is no longer reserved.
    HoldExpired,
    /// The bake day is cancelled or done.
    DayFinal,
    /// A payment is being processed (pending or authorized) and decides.
    Settling,
    /// The latest payment is open and was started less than [`OPEN_GRACE`] ago.
    JustStarted,
    /// It has started [`MAX_PAYMENTS`] payments.
    TooManyPayments,
}

/// The payment an order would start next. The hold stays as it is: a payment must
/// complete before `hold_expires_at`, whichever attempt it is (ADR 0012, ADR 0074).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NextPayment {
    /// 1 for the order's first payment.
    pub attempt: usize,
    pub hold_expires_at: Timestamp,
}

impl NextPayment {
    /// The provider must receive identical parameters when a create answer is lost.
    ///
    /// # Errors
    /// A database error, invalid attempt or an unrecognised stored method.
    pub async fn request_methods(
        &self,
        conn: &mut PgConnection,
        order: OrderId,
        methods: &[PaymentMethod],
    ) -> Result<(Vec<PaymentMethod>, i32), Error> {
        let names = methods
            .iter()
            .map(|m| m.as_str().to_owned())
            .collect::<Vec<_>>();
        let stored = sqlx::query!(
            "INSERT INTO payment_request (order_id, attempt, methods) VALUES ($1, $2, $3)
             ON CONFLICT (order_id, attempt) DO UPDATE SET
               methods = CASE WHEN payment_request.rejected THEN EXCLUDED.methods ELSE payment_request.methods END,
               revision = payment_request.revision + payment_request.rejected::integer,
               rejected = false
             RETURNING methods, revision",
            order.get(),
            i32::try_from(self.attempt).map_err(|_| Error::Invalid("attempt"))?,
            &names
        )
        .fetch_one(conn)
        .await?;
        let methods = stored
            .methods
            .into_iter()
            .map(|name| {
                PaymentMethod::ALL
                    .into_iter()
                    .find(|method| method.as_str() == name)
                    .ok_or_else(|| Error::Corrupt("payment method".to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((methods, stored.revision))
    }

    /// Marks only the rejected request so a delayed rejection cannot invalidate a retry.
    ///
    /// # Errors
    /// A database error or invalid attempt.
    pub async fn reject_request(
        &self,
        conn: &mut PgConnection,
        order: OrderId,
        revision: i32,
    ) -> Result<(), Error> {
        sqlx::query!(
            "UPDATE payment_request SET rejected = true
             WHERE order_id = $1 AND attempt = $2 AND revision = $3",
            order.get(),
            i32::try_from(self.attempt).map_err(|_| Error::Invalid("attempt"))?,
            revision
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// The provider's idempotency key. The same attempt gets the same key, so a create
    /// retried after a lost answer, or two presses at once, start one payment.
    #[must_use]
    pub fn idempotency_key(&self, order: OrderId) -> String {
        if self.attempt <= 1 {
            format!("order-{}-payment", order.get())
        } else {
            format!("order-{}-payment-{}", order.get(), self.attempt)
        }
    }
}

fn judge(
    order: &Order,
    day_final: bool,
    payments: &[PaymentState],
    now: Timestamp,
) -> Result<NextPayment, Unpayable> {
    if order.status != OrderStatus::PendingPayment {
        return Err(Unpayable::NotPending);
    }
    let hold = match order.hold_expires_at {
        Some(hold) if now < hold => hold,
        _ => return Err(Unpayable::HoldExpired),
    };
    if day_final {
        return Err(Unpayable::DayFinal);
    }
    if payments.iter().any(|payment| {
        matches!(
            payment.status,
            PaymentStatus::Pending | PaymentStatus::Authorized
        )
    }) {
        return Err(Unpayable::Settling);
    }
    if payments.last().is_some_and(|latest| {
        latest.status == PaymentStatus::Open
            && latest
                .received_at
                .checked_add(OPEN_GRACE)
                .is_ok_and(|grace| now < grace)
    }) {
        return Err(Unpayable::JustStarted);
    }
    if payments.len() >= MAX_PAYMENTS {
        return Err(Unpayable::TooManyPayments);
    }
    Ok(NextPayment {
        attempt: payments.len() + 1,
        hold_expires_at: hold,
    })
}

/// Whether `order` can start another payment at `now`, and which one. A display read
/// without locks; [`next_payment`] decides.
///
/// # Errors
/// [`Error::Db`], [`Error::BakeDays`] or [`Error::Corrupt`].
pub async fn payability(
    conn: &mut PgConnection,
    order: &Order,
    now: Timestamp,
) -> Result<Result<NextPayment, Unpayable>, Error> {
    let day = days::get(&mut *conn, order.bake_day_id).await?;
    let payments = payments_of(conn, order.id).await?;
    Ok(judge(order, day.status.is_final(), &payments, now))
}

/// The next payment of order `id`, which waits for payment within its hold and has no
/// payment in progress (F5, ADR 0074). Reads under the order row lock, so it sees what
/// a payment being recorded at the same moment decided; [`crate::mark_paid`] still
/// judges the payment itself when it completes.
///
/// # Errors
/// [`Error::Unpayable`] with the reason, [`Error::NotFound`], [`Error::Db`],
/// [`Error::BakeDays`] or [`Error::Corrupt`].
pub async fn next_payment(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
) -> Result<NextPayment, Error> {
    let mut tx = conn.begin().await?;
    sqlx::query_scalar!(
        r#"SELECT id FROM "order" WHERE id = $1 FOR UPDATE"#,
        id.get()
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let order = order::get(&mut tx, id).await?;
    let next = payability(&mut tx, &order, clock.now()).await?;
    tx.commit().await?;
    next.map_err(Error::Unpayable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{BakeDayId, CustomerId, Money, PickupSlotId};

    use crate::order::{CancelReason, Channel, OrderNumber, PaymentMode};

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn order(status: OrderStatus) -> Order {
        Order {
            id: OrderId::new(7),
            number: OrderNumber { year: 2026, seq: 1 },
            customer_id: CustomerId::new(1),
            customer_name: "Klant".to_owned(),
            customer_phone: None,
            customer_erased: false,
            marketing_opt_in: false,
            bake_day_id: BakeDayId::new(1),
            pickup_slot_id: PickupSlotId::new(1),
            channel: Channel::Web,
            payment_mode: PaymentMode::Online,
            status,
            cancel_reason: (status == OrderStatus::Cancelled).then_some(CancelReason::HoldExpired),
            total: Money::from_cents(450),
            hold_expires_at: Some(ts("2026-10-28T12:15:00Z")),
            paid_at: None,
            created_at: ts("2026-10-28T12:00:00Z"),
            note: None,
            lines: Vec::new(),
        }
    }

    fn payment(status: PaymentStatus) -> PaymentState {
        PaymentState {
            reference: "tr_1".to_owned(),
            status,
            refund_reason: None,
            received_at: ts("2026-10-28T12:00:00Z"),
        }
    }

    #[test]
    fn only_a_pending_order_within_its_hold_without_a_payment_in_progress_pays_again() {
        let pending = order(OrderStatus::PendingPayment);
        let within = ts("2026-10-28T12:14:59Z");
        let failed = [payment(PaymentStatus::Failed)];
        assert_eq!(
            judge(&pending, false, &failed, within),
            Ok(NextPayment {
                attempt: 2,
                hold_expires_at: ts("2026-10-28T12:15:00Z"),
            })
        );
        assert_eq!(judge(&pending, false, &[], within).unwrap().attempt, 1);
        assert_eq!(
            judge(&pending, false, &failed, ts("2026-10-28T12:15:00Z")),
            Err(Unpayable::HoldExpired)
        );
        assert_eq!(
            judge(&pending, true, &failed, within),
            Err(Unpayable::DayFinal)
        );
        for status in [PaymentStatus::Pending, PaymentStatus::Authorized] {
            assert_eq!(
                judge(&pending, false, &[payment(status)], within),
                Err(Unpayable::Settling)
            );
        }
        for status in [
            PaymentStatus::Open,
            PaymentStatus::Canceled,
            PaymentStatus::Expired,
        ] {
            assert!(judge(&pending, false, &[payment(status)], within).is_ok());
        }
        let mut fresh = payment(PaymentStatus::Open);
        fresh.received_at = ts("2026-10-28T12:12:00Z");
        assert_eq!(
            judge(
                &pending,
                false,
                &[fresh.clone()],
                ts("2026-10-28T12:13:59Z")
            ),
            Err(Unpayable::JustStarted)
        );
        assert!(judge(&pending, false, &[fresh], ts("2026-10-28T12:14:00Z")).is_ok());
        let four = [
            payment(PaymentStatus::Failed),
            payment(PaymentStatus::Canceled),
            payment(PaymentStatus::Expired),
            payment(PaymentStatus::Open),
        ];
        assert_eq!(
            judge(&pending, false, &four[..3], within).unwrap().attempt,
            4
        );
        assert_eq!(
            judge(&pending, false, &four, within),
            Err(Unpayable::TooManyPayments)
        );
        for status in [
            OrderStatus::Paid,
            OrderStatus::Confirmed,
            OrderStatus::Cancelled,
        ] {
            assert_eq!(
                judge(&order(status), false, &failed, within),
                Err(Unpayable::NotPending)
            );
        }
        let mut no_hold = order(OrderStatus::PendingPayment);
        no_hold.hold_expires_at = None;
        assert_eq!(
            judge(&no_hold, false, &[], within),
            Err(Unpayable::HoldExpired)
        );
    }

    #[test]
    fn each_attempt_has_its_own_idempotency_key_and_the_first_keeps_the_old_one() {
        let hold = ts("2026-10-28T12:15:00Z");
        let key = |attempt| {
            NextPayment {
                attempt,
                hold_expires_at: hold,
            }
            .idempotency_key(OrderId::new(42))
        };
        assert_eq!(key(1), "order-42-payment");
        assert_eq!(key(2), "order-42-payment-2");
        assert_eq!(key(4), "order-42-payment-4");
    }
}
