use crate::Error;
use db::time::{from_micros, to_micros};
use domain::{BakeDayId, Clock};
use jiff::Timestamp;
use sqlx::PgConnection;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutMetrics {
    pub submissions: Option<i64>,
    pub stock_conflicts: Option<i64>,
    pub orders: i64,
    pub paid_orders: i64,
    pub expired_holds: i64,
    pub active_holds: i64,
    pub payment_attempts: i64,
    pub failed_attempts: i64,
    pub cancelled_attempts: i64,
    pub expired_attempts: i64,
    pub held_out_at: Option<Timestamp>,
    pub sold_out_at: Option<Timestamp>,
}

pub async fn checkout_metrics(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    day: BakeDayId,
) -> Result<CheckoutMetrics, Error> {
    let row = sqlx::query!(
        r#"WITH placed AS (
            SELECT id, paid_at, status, cancel_reason, hold_expires_at
            FROM "order" WHERE bake_day_id = $1 AND channel = 'web' AND payment_mode = 'online'
        ), orders AS (
            SELECT count(*) AS orders, count(paid_at) AS paid_orders,
                count(*) FILTER (WHERE cancel_reason = 'hold_expired' OR (status = 'pending_payment'
                    AND hold_expires_at <= timestamptz 'epoch' + $2::bigint * interval '1 microsecond')) AS expired_holds,
                count(*) FILTER (WHERE status = 'pending_payment'
                    AND hold_expires_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond') AS active_holds
            FROM placed
        ), attempts AS (
            SELECT count(*) AS payments,
                count(*) FILTER (WHERE p.status = 'failed') AS failed,
                count(*) FILTER (WHERE p.status = 'canceled') AS cancelled,
                count(*) FILTER (WHERE p.status = 'expired') AS expired
            FROM payment p JOIN placed o ON o.id = p.order_id
        )
        SELECT CASE WHEN s.bake_day_id IS NULL THEN 0 ELSE s.submissions END AS "submissions?",
            CASE WHEN s.bake_day_id IS NULL THEN 0 ELSE s.stock_conflicts END AS "stock_conflicts?",
            (extract(epoch FROM s.held_out_at) * 1000000)::bigint AS "held_out?",
            (extract(epoch FROM s.sold_out_at) * 1000000)::bigint AS "sold_out?",
            o.orders AS "orders!", o.paid_orders AS "paid_orders!", o.expired_holds AS "expired_holds!",
            o.active_holds AS "active_holds!", a.payments AS "payments!", a.failed AS "failed!",
            a.cancelled AS "cancelled!", a.expired AS "expired!"
        FROM orders o CROSS JOIN attempts a LEFT JOIN checkout_stats s ON s.bake_day_id = $1"#,
        day.get(),
        to_micros(clock.now())
    ).fetch_one(conn).await?;
    Ok(CheckoutMetrics {
        submissions: row.submissions,
        stock_conflicts: row.stock_conflicts,
        orders: row.orders,
        paid_orders: row.paid_orders,
        expired_holds: row.expired_holds,
        active_holds: row.active_holds,
        payment_attempts: row.payments,
        failed_attempts: row.failed,
        cancelled_attempts: row.cancelled,
        expired_attempts: row.expired,
        held_out_at: row.held_out.map(from_micros).transpose()?,
        sold_out_at: row.sold_out.map(from_micros).transpose()?,
    })
}

pub async fn count_submission(conn: &mut PgConnection, day: BakeDayId) -> Result<(), Error> {
    sqlx::query!(
        "INSERT INTO checkout_stats (bake_day_id, submissions) VALUES ($1, 1)
         ON CONFLICT (bake_day_id) DO UPDATE SET submissions = checkout_stats.submissions + 1",
        day.get()
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn stock_conflict(conn: &mut PgConnection, day: BakeDayId) -> Result<(), Error> {
    sqlx::query!(
        "UPDATE checkout_stats SET stock_conflicts = stock_conflicts + 1 WHERE bake_day_id = $1",
        day.get()
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn observe_stock(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    day: BakeDayId,
) -> Result<(), Error> {
    sqlx::query!(
        r#"WITH instant AS (
            SELECT timestamptz 'epoch' + $2::bigint * interval '1 microsecond' AS at
        ), quantities AS (
            SELECT l.product_id,
                sum(l.qty) FILTER (WHERE o.status IN ('paid', 'confirmed', 'picked_up')) AS sold,
                sum(l.qty) FILTER (WHERE o.status = 'pending_payment' AND o.hold_expires_at > i.at) AS held
            FROM order_line l JOIN "order" o ON o.id = l.order_id CROSS JOIN instant i
            WHERE o.bake_day_id = $1 GROUP BY l.product_id
        ), extras AS (
            SELECT product_id, sum(qty) AS pieces FROM production_extra WHERE bake_day_id = $1 GROUP BY product_id
        ), remaining AS (
            SELECT r.max_qty - coalesce(e.pieces,0) - coalesce(q.sold,0) AS left_to_sell,
                coalesce(q.held,0) AS held, coalesce(q.sold,0) AS sold
            FROM bake_day_product r JOIN product p ON p.id = r.product_id
            LEFT JOIN quantities q ON q.product_id = r.product_id
            LEFT JOIN extras e ON e.product_id = r.product_id
            WHERE r.bake_day_id = $1 AND p.active AND p.sold_online
        ), full_range AS (
            SELECT bool_and(left_to_sell <= 0) AND sum(sold) > 0 AS sold_out
            FROM remaining HAVING bool_and(left_to_sell IS NOT NULL AND left_to_sell <= held)
                AND sum(sold + held) > 0
        )
        INSERT INTO checkout_stats (bake_day_id, held_out_at, sold_out_at)
        SELECT $1, CASE WHEN NOT sold_out THEN i.at END, CASE WHEN sold_out THEN i.at END
        FROM full_range CROSS JOIN instant i
        ON CONFLICT (bake_day_id) DO UPDATE SET
            held_out_at = coalesce(checkout_stats.held_out_at, EXCLUDED.held_out_at),
            sold_out_at = coalesce(checkout_stats.sold_out_at, EXCLUDED.sold_out_at)
        WHERE checkout_stats.submissions IS NOT NULL"#,
        day.get(),
        to_micros(clock.now())
    ).execute(conn).await?;
    Ok(())
}
