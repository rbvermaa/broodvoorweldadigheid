//! The customer emails about an order (F9): queued in the outbox in the caller's
//! transaction, sent later by `notify::send_pending`. See ADR 0022.

use std::pin::Pin;
use std::sync::Arc;

use domain::{
    Clock, DonationAllocationId, Money, OrderId, RefundId, bakery_time_zone, in_bakery_time,
};
use i18n::Translator;
use jiff::civil::{Time, time};
use jiff::{SignedDuration, Timestamp};
use notify::{
    Company, ComposeError, Composer, Donation, DonationMoved, Email, Item, OnAccountConfirmation,
    OnAccountDonation, OrderCancelled, OrderConfirmation, OutboxError, OutboxId, Pickup,
    PickupMoved, PickupReminder, Recipient, RefundDone, SickDayCancelled,
};
use orders::donations::{Moved, SavedDonation};
use orders::{AfterRefund, OrderDetails, OrderNumber, Payment, Refund, RefundReason};
use sqlx::{Acquire, PgConnection};

/// The local time on the day before pickup when the reminder goes out, unless configured.
pub const DEFAULT_REMINDER_AT: Time = time(18, 0, 0, 0);

/// Reminders are looked for among pickups that start at most this long from now.
const REMINDER_HORIZON: SignedDuration = SignedDuration::from_hours(72);

/// What the order emails need besides the order itself.
#[derive(Clone)]
pub struct OrderEmails {
    i18n: Arc<Translator>,
    public_url: String,
    reminder_at: Time,
}

impl OrderEmails {
    /// `public_url` is where customers reach the shop, without a trailing slash.
    #[must_use]
    pub fn new(i18n: Arc<Translator>, public_url: impl Into<String>) -> Self {
        Self {
            i18n,
            public_url: public_url.into(),
            reminder_at: DEFAULT_REMINDER_AT,
        }
    }

    /// The local time on the day before pickup when reminders go out.
    #[must_use]
    pub fn with_reminder_at(mut self, at: Time) -> Self {
        self.reminder_at = at;
        self
    }

    #[must_use]
    pub fn reminder_at(&self) -> Time {
        self.reminder_at
    }

    /// What the customer sees on a refund of `number` at their bank.
    #[must_use]
    pub fn refund_description(&self, number: OrderNumber) -> String {
        let mut args = i18n::FluentArgs::new();
        args.set("number", number.to_string());
        self.i18n
            .t("refund-description", Some(&args))
            .unwrap_or_else(|error| {
                tracing::error!(%error, "missing text");
                "refund-description".to_owned()
            })
    }
}

/// Queues [`enqueue_refund_done`] in the transaction that marks the refund done, in a
/// savepoint: an email that cannot be queued is logged and never undoes the refund.
pub struct RefundDoneEmail<'a> {
    pub clock: &'a dyn Clock,
    pub emails: &'a OrderEmails,
}

impl AfterRefund for RefundDoneEmail<'_> {
    fn done<'c>(
        &'c self,
        conn: &'c mut PgConnection,
        refund: &'c Refund,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'c>> {
        Box::pin(async move {
            let queued = async {
                let mut tx = conn.begin().await.map_err(orders::Error::from)?;
                enqueue_refund_done(&mut tx, self.clock, self.emails, refund).await?;
                tx.commit().await.map_err(orders::Error::from)?;
                Ok::<_, EmailError>(())
            };
            if let Err(error) = queued.await {
                tracing::error!(refund = refund.id.get(), %error, "refund done without its email");
            }
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EmailError {
    #[error(transparent)]
    Orders(#[from] orders::Error),
    #[error(transparent)]
    Catalog(#[from] catalog::Error),
    #[error(transparent)]
    Outbox(#[from] OutboxError),
    #[error("cannot compose the email: {0}")]
    Compose(#[from] ComposeError),
    #[error("the company address and KvK number must be filled in before emails can go out")]
    CompanyIncomplete,
}

/// `order-confirmation:42`
#[must_use]
pub fn confirmation_key(order: OrderId) -> String {
    format!("order-confirmation:{}", order.get())
}

/// `pickup-reminder:42`
#[must_use]
pub fn reminder_key(order: OrderId) -> String {
    format!("pickup-reminder:{}", order.get())
}

/// `order-cancelled:42`
#[must_use]
pub fn cancellation_key(order: OrderId) -> String {
    format!("order-cancelled:{}", order.get())
}

/// `sick-day:42`
#[must_use]
pub fn sick_day_key(order: OrderId) -> String {
    format!("sick-day:{}", order.get())
}

/// `donation-moved:7`, per donation allocation.
#[must_use]
pub fn donation_moved_key(allocation: DonationAllocationId) -> String {
    format!("donation-moved:{}", allocation.get())
}

/// `refund-due:7`, per payment: an order can have more than one refused payment.
#[must_use]
pub fn refund_key(payment: &Payment) -> String {
    format!("refund-due:{}", payment.id.get())
}

/// `refund-done:7`, per refund of a refund due payment.
#[must_use]
pub fn refund_done_key(refund: RefundId) -> String {
    format!("refund-done:{}", refund.get())
}

/// When the pickup reminder for a pickup starting at `pickup` is due: `at` local time on
/// the day before the pickup's local date.
#[must_use]
pub fn reminder_due(pickup: Timestamp, at: Time) -> Timestamp {
    let zone = bakery_time_zone();
    let day = pickup.to_zoned(zone.clone()).date();
    day.yesterday()
        .ok()
        .and_then(|before| before.to_datetime(at).to_zoned(zone).ok())
        .map_or(pickup, |due| due.timestamp())
}

async fn company(conn: &mut PgConnection) -> Result<Company, EmailError> {
    let contact = catalog::company::contact(conn).await?;
    match (contact.address, contact.kvk) {
        (Some(address), Some(kvk)) => Ok(Company {
            name: contact.name,
            address,
            kvk,
        }),
        _ => Err(EmailError::CompanyIncomplete),
    }
}

fn recipient(details: &OrderDetails) -> Recipient {
    Recipient {
        email: details.email.clone(),
        name: Some(details.order.customer_name.clone()),
    }
}

fn pickup(details: &OrderDetails) -> Pickup {
    Pickup {
        starts: details.pickup.starts,
        ends: details.pickup.ends,
        location: details.pickup.location.clone(),
        address: details.pickup.address.clone(),
    }
}

async fn compose(
    conn: &mut PgConnection,
    emails: &OrderEmails,
    order: OrderId,
    build: impl FnOnce(&Composer<'_>, &OrderDetails) -> Result<Email, ComposeError>,
) -> Result<Email, EmailError> {
    let company = company(conn).await?;
    let details = orders::details(conn, order).await?;
    let composer = Composer::new(&emails.i18n, &company);
    Ok(build(&composer, &details)?)
}

/// Queues the order confirmation: lines with BTW per rate, the charity or normal sale,
/// the ophaalmoment and a link to the status page. With a `saved` donation (F4d) it links
/// to the choice instead and is queued as expiring at the choice's date, so its link is
/// blanked from the outbox once sent. Call it in the transaction that marks the order
/// paid. Queued at most once per order.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_confirmation(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
    saved: Option<&SavedDonation>,
) -> Result<Option<OutboxId>, EmailError> {
    let email = compose(conn, emails, order, |composer, details| {
        composer.order_confirmation(&OrderConfirmation {
            to: recipient(details),
            order_number: details.order.number.to_string(),
            drop_date: details.drop_date,
            pickup: pickup(details),
            lines: order_lines(details),
            note: details.order.note.clone(),
            donation: match (saved, details.charity.clone()) {
                (Some(saved), _) => Donation::Saved {
                    choose_url: format!(
                        "{}/donatie/kies/{}",
                        emails.public_url,
                        saved.token.as_str()
                    ),
                    choose_by: in_bakery_time(saved.choose_by).date(),
                },
                (None, Some(name)) => Donation::Charity { name },
                (None, None) => Donation::NormalSale,
            },
            status_url: format!("{}/bestelling/{}", emails.public_url, details.status_token),
        })
    })
    .await?;
    let key = confirmation_key(order);
    Ok(match saved {
        Some(saved) => {
            notify::enqueue_expiring(conn, clock, &email, Some(&key), saved.choose_by).await?
        }
        None => notify::enqueue(conn, clock, &email, Some(&key)).await?,
    })
}

/// Withdraw a stale receipt and try to replace it. The owner can retry missing receipts.
///
/// # Errors
/// Failure to lock the order, withdraw stale mail or finish the savepoint.
pub async fn refresh_confirmation(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
    mode: orders::PaymentMode,
) -> Result<(), EmailError> {
    sqlx::query_scalar!(
        r#"SELECT id FROM "order" WHERE id=$1 FOR UPDATE"#,
        order.get()
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(orders::Error::from)?;
    if !notify::withdraw_unsent(conn, &confirmation_key(order)).await? {
        return Ok(());
    }
    let mut tx = conn.begin().await.map_err(orders::Error::from)?;
    let replacement = async {
        let outstanding = sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT FROM outstanding_confirmation
            WHERE id = $1 AND ends_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond')
            AS "outstanding!""#,
            order.get(),
            db::time::to_micros(clock.now()),
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(orders::Error::from)?;
        if !outstanding {
            return Ok(None);
        }
        match mode {
            orders::PaymentMode::Online => {
                let saved =
                    orders::donations::renew_unsent_choice(&mut tx, order, clock.now()).await?;
                enqueue_confirmation(&mut tx, clock, emails, order, saved.as_ref()).await
            }
            orders::PaymentMode::OnAccount => {
                enqueue_on_account_confirmation(&mut tx, clock, emails, order).await
            }
        }
    }
    .await;
    match replacement {
        Ok(_) => tx.commit().await.map_err(orders::Error::from)?,
        Err(_) => {
            tx.rollback().await.map_err(orders::Error::from)?;
            tracing::error!(order = order.get(), "order confirmation needs a retry");
        }
    }
    Ok(())
}

/// Queues the confirmation of an order staff placed on account (F11a): to the business
/// account's contact email, with a copy to its invoice email when that differs. Call it in the
/// transaction that places the order. Queued at most once per order.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_on_account_confirmation(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
) -> Result<Option<OutboxId>, EmailError> {
    let invoice = sqlx::query!(
        r#"SELECT c.name AS "charity?", f.order_id IS NOT NULL AS "refunded!"
        FROM "order" o JOIN bake_day d ON d.id = o.bake_day_id
        LEFT JOIN charity c ON c.id = d.charity_id
        LEFT JOIN charity_invoice_refund f ON f.order_id = o.id
        WHERE o.id = $1"#,
        order.get()
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(orders::Error::Db)?
    .ok_or(orders::Error::NotFound)?;
    if invoice.refunded {
        return Ok(None);
    }
    let email = compose(conn, emails, order, |composer, details| {
        composer.order_on_account(&OnAccountConfirmation {
            donation: match (&details.charity, invoice.charity) {
                (Some(name), _) => OnAccountDonation::Allocated(name.clone()),
                (None, Some(name)) => OnAccountDonation::Pending(name),
                (None, None) => OnAccountDonation::NormalSale,
            },
            to: recipient(details),
            cc: details
                .invoice_email
                .clone()
                .filter(|cc| !cc.trim().eq_ignore_ascii_case(details.email.trim())),
            order_number: details.order.number.to_string(),
            drop_date: details.drop_date,
            pickup: pickup(details),
            lines: order_lines(details)
                .into_iter()
                .map(|line| notify::OrderLine {
                    pay_what_you_want: false,
                    ..line
                })
                .collect(),
        })
    })
    .await?;
    let key = confirmation_key(order);
    Ok(notify::enqueue(conn, clock, &email, Some(&key)).await?)
}

fn order_lines(details: &OrderDetails) -> Vec<notify::OrderLine> {
    details
        .order
        .lines
        .iter()
        .zip(&details.products)
        .map(|(line, product)| notify::OrderLine {
            product: product.clone(),
            qty: line.qty,
            unit_price: line.unit_price,
            vat_rate: line.vat_rate,
            pay_what_you_want: line.suggested_price.is_some(),
            sliced: line.sliced,
        })
        .collect()
}

/// Tells the customer where their saved donation went (F4d). Call it in the transaction
/// that moved it. Queued at most once per allocation.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_donation_moved(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    moved: &Moved,
) -> Result<Option<OutboxId>, EmailError> {
    let email = compose(conn, emails, moved.order, |composer, details| {
        composer.donation_moved(&DonationMoved {
            to: recipient(details),
            order_number: details.order.number.to_string(),
            amount: moved.amount,
            charity: moved.charity_name.clone(),
            drop_date: moved.drop_date,
            status_url: format!("{}/bestelling/{}", emails.public_url, details.status_token),
        })
    })
    .await?;
    let key = donation_moved_key(moved.allocation);
    Ok(notify::enqueue(conn, clock, &email, Some(&key)).await?)
}

async fn enqueue_cancelled(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
    refund: Option<Money>,
    key: &str,
) -> Result<Option<OutboxId>, EmailError> {
    let email = compose(conn, emails, order, |composer, details| {
        composer.order_cancelled(&OrderCancelled {
            to: recipient(details),
            order_number: details.order.number.to_string(),
            drop_date: details.drop_date,
            refund,
        })
    })
    .await?;
    Ok(notify::enqueue(conn, clock, &email, Some(key)).await?)
}

/// Queues the cancellation email for an order staff cancel (F6), in the same transaction
/// as the cancel. `refund` is what goes back, `None` when nothing was paid. Queued at most
/// once per order.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_cancellation(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
    refund: Option<Money>,
) -> Result<Option<OutboxId>, EmailError> {
    let key = cancellation_key(order);
    enqueue_cancelled(conn, clock, emails, order, refund, &key).await
}

/// Queues the sick-day email (F2) for an order cancelled with its bake day: the baker's
/// message and what goes back, `None` when nothing was paid. Call it in the transaction
/// that cancels the day. Queued at most once per order, so a second run of the cancel adds
/// nothing. The server queues it only on the first cancel, since
/// the outbox forgets dedupe keys after [`notify::outbox::RETENTION`].
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_sick_day(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
    message: &str,
    refund: Option<Money>,
) -> Result<Option<OutboxId>, EmailError> {
    let key = sick_day_key(order);
    if !notify::queued_keys(conn, std::slice::from_ref(&key))
        .await?
        .is_empty()
    {
        return Ok(None);
    }
    let email = compose(conn, emails, order, |composer, details| {
        composer.sick_day_cancelled(&SickDayCancelled {
            to: recipient(details),
            order_number: details.order.number.to_string(),
            drop_date: details.drop_date,
            message: message.to_owned(),
            refund,
        })
    })
    .await?;
    Ok(notify::enqueue(conn, clock, &email, Some(&key)).await?)
}

/// Queues the email that tells the customer the order's ophaalmoment changed (F1, F4a),
/// with the time and place the order has now. Call it in the transaction that changes the
/// slot. Each change sends its own email; one from an earlier change that is not sent yet
/// is withdrawn, so an old time never arrives after the new one.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_pickup_moved(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
) -> Result<Option<OutboxId>, EmailError> {
    let email = compose(conn, emails, order, |composer, details| {
        composer.pickup_moved(&PickupMoved {
            to: recipient(details),
            order_number: details.order.number.to_string(),
            pickup: pickup(details),
        })
    })
    .await?;
    let prefix = pickup_moved_prefix(order);
    notify::withdraw_unsent_prefixed(conn, &prefix).await?;
    let key = format!("{prefix}{}", db::time::to_micros(clock.now()));
    Ok(notify::enqueue(conn, clock, &email, Some(&key)).await?)
}

/// `pickup-moved:42:`, followed by the time of the change in microseconds.
#[must_use]
pub fn pickup_moved_prefix(order: OrderId) -> String {
    format!("pickup-moved:{}:", order.get())
}

/// Withdraws the order's pickup reminder and pickup-moved emails that are not sent yet,
/// after the order moved to another ophaalmoment or was cancelled. The reminder job queues
/// a new reminder with the new time and place when it is due. Returns whether the reminder
/// was withdrawn.
///
/// # Errors
/// [`EmailError::Outbox`].
pub async fn withdraw_reminder(
    conn: &mut PgConnection,
    order: OrderId,
) -> Result<bool, EmailError> {
    notify::withdraw_unsent_prefixed(conn, &pickup_moved_prefix(order)).await?;
    Ok(notify::withdraw_unsent(conn, &reminder_key(order)).await?)
}

/// Withdraws the cancelled order's unsent confirmation and pickup messages.
///
/// # Errors
/// [`EmailError::Outbox`].
pub async fn withdraw_on_cancel(conn: &mut PgConnection, order: OrderId) -> Result<(), EmailError> {
    withdraw_reminder(conn, order).await?;
    notify::withdraw_unsent(conn, &confirmation_key(order)).await?;
    Ok(())
}

/// Queues the cancellation email for a payment that came in for a cancelled order, such
/// as one whose hold expired: the order is off and the payment goes back. Queued at most
/// once per payment.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_refund_notice(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    payment: &Payment,
) -> Result<Option<OutboxId>, EmailError> {
    let key = refund_key(payment);
    enqueue_cancelled(
        conn,
        clock,
        emails,
        payment.order_id,
        Some(payment.amount),
        &key,
    )
    .await
}

/// Queues the email that a refund due payment (ADR 0012) was paid back, once per refund.
/// Call it after the refund is done. Queues nothing for a refund of a payment the order
/// accepted: the cancellation email already told that customer.
///
/// # Errors
/// [`EmailError`].
pub async fn enqueue_refund_done(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    refund: &Refund,
) -> Result<Option<OutboxId>, EmailError> {
    let Some(reason) = refund.surplus else {
        return Ok(None);
    };
    let email = compose(conn, emails, refund.order_id, |composer, details| {
        composer.refund_done(&RefundDone {
            to: recipient(details),
            order_number: details.order.number.to_string(),
            amount: refund.amount,
            paid_twice: reason == RefundReason::PaidTwice,
        })
    })
    .await?;
    let key = refund_done_key(refund.id);
    Ok(notify::enqueue(conn, clock, &email, Some(&key)).await?)
}

/// Queues the pickup reminder of every paid or confirmed order whose reminder is due
/// ([`reminder_due`]) and whose pickup has not started, once per order. Each order is
/// checked again under its bake day lock in the transaction that queues its reminder.
/// Returns the orders queued now. An order whose email cannot be composed is logged and
/// skipped.
///
/// # Errors
/// [`EmailError`] when the database fails, or [`EmailError::CompanyIncomplete`].
pub async fn enqueue_due_reminders(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
) -> Result<Vec<OrderId>, EmailError> {
    let now = clock.now();
    let until = now.checked_add(REMINDER_HORIZON).unwrap_or(now);
    let candidates: Vec<OrderId> = orders::awaiting_pickup(conn, now, until)
        .await?
        .into_iter()
        .filter(|(_, starts)| now >= reminder_due(*starts, emails.reminder_at))
        .map(|(order, _)| order)
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<String> = candidates.iter().copied().map(reminder_key).collect();
    let queued = notify::queued_keys(conn, &keys).await?;
    let company = company(conn).await?;
    let composer = Composer::new(&emails.i18n, &company);
    let mut done = Vec::new();
    for (order, key) in candidates.into_iter().zip(keys) {
        if queued.contains(&key) {
            continue;
        }
        let mut tx = conn.begin().await.map_err(orders::Error::from)?;
        let starts = orders::lock_awaiting_pickup(&mut tx, order).await?;
        let now = clock.now();
        let still_due = starts
            .is_some_and(|starts| now < starts && now >= reminder_due(starts, emails.reminder_at));
        if !still_due {
            continue;
        }
        let details = match orders::details(&mut tx, order).await {
            Ok(details) => details,
            Err(orders::Error::Db(error)) => return Err(orders::Error::Db(error).into()),
            Err(error) => {
                tracing::error!(order = order.get(), %error, "cannot read the order for its reminder");
                continue;
            }
        };
        let email = composer.pickup_reminder(&PickupReminder {
            to: recipient(&details),
            order_number: details.order.number.to_string(),
            pickup: pickup(&details),
            items: details
                .order
                .lines
                .iter()
                .zip(&details.products)
                .map(|(line, product)| Item {
                    qty: line.qty,
                    product: product.clone(),
                })
                .collect(),
        });
        match email {
            Ok(email) => {
                let queued = notify::enqueue(&mut tx, clock, &email, Some(&key)).await?;
                tx.commit().await.map_err(orders::Error::from)?;
                if queued.is_some() {
                    done.push(order);
                }
            }
            Err(error) => {
                tracing::error!(order = order.get(), %error, "cannot compose the pickup reminder");
            }
        }
    }
    Ok(done)
}
