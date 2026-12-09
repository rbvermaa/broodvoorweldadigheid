//! Sends refunds that were asked for but never sent, such as after a restart in the middle
//! of a sick-day cancel, and retries refunds after a temporary provider error (F2, F6,
//! ADR 0028).

use std::time::Duration;

use domain::{Clock, PaymentProvider, RefundId};
use orders::RefundState;
use sqlx::PgConnection;

use crate::order_emails::{OrderEmails, RefundDoneEmail};

/// Refunds sent per tick at most; the rest wait for the next minute.
pub const REFUND_BATCH: i64 = 20;

/// No new refund is started after this much time in one tick, so slow provider answers
/// cannot keep a tick, and its connection, busy past the next one.
pub const REFUND_BUDGET: Duration = Duration::from_secs(30);

/// What one tick did with refunds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefundReport {
    pub done: Vec<RefundId>,
    pub failed: Vec<RefundId>,
}

/// Sends every refund [`orders::resumable`] lists, through [`orders::resume`], so a refund
/// a live request is sending is skipped. A refund of a refund due payment that becomes done
/// queues its email to the customer in the same transaction. Stops after [`REFUND_BUDGET`]
/// and at the first temporary provider error: the provider is down, and each call waits for
/// its timeout. A refund the database refuses is logged and the rest are still sent.
///
/// # Errors
/// The first [`orders::Error`] from the database; provider errors are kept on the refund.
pub async fn tick(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    provider: &dyn PaymentProvider,
    emails: &OrderEmails,
) -> Result<RefundReport, orders::Error> {
    let due = orders::resumable(conn, clock.now(), REFUND_BATCH).await?;
    let after = RefundDoneEmail { clock, emails };
    let mut report = RefundReport::default();
    let mut first_error = None;
    let deadline = tokio::time::Instant::now() + REFUND_BUDGET;
    for refund in due {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        let description = emails.refund_description(refund.order_number);
        match orders::resume(conn, provider, clock, refund.id, &description, &after).await {
            Ok(Some(sent)) if sent.state == RefundState::Done => report.done.push(sent.id),
            Ok(Some(sent)) => {
                tracing::warn!(refund = sent.id.get(), error = ?sent.last_error, "refund not sent");
                report.failed.push(sent.id);
                if sent.retry_at.is_some() {
                    break;
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(refund = refund.id.get(), %error, "refund not sent");
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(report),
    }
}
