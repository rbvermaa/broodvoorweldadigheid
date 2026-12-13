use domain::{BakeDayId, Clock, Money};
use orders::CheckoutMetrics;
use sqlx::{Acquire, PgConnection};

use crate::{Error, average_paid, facts};

#[derive(Debug)]
pub struct Metrics {
    pub checkout: CheckoutMetrics,
    pub returning: i64,
    pub identified: i64,
    pub interventions: i64,
    pub saved: i64,
    pub net: Money,
    pub refunds: Money,
}

/// # Errors
/// Database, payment or arithmetic errors reading a drop.
pub async fn metrics(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
) -> Result<Metrics, Error> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let checkout = orders::checkout_metrics(&mut tx, clock, id).await?;
    let orders = facts::orders(&mut tx, facts::Selection::Drop(id)).await?;
    let money = average_paid::drop_money(&orders, None)?;
    let row = sqlx::query!(
        r#"WITH buyers AS (
            SELECT DISTINCT c.id, d.date
            FROM "order" o JOIN customer c ON c.id = o.customer_id
            JOIN bake_day d ON d.id = o.bake_day_id
            WHERE o.bake_day_id = $1 AND c.erased_at IS NULL
              AND o.status IN ('paid', 'confirmed', 'picked_up')
        )
        SELECT count(*) AS "identified!",
            count(*) FILTER (WHERE EXISTS (
                SELECT 1 FROM "order" older JOIN bake_day d ON d.id = older.bake_day_id
                WHERE older.customer_id = buyers.id AND d.date < buyers.date
                    AND older.status IN ('paid', 'confirmed', 'picked_up')
            )) AS "returning_buyers!",
            (SELECT count(*) FROM "order" o WHERE o.bake_day_id = $1 AND o.donation_saved
                AND o.paid_at IS NOT NULL) AS "saved!",
            (SELECT count(*) FROM audit_log l JOIN "order" o ON o.id = l.entity_id
                WHERE o.bake_day_id = $1 AND l.entity = 'order' AND l.actor LIKE 'staff:%'
                    AND l.action IN ('created', 'pickup_moved', 'picked_up_undone', 'cancelled', 'refund_requested')
            ) AS "interventions!"
        FROM buyers"#,
        id.get()
    ).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Metrics {
        checkout,
        returning: row.returning_buyers,
        identified: row.identified,
        interventions: row.interventions,
        saved: row.saved,
        refunds: money.refunds,
        net: money.net()?,
    })
}
