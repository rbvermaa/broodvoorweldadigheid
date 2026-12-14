use crate::{Error, OPEN_GRACE};
use db::time::{to_epoch_days, to_micros};
use domain::{Clock, OrderId, ProviderPaymentId};
use sqlx::PgConnection;

/// # Errors
/// Returns a database error if the daily total cannot be updated.
pub async fn count_failed_webhook(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    payment: &ProviderPaymentId,
) -> Result<(), Error> {
    sqlx::query!(
        "INSERT INTO webhook_failures (bakery_date, failures)
         SELECT date 'epoch' + $1::integer, 1
         WHERE EXISTS (SELECT 1 FROM payment WHERE provider_payment_id = $2)
         ON CONFLICT (bakery_date) DO UPDATE SET failures = webhook_failures.failures + 1",
        to_epoch_days(clock.now_in_bakery().date()),
        payment.as_str()
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// # Errors
/// Returns a database error if the daily total cannot be read.
pub async fn failed_webhooks_yesterday(
    conn: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<i64, Error> {
    Ok(sqlx::query_scalar!(
        "SELECT failures FROM webhook_failures WHERE bakery_date = date 'epoch' + $1::integer - 1",
        to_epoch_days(clock.now_in_bakery().date())
    )
    .fetch_optional(conn)
    .await?
    .unwrap_or_default())
}

/// # Errors
/// Returns a database error if stalled checkouts cannot be read.
pub async fn stalled_checkouts(
    conn: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<Vec<OrderId>, Error> {
    let now = clock.now();
    Ok(sqlx::query_scalar!(
        r#"SELECT o.id FROM "order" o
        WHERE o.status = 'pending_payment' AND o.channel = 'web' AND o.payment_mode = 'online'
          AND o.created_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
          AND o.hold_expires_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
          AND NOT EXISTS (SELECT 1 FROM payment p WHERE p.order_id = o.id)
        ORDER BY o.id"#,
        to_micros(now - OPEN_GRACE),
        to_micros(now)
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(OrderId::new)
    .collect())
}

pub async fn unresolved_payments(
    conn: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<Vec<OrderId>, Error> {
    Ok(sqlx::query_scalar!(
        "SELECT DISTINCT order_id FROM payment
         WHERE status IN ('open', 'pending', 'authorized')
           AND received_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
         ORDER BY order_id",
        to_micros(clock.now() - OPEN_GRACE)
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(OrderId::new)
    .collect())
}

pub async fn claim_payment_checks(
    conn: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<Vec<String>, Error> {
    Ok(sqlx::query_scalar!(
        r#"WITH instant AS (
            SELECT timestamptz 'epoch' + $1::bigint * interval '1 microsecond' AS at
        ), due AS (
            SELECT p.id, CASE
                WHEN o.hold_expires_at > i.at AND o.hold_expires_at <= i.at + interval '2 minutes'
                    THEN i.at + interval '15 seconds'
                WHEN o.hold_expires_at > i.at THEN i.at + interval '1 minute'
                WHEN p.received_at > i.at - interval '1 day' THEN i.at + interval '15 minutes'
                ELSE i.at + interval '1 day'
            END AS next_at
            FROM payment p JOIN "order" o ON o.id = p.order_id CROSS JOIN instant i
            WHERE p.status IN ('open', 'pending', 'authorized')
              AND (p.recheck_at IS NULL OR p.recheck_at <= i.at)
            ORDER BY (o.hold_expires_at > i.at) DESC, p.recheck_at NULLS FIRST, p.id
            LIMIT 8 FOR UPDATE OF p SKIP LOCKED
        )
        UPDATE payment p SET recheck_at = due.next_at FROM due WHERE p.id = due.id
        RETURNING p.provider_payment_id"#,
        to_micros(clock.now())
    )
    .fetch_all(conn)
    .await?)
}
