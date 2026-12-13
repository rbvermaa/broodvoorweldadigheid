//! The production list (F7), the pickup list (F8) and the ingredient needs (F15): their
//! data and their PDFs. See ADR 0016 and ADR 0041. Batches (F14a, ADR 0042) and their cost
//! (F16, ADR 0045), the bake journal (F26, ADR 0058) and the progress per product on
//! Vandaag (F25, ADR 0057), and the bake record of a batch (ADR 0072). Also lays out the
//! B2B invoice overview (F11a) for `reports` (ADR 0034).
#![forbid(unsafe_code)]

pub mod batches;
pub mod closing;
pub mod costing;
mod error;
mod invoice;
pub mod journal;
pub mod label_check;
pub mod label_files;
pub mod needs;
mod paper;
mod pdf;
pub mod pickup;
pub mod production;
pub mod progress;
pub mod record;

pub use error::Error;
pub use invoice::{invoice_overview_pdf, invoice_overview_text};
pub use needs::{
    Dough, DoughProduct, IngredientNeeds, Missing, MissingReason, ingredient_needs,
    ingredient_needs_csv, ingredient_needs_pdf, weight,
};
pub use pickup::{
    PickupLine, PickupList, PickupOrder, SlotPickups, line_text, pickup_list, pickup_pdf,
};
pub use production::{Extras, ProductTotal, ProductionList, production_list, production_pdf};

/// A read-only transaction in which every query sees the same committed data.
async fn snapshot(
    conn: &mut sqlx::PgConnection,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Error> {
    use sqlx::Acquire;
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

#[cfg(test)]
mod tests;
