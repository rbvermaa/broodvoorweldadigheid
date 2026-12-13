//! Whether a batch's product may get a label (F17, F18, F18a, ADR 0046).
//!
//! The allergens and ingredient list are computed from the batch's own lines. They may go
//! on a label when they equal the product's approved computed values, or when someone
//! approved exactly these values for the batch. Anything else blocks the label, also a
//! change in the order by weight alone.

use std::collections::{BTreeSet, HashMap};

use catalog::{
    Approval, ComputedAllergens, Difference, IngredientList, KitchenMayContain, Product, company,
};
use domain::{Allergen, BakeDayId, BatchId, Clock, ProductId, StaffUserId};
use orders::audit::{self, Actor, Entry};
use serde_json::json;
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::batches;

/// Why a batch's product may not get a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelBlock {
    /// The kitchen-wide may-contain list is not approved.
    KitchenNotApproved,
    /// The product's own allergen data is not approved.
    ProductNotApproved,
    /// The batch, or a sub-recipe in it, has no lines to weigh.
    Unweighable,
    /// The batch's computed values differ from the product's approved computed values
    /// (`None` when the product's were entered by hand), and nobody approved them for
    /// this batch.
    Differs {
        computed: ComputedAllergens,
        approved: Option<ComputedAllergens>,
        difference: Difference,
    },
}

/// Whose approval covers the label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelSource {
    Product,
    Batch,
}

/// What a label for the batch carries (F18, F18a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelContent {
    pub allergens: BTreeSet<Allergen>,
    /// The kitchen-wide list without what the product contains.
    pub may_contain: BTreeSet<Allergen>,
    pub ingredients: IngredientList,
    pub source: LabelSource,
    /// The batch has the product's ingredients in another order by weight: warn before
    /// printing (F18).
    pub order_changed: bool,
}

/// Everything the batch's label check looks at, for the back office.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelCheck {
    pub product: Product,
    /// `None` when the batch cannot be weighed.
    pub computed: Option<ComputedAllergens>,
    /// The product's approved computed values; `None` when not approved or entered by hand.
    pub product_values: Option<ComputedAllergens>,
    pub batch_values: Option<ComputedAllergens>,
    pub batch_approval: Option<Approval>,
    pub kitchen_approved: bool,
    pub kitchen: BTreeSet<Allergen>,
}

impl LabelCheck {
    /// # Errors
    /// The [`LabelBlock`] when the label may not be printed.
    pub fn outcome(&self) -> Result<LabelContent, LabelBlock> {
        if !self.kitchen_approved {
            return Err(LabelBlock::KitchenNotApproved);
        }
        if self.product.approval.is_none() {
            return Err(LabelBlock::ProductNotApproved);
        }
        let computed = self.computed.as_ref().ok_or(LabelBlock::Unweighable)?;
        let source = if self.product_values.as_ref() == Some(computed) {
            LabelSource::Product
        } else if self.batch_approval.is_some() && self.batch_values.as_ref() == Some(computed) {
            LabelSource::Batch
        } else {
            let difference = self.product_values.as_ref().map_or(
                Difference {
                    allergens: computed.allergens != self.product.allergen_info.allergens,
                    ingredients: true,
                    order: false,
                },
                |approved| Difference::between(computed, approved),
            );
            return Err(LabelBlock::Differs {
                computed: computed.clone(),
                approved: self.product_values.clone(),
                difference,
            });
        };
        Ok(LabelContent {
            allergens: computed.allergens.clone(),
            may_contain: self
                .kitchen
                .difference(&computed.allergens)
                .copied()
                .collect(),
            ingredients: computed.ingredients.clone(),
            source,
            order_changed: self.product_values.as_ref().is_some_and(|approved| {
                computed
                    .ingredients
                    .same_ingredients_other_order(&approved.ingredients)
            }),
        })
    }
}

struct BatchValues {
    id: i64,
    allergens: Option<Vec<String>>,
    ingredient_names: Option<Vec<String>>,
    ingredient_emphasis: Option<Vec<bool>>,
    ingredient_depth: Option<Vec<i16>>,
    allergens_approved_by: Option<i64>,
    approved_at_us: Option<i64>,
}

fn allergens_from_db(codes: &[String]) -> Result<BTreeSet<Allergen>, Error> {
    codes
        .iter()
        .map(|code| code.parse().map_err(|e| Error::Corrupt(format!("{e}"))))
        .collect()
}

fn list_from_db(
    names: Vec<String>,
    emphasis: Vec<bool>,
    depth: Option<Vec<i16>>,
) -> Result<IngredientList, Error> {
    IngredientList::from_db(Some(names), Some(emphasis), depth)
        .ok()
        .flatten()
        .ok_or_else(|| Error::Corrupt("batch ingredient list".to_owned()))
}

/// The batch's computed values; `None` when it cannot be weighed.
async fn computed(
    conn: &mut PgConnection,
    batch: &batches::Batch,
) -> Result<Option<ComputedAllergens>, Error> {
    let formula = batches::formula(conn, batch).await?;
    match recipes::rollup::compute_stored(conn, &formula).await {
        Ok(computed) => Ok(Some(computed)),
        Err(recipes::Error::Unweighable) => Ok(None),
        Err(other) => Err(other.into()),
    }
}

/// # Errors
/// [`Error::NotFound`] when the batch does not exist or does not make the product.
pub async fn check(
    conn: &mut PgConnection,
    batch: BatchId,
    product: ProductId,
) -> Result<LabelCheck, Error> {
    let mut tx = conn.begin().await?;
    // Product, then kitchen list, as checkout locks them (ADR 0038): both approvals are
    // read as they stand together.
    catalog::products::lock_for_order(&mut tx, &[product]).await?;
    let kitchen = company::lock_kitchen_may_contain(&mut tx).await?;
    let loaded = batches::get(&mut tx, batch).await?;
    if !loaded.outputs.iter().any(|o| o.product_id == product) {
        return Err(Error::NotFound);
    }
    let computed = computed(&mut tx, &loaded).await?;
    let product = catalog::products::get(&mut tx, product).await?;
    let row = sqlx::query_as!(
        BatchValues,
        r#"SELECT id, allergens, ingredient_names, ingredient_emphasis, ingredient_depth,
            allergens_approved_by,
            (extract(epoch FROM allergens_approved_at) * 1000000)::bigint AS approved_at_us
        FROM batch WHERE id = $1"#,
        batch.get(),
    )
    .fetch_one(&mut *tx)
    .await?;
    let stored = stored_approval(row)?;
    tx.commit().await?;
    Ok(assemble(product, computed, stored, &kitchen))
}

type StoredApproval = (Option<ComputedAllergens>, Option<Approval>);

fn stored_approval(row: BatchValues) -> Result<StoredApproval, Error> {
    Ok(match row {
        BatchValues {
            allergens: Some(allergens),
            ingredient_names: Some(names),
            ingredient_emphasis: Some(emphasis),
            ingredient_depth: depth,
            allergens_approved_by: Some(by),
            approved_at_us: Some(at),
            ..
        } => (
            Some(ComputedAllergens {
                allergens: allergens_from_db(&allergens)?,
                ingredients: list_from_db(names, emphasis, depth)?,
            }),
            Some(Approval {
                by: StaffUserId::new(by),
                at: db::time::from_micros(at)?,
            }),
        ),
        _ => (None, None),
    })
}

fn assemble(
    product: Product,
    computed: Option<ComputedAllergens>,
    (batch_values, batch_approval): StoredApproval,
    kitchen: &KitchenMayContain,
) -> LabelCheck {
    let product_values = product
        .approval
        .and(product.ingredient_list.as_ref())
        .map(|list| ComputedAllergens {
            allergens: product.allergen_info.allergens.clone(),
            ingredients: list.clone(),
        });
    LabelCheck {
        product,
        computed,
        product_values,
        batch_values,
        batch_approval,
        kitchen_approved: kitchen.approval.is_some(),
        kitchen: kitchen.allergens.clone(),
    }
}

/// A product of a batch that may not get a label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedLabel {
    pub batch_id: BatchId,
    pub code: batches::BatchCode,
    pub product_id: ProductId,
    pub product: String,
    pub block: LabelBlock,
}

/// Every batch product of a bake day whose label is blocked, by batch code and product.
/// The same outcome as [`check`] per product, read in one snapshot: the ingredients,
/// products and batch approvals once for the whole day.
///
/// # Errors
/// [`Error::Db`], [`Error::Corrupt`] or [`Error::Recipes`].
pub async fn blocked_on_day(
    conn: &mut PgConnection,
    day: BakeDayId,
) -> Result<Vec<BlockedLabel>, Error> {
    let mut tx = crate::snapshot(conn).await?;
    let checks = checks_on_day(&mut tx, day).await?;
    tx.commit().await?;
    Ok(checks
        .into_iter()
        .filter_map(|(id, code, check)| {
            let block = check.outcome().err()?;
            Some(BlockedLabel {
                batch_id: id,
                code,
                product_id: check.product.id,
                product: check.product.name_nl,
                block,
            })
        })
        .collect())
}

pub(crate) async fn checks_on_day(
    conn: &mut PgConnection,
    day: BakeDayId,
) -> Result<Vec<(BatchId, batches::BatchCode, LabelCheck)>, Error> {
    let day_batches = batches::list(conn, day).await?;
    if day_batches.is_empty() {
        return Ok(Vec::new());
    }
    let kitchen = company::kitchen_may_contain(conn).await?;
    let book: HashMap<_, _> = recipes::ingredients::list(conn)
        .await?
        .into_iter()
        .map(|i| (i.id, i))
        .collect();
    let compounds = recipes::recipes::compound_names(conn).await?;
    let products: HashMap<ProductId, Product> = catalog::products::list_all(conn)
        .await?
        .into_iter()
        .map(|p| (p.id, p))
        .collect();
    let mut approvals: HashMap<i64, BatchValues> = sqlx::query_as!(
        BatchValues,
        r#"SELECT id, allergens, ingredient_names, ingredient_emphasis, ingredient_depth,
            allergens_approved_by,
            (extract(epoch FROM allergens_approved_at) * 1000000)::bigint AS approved_at_us
        FROM batch WHERE bake_day_id = $1"#,
        day.get(),
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row))
    .collect();
    let mut checks = Vec::new();
    for batch in &day_batches {
        let formula = batches::formula(conn, batch).await?;
        let computed = match recipes::rollup::compute(&formula, &book, &compounds) {
            Ok(computed) => Some(computed),
            Err(recipes::Error::Unweighable) => None,
            Err(other) => return Err(other.into()),
        };
        let row = approvals
            .remove(&batch.id.get())
            .ok_or_else(|| Error::Corrupt(format!("batch {} vanished", batch.id.get())))?;
        let stored = stored_approval(row)?;
        for output in &batch.outputs {
            let product = products
                .get(&output.product_id)
                .cloned()
                .ok_or_else(|| Error::Corrupt(format!("product {}", output.product_id.get())))?;
            let check = assemble(product, computed.clone(), stored.clone(), &kitchen);
            checks.push((batch.id, batch.code, check));
        }
    }
    Ok(checks)
}

/// What a label for `product` from `batch` carries, or why it may not be printed. The
/// seam for product labels (F18) and freezer labels (F18a).
///
/// # Errors
/// [`Error::LabelBlocked`] with the reason; [`Error::NotFound`] when the batch does not
/// exist or does not make the product.
pub async fn label_allowed(
    conn: &mut PgConnection,
    batch: BatchId,
    product: ProductId,
) -> Result<LabelContent, Error> {
    check(conn, batch, product)
        .await?
        .outcome()
        .map_err(Error::LabelBlocked)
}

/// Approves the batch's computed values for its labels, when they equal `reviewed`. Valid
/// for as long as the batch computes the same values.
///
/// # Errors
/// [`Error::AllergensChanged`] when the batch now computes other values or cannot be
/// weighed; [`Error::NotFound`] for an unknown batch.
pub async fn approve_batch(
    conn: &mut PgConnection,
    batch: BatchId,
    reviewed: &ComputedAllergens,
    by: StaffUserId,
    clock: &dyn Clock,
) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    sqlx::query_scalar!("SELECT id FROM batch WHERE id = $1 FOR UPDATE", batch.get())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
    let loaded = batches::get(&mut tx, batch).await?;
    if computed(&mut tx, &loaded).await?.as_ref() != Some(reviewed) {
        return Err(Error::AllergensChanged);
    }
    let allergens: Vec<String> = reviewed
        .allergens
        .iter()
        .map(|a| a.code().to_owned())
        .collect();
    let (names, emphasis, depth) = reviewed.ingredients.to_db();
    sqlx::query!(
        "UPDATE batch SET allergens = $2, ingredient_names = $3, ingredient_emphasis = $4,
            ingredient_depth = $7, allergens_approved_by = $5,
            allergens_approved_at = timestamptz 'epoch' + $6::bigint * interval '1 microsecond'
        WHERE id = $1",
        batch.get(),
        &allergens,
        &names,
        &emphasis,
        by.get(),
        db::time::to_micros(clock.now()),
        &depth,
    )
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &Entry {
            entity: "batch",
            entity_id: batch.get(),
            action: "label_approved",
            before: None,
            after: Some(
                json!({ "allergens": allergens, "ingredients": names, "emphasis": emphasis,
                    "depth": depth }),
            ),
            actor: Actor::Staff(by),
            at: clock.now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
