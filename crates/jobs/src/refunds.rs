//! Sends refunds that were asked for but never sent, such as after a restart in the middle
//! of a sick-day cancel, and retries refunds after a temporary provider error (F2, F6,
//! ADR 0028).

use domain::{Clock, PaymentProvider, RefundId};
use orders::RefundState;
use sqlx::PgConnection;

use crate::order_emails::{OrderEmails, RefundDoneEmail};

/// Refunds sent per tick at most; the rest wait for the next minute.
pub const REFUND_BATCH: i64 = 20;

/// What one tick did with refunds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefundReport {
    pub done: Vec<RefundId>,
    pub failed: Vec<RefundId>,
}

/// Sends every refund [`orders::resumable`] lists, through [`orders::resume`], so a refund
/// a live request is sending is skipped. A refund of a refund due payment that becomes done
/// queues its email to the customer in the same transaction.
///
/// # Errors
/// [`orders::Error`] when the database fails; provider errors are kept on the refund.
pub async fn tick(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    provider: &dyn PaymentProvider,
    emails: &OrderEmails,
) -> Result<RefundReport, orders::Error> {
    let due = orders::resumable(conn, clock.now(), REFUND_BATCH).await?;
    let after = RefundDoneEmail { clock, emails };
    let mut report = RefundReport::default();
    for refund in due {
        let description = emails.refund_description(refund.order_number);
        match orders::resume(conn, provider, clock, refund.id, &description, &after).await? {
            Some(sent) if sent.state == RefundState::Done => report.done.push(sent.id),
            Some(sent) => {
                tracing::warn!(refund = sent.id.get(), error = ?sent.last_error, "refund not sent");
                report.failed.push(sent.id);
            }
            None => {}
        }
    }
    Ok(report)
}
