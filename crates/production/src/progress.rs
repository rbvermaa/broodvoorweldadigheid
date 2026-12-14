//! How far a bake day's production is, per product (F25, ADR 0057).

use domain::{BakeDayId, ProductId};
use sqlx::PgConnection;

use crate::Error;

/// One product of a bake day: what to bake, what is in a batch and what came out.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Pieces in paid, confirmed and picked-up orders, as on the production list.
    pub ordered: u64,
    /// Extra production (F7a).
    pub extras: u64,
    /// Planned pieces in batches not baked yet.
    pub in_batches: u64,
    /// Actual pieces of baked batches, wasted ones included.
    pub baked: u64,
    pub rejected: u64,
}

impl Counts {
    /// What the production list says to bake.
    #[must_use]
    pub const fn to_bake(&self) -> u64 {
        self.ordered + self.extras
    }

    #[must_use]
    pub const fn usable(&self) -> u64 {
        self.baked.saturating_sub(self.rejected)
    }

    #[must_use]
    pub const fn short_for_orders(&self) -> u64 {
        self.ordered.saturating_sub(self.usable() + self.in_batches)
    }

    #[must_use]
    pub const fn short_for_extras(&self) -> u64 {
        let spare = (self.usable() + self.in_batches).saturating_sub(self.ordered);
        self.extras.saturating_sub(spare)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductProgress {
    pub product_id: ProductId,
    pub name: String,
    pub counts: Counts,
    pub collected: u64,
    pub has_actuals: bool,
}

fn count(value: i64) -> Result<u64, Error> {
    u64::try_from(value).map_err(|_| Error::Corrupt(format!("negative count {value}")))
}

/// Every product ordered, added as extra or in a batch on the day, by name.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn for_day(
    conn: &mut PgConnection,
    day: BakeDayId,
) -> Result<Vec<ProductProgress>, Error> {
    sqlx::query!(
        r#"WITH ordered AS (
            SELECT ol.product_id, sum(ol.qty)::bigint AS qty,
                sum(ol.qty) FILTER (WHERE o.status = 'picked_up')::bigint AS collected
            FROM "order" o JOIN order_line ol ON ol.order_id = o.id
            WHERE o.bake_day_id = $1 AND o.status IN ('paid', 'confirmed', 'picked_up')
            GROUP BY ol.product_id
        ), extra AS (
            SELECT product_id, sum(qty)::bigint AS qty
            FROM production_extra WHERE bake_day_id = $1
            GROUP BY product_id
        ), made AS (
            SELECT bo.product_id,
                sum(bo.planned_pieces) FILTER (WHERE b.status <> 'baked')::bigint AS in_batches,
                sum(bo.actual_pieces) FILTER (WHERE b.status = 'baked')::bigint AS baked,
                sum(bo.waste_pieces) FILTER (WHERE b.status = 'baked')::bigint AS rejected
            FROM batch b JOIN batch_output bo ON bo.batch_id = b.id
            WHERE b.bake_day_id = $1
            GROUP BY bo.product_id
        )
        SELECT p.id, p.name_nl,
            coalesce(o.qty, 0) AS "ordered!", coalesce(e.qty, 0) AS "extras!",
            coalesce(m.in_batches, 0) AS "in_batches!", coalesce(m.baked, 0) AS "baked!",
            coalesce(m.rejected, 0) AS "rejected!", coalesce(o.collected, 0) AS "collected!",
            (m.baked IS NOT NULL) AS "has_actuals!"
        FROM product p
        LEFT JOIN ordered o ON o.product_id = p.id
        LEFT JOIN extra e ON e.product_id = p.id
        LEFT JOIN made m ON m.product_id = p.id
        WHERE o.product_id IS NOT NULL OR e.product_id IS NOT NULL OR m.product_id IS NOT NULL
        ORDER BY lower(p.name_nl), p.id"#,
        day.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(ProductProgress {
            product_id: ProductId::new(row.id),
            name: row.name_nl,
            collected: count(row.collected)?,
            has_actuals: row.has_actuals,
            counts: Counts {
                ordered: count(row.ordered)?,
                extras: count(row.extras)?,
                in_batches: count(row.in_batches)?,
                baked: count(row.baked)?,
                rejected: count(row.rejected)?,
            },
        })
    })
    .collect()
}
