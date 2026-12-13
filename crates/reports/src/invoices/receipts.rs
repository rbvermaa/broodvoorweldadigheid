use db::audit::{self, Actor, Entry};
use db::time::{from_epoch_days, to_epoch_days, to_micros};
use domain::{Clock, CustomerId, Money, OrderId};
use jiff::civil::Date;
use orders::OrderNumber;
use sqlx::{Acquire, PgConnection};

use crate::Error;

pub struct CharityOrder {
    pub id: OrderId,
    pub number: OrderNumber,
    pub charity: String,
    pub amount: Money,
    pub invoice: Option<i64>,
    pub paid_on: Option<Date>,
    pub refunded: bool,
}

/// # Errors
/// Returns an error if the orders cannot be read.
pub async fn charity_orders(
    conn: &mut PgConnection,
    customer: CustomerId,
) -> Result<Vec<CharityOrder>, Error> {
    sqlx::query!(
        r#"SELECT o.id, o.number_year, o.number_seq, c.name, o.total_cents,
            o.manual_invoice_id, (r.paid_on - date 'epoch') AS "paid_day?",
            (f.order_id IS NOT NULL) AS "refunded!"
        FROM "order" o
        JOIN bake_day d ON d.id = o.bake_day_id
        JOIN charity c ON c.id = d.charity_id
        LEFT JOIN charity_invoice_receipt r ON r.invoice_id = o.manual_invoice_id
        LEFT JOIN charity_invoice_refund f ON f.order_id = o.id
        WHERE o.customer_id = $1 AND o.payment_mode = 'on_account'
            AND o.status IN ('confirmed', 'picked_up')
        ORDER BY o.id DESC"#,
        customer.get()
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| {
        Ok(CharityOrder {
            id: OrderId::new(r.id),
            number: OrderNumber {
                year: r.number_year,
                seq: r.number_seq,
            },
            charity: r.name,
            amount: Money::from_cents(r.total_cents),
            invoice: r.manual_invoice_id,
            paid_on: r.paid_day.map(from_epoch_days).transpose()?,
            refunded: r.refunded,
        })
    })
    .collect()
}

pub struct Receipt {
    pub customer: CustomerId,
    pub invoice: i64,
    pub paid_on: Date,
    pub amount: Money,
}

/// Records full payment and returns the charity orders whose confirmations need refreshing
/// (F9, F11a, F11b).
///
/// # Errors
/// Rejects duplicate, partial, future or unrelated receipts.
pub async fn receive(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    actor: Actor,
    receipt: &Receipt,
) -> Result<Vec<OrderId>, Error> {
    let now = clock.now();
    if receipt.paid_on > crate::period::local_date(now) || receipt.amount <= Money::ZERO {
        return Err(Error::Invalid("receipt"));
    }
    let mut tx = conn.begin().await?;
    let orders = sqlx::query_scalar!(
        r#"SELECT o.id FROM "order" o JOIN bake_day d ON d.id = o.bake_day_id
        WHERE o.manual_invoice_id = $1 AND o.customer_id = $2 AND d.charity_id IS NOT NULL
        ORDER BY o.id FOR UPDATE OF o"#,
        receipt.invoice,
        receipt.customer.get()
    )
    .fetch_all(&mut *tx)
    .await?;
    if orders.is_empty() {
        return Err(Error::Invalid("receipt"));
    }
    let inserted = sqlx::query!(
        "INSERT INTO charity_invoice_receipt (invoice_id, paid_on, amount_cents, recorded_at, recorded_by)
        SELECT id, date 'epoch' + $3::integer, total_cents,
            timestamptz 'epoch' + $4::bigint * interval '1 microsecond', $5
        FROM manual_invoice WHERE id = $1 AND customer_id = $2 AND total_cents = $6
        ON CONFLICT (invoice_id) DO NOTHING",
        receipt.invoice, receipt.customer.get(), to_epoch_days(receipt.paid_on),
        to_micros(now), actor.to_db(), receipt.amount.cents(),
    )
    .execute(&mut *tx).await?;
    if inserted.rows_affected() != 1 {
        return Err(Error::Invalid("receipt"));
    }
    let allocated = sqlx::query!(
        r#"INSERT INTO donation_allocation (order_id, charity_id, amount_cents, status, created_at)
        SELECT o.id, d.charity_id, o.total_cents, 'earmarked',
            timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        FROM "order" o JOIN bake_day d ON d.id = o.bake_day_id
        WHERE o.id = ANY($1) AND d.charity_id IS NOT NULL"#,
        &orders,
        to_micros(now)
    )
    .execute(&mut *tx)
    .await?;
    if allocated.rows_affected() != orders.len() as u64 {
        return Err(Error::Invalid("receipt"));
    }
    audit::record(
        &mut tx,
        &Entry {
            entity: "manual_invoice",
            entity_id: receipt.invoice,
            action: "payment_received",
            before: None,
            after: Some(serde_json::json!({
                "paid_on": receipt.paid_on.to_string(),
                "amount_cents": receipt.amount.cents(),
                "charity_orders": orders,
            })),
            actor,
            at: now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(orders.into_iter().map(OrderId::new).collect())
}

/// Records the full refund of one invoiced charity order paid by bank transfer.
///
/// # Errors
/// Rejects duplicate refunds and unpaid or unrelated orders.
pub async fn record_refund(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    actor: Actor,
    customer: CustomerId,
    order: OrderId,
) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    sqlx::query_scalar!(
        r#"SELECT d.status FROM bake_day d JOIN "order" o ON o.bake_day_id = d.id
        WHERE o.id = $1 FOR SHARE OF d"#,
        order.get(),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let now = clock.now();
    let refund = sqlx::query!(
        r#"INSERT INTO charity_invoice_refund (order_id, invoice_id, amount_cents, recorded_at, recorded_by)
        SELECT o.id, r.invoice_id, o.total_cents,
            timestamptz 'epoch' + $3::bigint * interval '1 microsecond', $4
        FROM "order" o JOIN charity_invoice_receipt r ON r.invoice_id = o.manual_invoice_id
        JOIN donation_allocation a ON a.order_id = o.id
        WHERE o.id = $1 AND o.customer_id = $2 AND o.total_cents > 0
        FOR UPDATE OF o
        ON CONFLICT (order_id) DO NOTHING RETURNING amount_cents, invoice_id"#,
        order.get(), customer.get(), to_micros(now), actor.to_db()
    )
    .fetch_optional(&mut *tx).await?.ok_or(Error::Invalid("invoice refund"))?;
    audit::record(
        &mut tx,
        &Entry {
            entity: "order",
            entity_id: order.get(),
            action: "invoice_refund",
            before: None,
            after: Some(serde_json::json!({
                "manual_invoice_id": refund.invoice_id, "amount_cents": refund.amount_cents,
            })),
            actor,
            at: now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
