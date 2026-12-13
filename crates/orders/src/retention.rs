//! Online orders that were never paid (F12, ADR 0031). They carry no bookkeeping duty, so
//! once their hold ran out more than [`domain::retention::UNPAID_ORDER`] ago their name,
//! phone number and marketing wish are blanked the way an erase does. The rows stay: their
//! numbers, lines, payment attempts and audit entries keep pointing at them, and a payment
//! that still completes can be refunded. An order with a paid or authorised payment, a
//! refund due, or a donation is never touched.

use db::time::to_micros;
use domain::CustomerId;
use jiff::Timestamp;
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::audit::{self, Actor, Entry};
use crate::privacy::{self, ERASED_NAME, Erase};

const ACTOR: Actor = Actor::System("retention");

/// Customers whose every order was never paid and ran out of its hold at or before
/// `cutoff`, who are not signed in, hold no unexpired sign-in link (also a just used one),
/// get no drop alerts and are not business customers. At most `limit`, oldest first.
///
/// # Errors
/// [`Error::Db`].
pub async fn unpaid_only_customers(
    conn: &mut PgConnection,
    cutoff: Timestamp,
    now: Timestamp,
    limit: i64,
) -> Result<Vec<CustomerId>, Error> {
    qualifying(conn, cutoff, now, limit, None).await
}

async fn qualifying(
    conn: &mut PgConnection,
    cutoff: Timestamp,
    now: Timestamp,
    limit: i64,
    only: Option<CustomerId>,
) -> Result<Vec<CustomerId>, Error> {
    Ok(sqlx::query_scalar!(
        r#"SELECT c.id FROM customer c
        WHERE c.erased_at IS NULL
            AND ($3::bigint IS NULL OR c.id = $3)
            AND EXISTS (SELECT 1 FROM "order" o WHERE o.customer_id = c.id)
            AND NOT EXISTS (
                SELECT 1 FROM "order" o
                WHERE o.customer_id = c.id AND NOT (
                    o.payment_mode = 'online' AND o.status = 'cancelled'
                    AND o.paid_at IS NULL AND o.manual_invoice_id IS NULL
                    AND o.hold_expires_at
                        <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
                    AND NOT EXISTS (SELECT 1 FROM payment p WHERE p.order_id = o.id
                        AND (p.status IN ('paid', 'authorized') OR p.refund_due))
                    AND NOT EXISTS (SELECT 1 FROM donation_allocation a
                        WHERE a.order_id = o.id)
                )
            )
            AND NOT EXISTS (SELECT 1 FROM customer_login l WHERE l.customer_id = c.id)
            AND NOT EXISTS (SELECT 1 FROM customer_login_link k WHERE k.customer_id = c.id
                AND k.expires_at > timestamptz 'epoch' + $4::bigint * interval '1 microsecond')
            AND NOT EXISTS (SELECT 1 FROM business_account b WHERE b.customer_id = c.id)
            AND NOT EXISTS (SELECT 1 FROM audit_log a WHERE a.entity = 'business_account'
                AND (a.after ->> 'customer_id')::bigint = c.id)
            AND NOT EXISTS (SELECT 1 FROM subscriber s WHERE lower(s.email) = lower(c.email)
                AND s.confirmed_at IS NOT NULL AND s.unsubscribed_at IS NULL)
            AND NOT EXISTS (SELECT 1 FROM waitlist w WHERE lower(w.email) = lower(c.email))
        ORDER BY c.id
        LIMIT $2"#,
        to_micros(cutoff),
        limit,
        only.map(CustomerId::get),
        to_micros(now),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(CustomerId::new)
    .collect())
}

/// Erases a customer found by [`unpaid_only_customers`], with the job as the actor.
/// `false` when the customer changed meanwhile (a new order, a sign-in, an erase) and no
/// longer qualifies.
///
/// # Errors
/// [`Error::Db`].
pub async fn erase_unpaid_only(
    conn: &mut PgConnection,
    customer: CustomerId,
    cutoff: Timestamp,
    now: Timestamp,
) -> Result<bool, Error> {
    let mut tx = conn.begin().await?;
    sqlx::query!(
        "SELECT id FROM customer WHERE id = $1 FOR UPDATE",
        customer.get()
    )
    .fetch_optional(&mut *tx)
    .await?;
    // Payment writers lock the order, not the customer: with the orders locked, a payment
    // that came in meanwhile is seen by the check below.
    sqlx::query!(
        r#"SELECT id FROM "order" WHERE customer_id = $1 ORDER BY id FOR UPDATE"#,
        customer.get()
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
        r#"SELECT a.id FROM donation_allocation a JOIN "order" o ON o.id = a.order_id
        WHERE o.customer_id = $1 ORDER BY a.id FOR UPDATE OF a"#,
        customer.get(),
    )
    .fetch_all(&mut *tx)
    .await?;
    if qualifying(&mut tx, cutoff, now, 1, Some(customer))
        .await?
        .is_empty()
    {
        return Ok(false);
    }
    match privacy::erase(&mut tx, customer, ACTOR, now).await {
        Ok(Erase::Erased { .. }) => {
            tx.commit().await?;
            Ok(true)
        }
        Ok(Erase::OpenOrders | Erase::Business) | Err(Error::NotFound) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Blanks the name, phone number, note and marketing wish of at most `limit` orders that
/// were never paid and ran out of their hold at or before `cutoff`, gives them a new status
/// link, and writes an audit entry for each. Returns how many. Safe to repeat.
///
/// # Errors
/// [`Error::Db`].
pub async fn blank_unpaid_orders(
    conn: &mut PgConnection,
    cutoff: Timestamp,
    now: Timestamp,
    limit: i64,
) -> Result<u64, Error> {
    let mut tx = conn.begin().await?;
    let candidates = sqlx::query_scalar!(
        r#"SELECT o.id FROM "order" o
        WHERE o.payment_mode = 'online' AND o.status = 'cancelled'
            AND o.paid_at IS NULL AND o.manual_invoice_id IS NULL
            AND o.hold_expires_at
                <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND (o.customer_name <> $3 OR o.customer_phone IS NOT NULL
                OR o.marketing_opt_in OR o.note IS NOT NULL)
            AND NOT EXISTS (SELECT 1 FROM payment p WHERE p.order_id = o.id
                AND (p.status IN ('paid', 'authorized') OR p.refund_due))
            AND NOT EXISTS (SELECT 1 FROM donation_allocation a WHERE a.order_id = o.id)
        ORDER BY o.id
        LIMIT $2
        FOR UPDATE OF o SKIP LOCKED"#,
        to_micros(cutoff),
        limit,
        ERASED_NAME,
    )
    .fetch_all(&mut *tx)
    .await?;
    // Payment writers hold the order lock, so any payment for these orders is committed
    // by now; the select above may not have seen it, this new statement does.
    let ids = sqlx::query_scalar!(
        r#"UPDATE "order" o SET customer_name = $2, customer_phone = NULL,
            marketing_opt_in = false, note = NULL,
            status_token = gen_random_uuid()
        WHERE o.id = ANY($1)
            AND NOT EXISTS (SELECT 1 FROM payment p WHERE p.order_id = o.id
                AND (p.status IN ('paid', 'authorized') OR p.refund_due))
            AND NOT EXISTS (SELECT 1 FROM donation_allocation a WHERE a.order_id = o.id)
        RETURNING o.id"#,
        &candidates,
        ERASED_NAME,
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM order_hold_client WHERE order_id = ANY($1)",
        &ids
    )
    .execute(&mut *tx)
    .await?;
    for &id in &ids {
        audit::record(
            &mut tx,
            &Entry {
                entity: "order",
                entity_id: id,
                action: "unpaid_blanked",
                before: None,
                after: None,
                actor: ACTOR,
                at: now,
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(u64::try_from(ids.len()).unwrap_or(u64::MAX))
}
