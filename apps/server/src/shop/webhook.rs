use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::{OrderId, PaymentError, PaymentStatus, ProviderPaymentId};
use jobs::order_emails;
use notify::RefundDueNotice;
use orders::{Error as OrderError, OrderStatus, PaidOutcome, PaymentReceived};
use sqlx::{Acquire, PgConnection};

use crate::backoffice::orders::{order_path, reason_message};
use crate::state::AppState;

/// What a payment report led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    Paid,
    AlreadyPaid,
    /// Recorded, but the money must go back (ADR 0012).
    RefundDue,
    /// A status other than paid was recorded or was already known.
    Status(PaymentStatus),
    /// Nothing to do: we or the provider do not know the payment or its order.
    Ignored,
}

/// Mollie should try again later.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct TryAgain(pub(super) String);

/// Fetches a payment we started from the provider and records what it says (F5). A payment
/// id that is not in our records is ignored without asking the provider: checkout records
/// the payment before it hands out the pay link, so nobody can have paid it. Never acts on
/// anything but the provider's own answer. Safe to repeat: a known report changes nothing.
///
/// # Errors
/// [`TryAgain`] when the provider or the database is unavailable.
pub async fn settle(state: &AppState, id: &ProviderPaymentId) -> Result<Settled, TryAgain> {
    let known = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| TryAgain(err.to_string()))?;
        orders::payment_order(&mut conn, id.as_str())
            .await
            .map_err(|err| TryAgain(err.to_string()))?
    };
    if known.is_none() {
        return Ok(Settled::Ignored);
    }
    let payment = match state.payments.get_payment(id).await {
        Ok(payment) => payment,
        Err(PaymentError::NotFound) => {
            tracing::warn!(payment = %id, "webhook for a payment the provider does not know");
            return Ok(Settled::Ignored);
        }
        Err(err) => return Err(TryAgain(err.to_string())),
    };
    let Some(order) = payment.order else {
        tracing::warn!(payment = %id, "payment without an order id in its metadata");
        return Ok(Settled::Ignored);
    };
    let mut conn = state
        .pool
        .acquire()
        .await
        .map_err(|err| TryAgain(err.to_string()))?;
    let clock = state.clock.as_ref();
    if payment.status == PaymentStatus::Paid {
        let received = PaymentReceived {
            reference: id.as_str().to_owned(),
            amount: payment.amount,
        };
        return paid(state, &mut conn, id, order, &received).await;
    }
    match orders::record_payment_status(
        &mut conn,
        clock,
        order,
        id.as_str(),
        payment.amount,
        payment.status,
    )
    .await
    {
        Ok(_) => Ok(Settled::Status(payment.status)),
        Err(err) => order_failure(err, id, order),
    }
}

fn order_failure(
    err: OrderError,
    id: &ProviderPaymentId,
    order: OrderId,
) -> Result<Settled, TryAgain> {
    match err {
        OrderError::NotFound => {
            tracing::warn!(payment = %id, order = order.get(), "payment for an unknown order");
            Ok(Settled::Ignored)
        }
        OrderError::PaymentOfOtherOrder => {
            tracing::error!(payment = %id, order = order.get(), "payment recorded for another order");
            Ok(Settled::Ignored)
        }
        err => Err(TryAgain(err.to_string())),
    }
}

/// Marks the order paid and queues its confirmation in one transaction (ADR 0022), or,
/// for a payment that came in for a cancelled order, the cancellation with its refund.
/// The email is queued in a savepoint: when that fails, it is logged and rolled back on
/// its own, and the payment is recorded anyway.
async fn paid(
    state: &AppState,
    conn: &mut PgConnection,
    id: &ProviderPaymentId,
    order: OrderId,
    received: &PaymentReceived,
) -> Result<Settled, TryAgain> {
    let clock = state.clock.as_ref();
    let emails = state.order_emails.as_ref();
    let mut tx = conn
        .begin()
        .await
        .map_err(|err| TryAgain(err.to_string()))?;
    let outcome = match orders::mark_paid(&mut tx, clock, order, received).await {
        Ok(outcome) => outcome,
        Err(err) => return order_failure(err, id, order),
    };
    let paid_day = match &outcome {
        PaidOutcome::Paid { order, .. } => Some(order.bake_day_id),
        _ => None,
    };
    let mut email_tx = tx.begin().await.map_err(|err| TryAgain(err.to_string()))?;
    let mut notice = None;
    let (settled, email) = match outcome {
        PaidOutcome::Paid { saved, .. } => (
            Settled::Paid,
            Some(
                order_emails::enqueue_confirmation(
                    &mut email_tx,
                    clock,
                    emails,
                    order,
                    saved.as_ref(),
                )
                .await,
            ),
        ),
        PaidOutcome::AlreadyPaid(_) => (Settled::AlreadyPaid, None),
        PaidOutcome::RefundDue {
            order: refused,
            payment,
            reason,
            repeated,
        } => {
            tracing::warn!(
                payment = %id,
                order = order.get(),
                reason = reason.as_str(),
                "payment recorded, refund due"
            );
            if !repeated {
                notice = Some(RefundDueNotice {
                    to: String::new(),
                    order_number: refused.number.to_string(),
                    amount: payment.amount,
                    reason: reason_message(reason).to_owned(),
                    order_url: format!("{}{}", state.config.public_url, order_path(refused.id)),
                });
            }
            let cancelled = matches!(
                refused.status,
                OrderStatus::Cancelled | OrderStatus::Refunded
            );
            let email = if cancelled && !repeated {
                Some(
                    order_emails::enqueue_refund_notice(&mut email_tx, clock, emails, &payment)
                        .await,
                )
            } else {
                None
            };
            (Settled::RefundDue, email)
        }
    };
    if let Some(Err(error)) = email {
        tracing::error!(payment = %id, order = order.get(), %error, "payment recorded without its email");
        email_tx
            .rollback()
            .await
            .map_err(|err| TryAgain(err.to_string()))?;
    } else {
        email_tx
            .commit()
            .await
            .map_err(|err| TryAgain(err.to_string()))?;
    }
    if let Some(notice) = notice {
        tell_the_bakery(state, &mut tx, notice, id).await?;
    }
    tx.commit().await.map_err(|err| TryAgain(err.to_string()))?;
    if let Some(day) = paid_day
        && let Err(error) = orders::observe_stock(conn, clock, day).await
    {
        tracing::warn!(%error, "cannot record sold-out time");
    }
    Ok(settled)
}

/// Queues the notice of a payment that has to go back to the bakery's contact address,
/// once per payment, in a savepoint of `tx`: when it fails, it is logged and the payment is
/// recorded anyway.
async fn tell_the_bakery(
    state: &AppState,
    tx: &mut PgConnection,
    notice: RefundDueNotice,
    id: &ProviderPaymentId,
) -> Result<(), TryAgain> {
    let Some(to) = state.config.contact_email.clone() else {
        tracing::warn!(payment = %id, "refund due, but BAKERY_CONTACT_EMAIL is not set");
        return Ok(());
    };
    let notice = RefundDueNotice { to, ..notice };
    let mut notice_tx = tx.begin().await.map_err(|err| TryAgain(err.to_string()))?;
    let key = format!("refund-due-staff:{id}");
    match notify::staff::queue_refund_due(
        &mut notice_tx,
        &state.staff_i18n,
        state.clock.as_ref(),
        &notice,
        &key,
    )
    .await
    {
        Ok(()) => notice_tx.commit().await,
        Err(error) => {
            tracing::error!(payment = %id, %error, "refund due without its notice to the bakery");
            notice_tx.rollback().await
        }
    }
    .map_err(|err| TryAgain(err.to_string()))
}

/// `POST /webhooks/mollie`. 400 for a body without a valid payment id; 503 when Mollie
/// or the database cannot be reached, so Mollie retries; 200 otherwise.
pub async fn mollie(State(state): State<AppState>, body: Bytes) -> Response {
    let id = match payments::parse_webhook_body(&body) {
        Ok(id) => id,
        Err(err) => {
            tracing::warn!(error = %err, "malformed Mollie webhook");
            return StatusCode::BAD_REQUEST.into_response();
        }
    };
    match settle(&state, &id).await {
        Ok(settled) => {
            tracing::info!(payment = %id, ?settled, "Mollie webhook");
            StatusCode::OK.into_response()
        }
        Err(err) => {
            tracing::warn!(payment = %id, error = %err, "Mollie webhook, try again later");
            let count = async {
                let mut conn = state.pool.acquire().await?;
                orders::count_failed_webhook(&mut conn, state.clock.as_ref(), &id).await
            };
            if !matches!(
                tokio::time::timeout(std::time::Duration::from_secs(1), count).await,
                Ok(Ok(()))
            ) {
                tracing::warn!("could not count failed webhook");
            }
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
    }
}
