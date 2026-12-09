//! Sends refunds that were asked for but never sent, such as after a restart in the middle
//! of a sick-day cancel, and retries refunds after a temporary provider error (F2, F6,
//! ADR 0028).

use std::time::Duration;

use domain::{
    Clock, CreatedPayment, CreatedRefund, FeeCursor, FeePage, NewPayment, PaymentError,
    PaymentProvider, PaymentSnapshot, ProviderFuture, ProviderPaymentId, RefundId, RefundRequest,
};
use orders::RefundState;
use sqlx::PgConnection;
use tokio::time::Instant;

use crate::order_emails::{OrderEmails, RefundDoneEmail};

/// Refunds sent per tick at most; the rest wait for the next minute.
pub const REFUND_BATCH: i64 = 20;

/// The refund step of one tick ends after this much time, also in the middle of a provider
/// call, so slow provider answers cannot keep a tick, and its connection, busy past the
/// next one. A call cut off fails as temporary: the retry reads the payment first.
pub const REFUND_BUDGET: Duration = Duration::from_secs(30);

/// What one tick did with refunds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefundReport {
    pub done: Vec<RefundId>,
    pub failed: Vec<RefundId>,
}

/// Sends every refund [`orders::resumable`] lists, through [`orders::resume`], so a refund
/// a live request is sending is skipped. A refund of a refund due payment that becomes done
/// queues its email to the customer in the same transaction. Ends after [`REFUND_BUDGET`]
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
    let provider = Deadline {
        inner: provider,
        deadline: Instant::now() + REFUND_BUDGET,
    };
    for refund in due {
        if Instant::now() >= provider.deadline {
            break;
        }
        let description = emails.refund_description(refund.order_number);
        match orders::resume(conn, &provider, clock, refund.id, &description, &after).await {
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

/// A [`PaymentProvider`] that gives up at `deadline` with [`PaymentError::Unavailable`].
struct Deadline<'a> {
    inner: &'a dyn PaymentProvider,
    deadline: Instant,
}

impl Deadline<'_> {
    fn bound<'a, T: Send + 'a>(&self, call: ProviderFuture<'a, T>) -> ProviderFuture<'a, T> {
        let deadline = self.deadline;
        Box::pin(async move {
            tokio::time::timeout_at(deadline, call)
                .await
                .unwrap_or_else(|_| {
                    Err(PaymentError::Unavailable(
                        "no answer within the tick's refund budget".to_owned(),
                    ))
                })
        })
    }
}

impl PaymentProvider for Deadline<'_> {
    fn create_payment<'a>(&'a self, request: &'a NewPayment) -> ProviderFuture<'a, CreatedPayment> {
        self.bound(self.inner.create_payment(request))
    }

    fn get_payment<'a>(&'a self, id: &'a ProviderPaymentId) -> ProviderFuture<'a, PaymentSnapshot> {
        self.bound(self.inner.get_payment(id))
    }

    fn refund<'a>(&'a self, request: &'a RefundRequest) -> ProviderFuture<'a, CreatedRefund> {
        self.bound(self.inner.refund(request))
    }

    fn list_payment_fees<'a>(
        &'a self,
        cursor: Option<&'a FeeCursor>,
    ) -> ProviderFuture<'a, FeePage> {
        self.bound(self.inner.list_payment_fees(cursor))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    struct Silent;

    impl PaymentProvider for Silent {
        fn create_payment<'a>(&'a self, _: &'a NewPayment) -> ProviderFuture<'a, CreatedPayment> {
            Box::pin(std::future::pending())
        }

        fn get_payment<'a>(
            &'a self,
            _: &'a ProviderPaymentId,
        ) -> ProviderFuture<'a, PaymentSnapshot> {
            Box::pin(std::future::pending())
        }

        fn refund<'a>(&'a self, _: &'a RefundRequest) -> ProviderFuture<'a, CreatedRefund> {
            Box::pin(std::future::pending())
        }

        fn list_payment_fees<'a>(
            &'a self,
            _: Option<&'a FeeCursor>,
        ) -> ProviderFuture<'a, FeePage> {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test]
    async fn a_provider_that_stops_answering_is_temporary_at_the_deadline() {
        let provider = Deadline {
            inner: &Silent,
            deadline: Instant::now() + Duration::from_millis(20),
        };
        let id = ProviderPaymentId::new("tr_1").unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), provider.get_payment(&id))
            .await
            .expect("the deadline ends the call");
        assert!(
            result.as_ref().is_err_and(PaymentError::is_temporary),
            "{result:?}"
        );
    }
}
