use std::collections::BTreeMap;

use bakedays::{BakeDayStatus, days, range};
use db::audit::{self, Actor};
use domain::{BakeDayId, Clock, ProductId, StaffUserId};
use jiff::civil::Date;
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::progress::{self, Counts};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Leftovers {
    pub freezer: u32,
    pub counter: u32,
    pub given: u32,
    pub discarded: u32,
}

impl Leftovers {
    #[must_use]
    pub fn total(self) -> u64 {
        [self.freezer, self.counter, self.given, self.discarded]
            .into_iter()
            .map(u64::from)
            .sum()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Record {
    pub note: String,
    pub destinations: BTreeMap<ProductId, Leftovers>,
}

impl Record {
    fn snapshot(&self) -> Value {
        let pieces = self
            .destinations
            .iter()
            .map(|(id, d)| {
                json!({
                    "product": id.get(), "freezer": d.freezer, "counter": d.counter,
                    "given": d.given, "discarded": d.discarded,
                })
            })
            .collect::<Vec<_>>();
        json!({"note": self.note, "destinations": pieces})
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Capacity {
    OutsideRange,
    Unlimited,
    Limited(u32),
}

#[derive(Debug)]
pub struct Product {
    pub id: ProductId,
    pub name: String,
    pub counts: Counts,
    pub collected: u64,
    pub recorded: bool,
    pub capacity: Capacity,
}

impl Product {
    #[must_use]
    pub fn uncollected(&self) -> u64 {
        self.counts.ordered.saturating_sub(self.collected)
    }

    #[must_use]
    pub fn left(&self) -> Option<u64> {
        self.recorded
            .then(|| self.counts.usable().saturating_sub(self.collected))
    }
}

#[derive(Debug)]
pub struct Summary {
    pub products: Vec<Product>,
    pub record: Record,
    pub waiting: i64,
    pub collected: i64,
    pub pending: i64,
    pub unresolved: i64,
}

fn qty(n: i32) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| Error::Corrupt("leftover".into()))
}

async fn load(conn: &mut PgConnection, day: BakeDayId) -> Result<Summary, Error> {
    let mut products = progress::for_day(conn, day)
        .await?
        .into_iter()
        .map(|p| Product {
            id: p.product_id,
            name: p.name,
            counts: p.counts,
            collected: p.collected,
            recorded: p.has_actuals,
            capacity: Capacity::OutsideRange,
        })
        .collect::<Vec<_>>();
    for item in range::list_products(conn, day).await? {
        let capacity = item.max_qty.map_or(Capacity::Unlimited, Capacity::Limited);
        if let Some(p) = products.iter_mut().find(|p| p.id == item.product_id) {
            p.capacity = capacity;
        } else {
            let product = catalog::products::get(conn, item.product_id).await?;
            products.push(Product {
                id: item.product_id,
                name: product.name_nl,
                capacity,
                counts: Counts::default(),
                collected: 0,
                recorded: false,
            });
        }
    }
    let note = sqlx::query_scalar!(
        "SELECT note FROM drop_closing WHERE bake_day_id = $1",
        day.get()
    )
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or_default();
    let rows = sqlx::query!(
        "SELECT product_id, freezer, counter, given, discarded
        FROM drop_leftover WHERE bake_day_id = $1",
        day.get()
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut destinations = BTreeMap::new();
    for row in rows {
        destinations.insert(
            ProductId::new(row.product_id),
            Leftovers {
                freezer: qty(row.freezer)?,
                counter: qty(row.counter)?,
                given: qty(row.given)?,
                discarded: qty(row.discarded)?,
            },
        );
    }
    let counts = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE o.status IN ('paid', 'confirmed')) AS "waiting!",
            count(*) FILTER (WHERE o.status = 'picked_up') AS "collected!",
            count(*) FILTER (WHERE o.status = 'pending_payment') AS "pending!",
            count(*) FILTER (WHERE EXISTS (
                SELECT 1 FROM payment p WHERE p.order_id = o.id AND (
                    p.status IN ('open', 'pending', 'authorized') OR
                    (p.refund_due AND p.refunded_cents < p.amount_cents) OR
                    EXISTS (SELECT 1 FROM refund r WHERE r.payment_id = p.id AND r.status <> 'done')
                )
            )) AS "unresolved!"
        FROM "order" o WHERE o.bake_day_id = $1"#,
        day.get()
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Summary {
        products,
        record: Record { note, destinations },
        waiting: counts.waiting,
        collected: counts.collected,
        pending: counts.pending,
        unresolved: counts.unresolved,
    })
}

/// # Errors
/// A database error or inconsistent stored counts.
pub async fn summary(conn: &mut PgConnection, day: BakeDayId) -> Result<Summary, Error> {
    let mut tx = crate::snapshot(conn).await?;
    let summary = load(&mut tx, day).await?;
    tx.commit().await?;
    Ok(summary)
}

async fn lock(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
) -> Result<BakeDayStatus, Error> {
    sqlx::query_scalar!("SELECT id FROM bake_day WHERE id = $1 FOR UPDATE", id.get())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::NotFound)?;
    let day = days::get(conn, id).await?;
    match day.status {
        BakeDayStatus::Done => Ok(day.status),
        BakeDayStatus::Closed if clock.now() >= day.bake_starts_at => Ok(day.status),
        _ => Err(Error::Invalid("status")),
    }
}

fn stored(n: u32) -> Result<i32, Error> {
    i32::try_from(n).map_err(|_| Error::Invalid("leftover"))
}

/// # Errors
/// Invalid quantities, note or drop status, or a database error.
pub async fn save(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    day: BakeDayId,
    staff: StaffUserId,
    record: &Record,
) -> Result<(), Error> {
    if record.note.chars().count() > 500 {
        return Err(Error::Invalid("note"));
    }
    let mut tx = conn.begin().await?;
    lock(&mut tx, clock, day).await?;
    sqlx::query_scalar!(
        r#"SELECT id FROM "order" WHERE bake_day_id = $1 ORDER BY id FOR UPDATE"#,
        day.get()
    )
    .fetch_all(&mut *tx)
    .await?;
    let current = load(&mut tx, day).await?;
    let mut record = record.clone();
    record.destinations.retain(|_, d| d.total() > 0);
    for (id, d) in &record.destinations {
        let left = current
            .products
            .iter()
            .find(|p| p.id == *id)
            .and_then(Product::left);
        if left.is_none_or(|left| d.total() > left) {
            return Err(Error::Invalid("leftover"));
        }
    }
    if record == current.record {
        tx.commit().await?;
        return Ok(());
    }
    sqlx::query!(
        "INSERT INTO drop_closing (bake_day_id, note) VALUES ($1, $2)
        ON CONFLICT (bake_day_id) DO UPDATE SET note = excluded.note",
        day.get(),
        record.note
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM drop_leftover WHERE bake_day_id = $1",
        day.get()
    )
    .execute(&mut *tx)
    .await?;
    for (id, d) in &record.destinations {
        sqlx::query!("INSERT INTO drop_leftover (bake_day_id, product_id, freezer, counter, given, discarded)
            VALUES ($1, $2, $3, $4, $5, $6)", day.get(), id.get(),
            stored(d.freezer)?, stored(d.counter)?, stored(d.given)?, stored(d.discarded)?)
            .execute(&mut *tx).await?;
    }
    audit::record(
        &mut tx,
        &audit::Entry {
            entity: "drop_closing",
            entity_id: day.get(),
            action: "recorded",
            before: Some(current.record.snapshot()),
            after: Some(record.snapshot()),
            actor: Actor::Staff(staff),
            at: clock.now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// # Errors
/// A drop outside the closing stage, active payment holds, unfinished batches, or a database error.
pub async fn finish(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    day: BakeDayId,
    staff: StaffUserId,
) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    if lock(&mut tx, clock, day).await? == BakeDayStatus::Closed {
        let pending = sqlx::query!(
            r#"SELECT EXISTS(SELECT FROM batch WHERE bake_day_id = $1 AND status <> 'baked') AS "busy!",
                EXISTS(SELECT FROM "order" WHERE bake_day_id = $1 AND status = 'pending_payment'
                    AND hold_expires_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond') AS "paying!""#,
            day.get(), db::time::to_micros(clock.now()),
        ).fetch_one(&mut *tx).await?;
        if pending.paying {
            tx.rollback().await?;
            return Err(Error::Invalid("paying"));
        }
        if pending.busy {
            tx.rollback().await?;
            return Err(Error::Invalid("unfinished"));
        }
        days::finish(&mut tx, clock, day, Actor::Staff(staff)).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[derive(Debug)]
pub struct PreviousProduct {
    pub date: Date,
    pub name: String,
    pub ordered: i64,
    pub extras: i64,
    pub baked: Option<i64>,
    pub waste: Option<i64>,
}

impl PreviousProduct {
    #[must_use]
    pub fn usable(&self) -> Option<i64> {
        Some(self.baked? - self.waste?)
    }
}

#[derive(Debug)]
pub struct Previous {
    pub note: String,
    pub products: Vec<PreviousProduct>,
}

/// # Errors
/// A database error or a stored date outside the representable range.
pub async fn previous(conn: &mut PgConnection, day: BakeDayId) -> Result<Previous, Error> {
    let note = sqlx::query_scalar!(
        "SELECT coalesce(c.note, '') AS \"note!\" FROM bake_day d JOIN bake_day current_day
            ON d.date < current_day.date AND d.online_ordering = current_day.online_ordering
        LEFT JOIN drop_closing c ON c.bake_day_id = d.id
        WHERE current_day.id = $1 AND d.status = 'done' ORDER BY d.date DESC, d.id DESC LIMIT 1",
        day.get()
    )
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or_default();
    let products = sqlx::query!(
        r#"WITH items AS (
            SELECT bake_day_id, product_id FROM bake_day_product
            UNION SELECT bake_day_id, product_id FROM production_extra
            UNION SELECT b.bake_day_id, o.product_id FROM batch b JOIN batch_output o ON o.batch_id = b.id
        ), last_drop AS (
            SELECT DISTINCT ON (i.product_id) i.product_id, d.id, d.date
            FROM items i JOIN bake_day d ON d.id = i.bake_day_id
            JOIN bake_day target ON target.id = $1 AND target.date > d.date
                AND target.online_ordering = d.online_ordering
            WHERE d.status = 'done' AND i.product_id IN (SELECT product_id FROM items WHERE bake_day_id = $1)
            ORDER BY i.product_id, d.date DESC, d.id DESC
        )
        SELECT l.date - date 'epoch' AS "date!", p.name_nl,
            coalesce((SELECT sum(ol.qty) FROM order_line ol JOIN "order" o ON o.id = ol.order_id
                WHERE o.bake_day_id = l.id AND ol.product_id = l.product_id
                  AND o.status IN ('paid', 'confirmed', 'picked_up')), 0)::bigint AS "ordered!",
            coalesce((SELECT sum(e.qty) FROM production_extra e
                WHERE e.bake_day_id = l.id AND e.product_id = l.product_id), 0)::bigint AS "extras!",
            sum(bo.actual_pieces)::bigint AS "baked?", sum(bo.waste_pieces)::bigint AS "waste?"
        FROM last_drop l JOIN product p ON p.id = l.product_id
        LEFT JOIN batch b ON b.bake_day_id = l.id AND b.status = 'baked'
        LEFT JOIN batch_output bo ON bo.batch_id = b.id AND bo.product_id = l.product_id
        GROUP BY l.id, l.product_id, l.date, p.name_nl ORDER BY lower(p.name_nl), l.product_id"#,
        day.get()
    ).fetch_all(conn).await?.into_iter().map(|row| Ok(PreviousProduct {
        date: db::time::from_epoch_days(row.date)?, name: row.name_nl, ordered: row.ordered,
        extras: row.extras, baked: row.baked, waste: row.waste,
    })).collect::<Result<Vec<_>, Error>>()?;
    Ok(Previous { note, products })
}
