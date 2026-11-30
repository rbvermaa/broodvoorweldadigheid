//! Cost history per product (F16a, ADR 0059): when its standard cost per piece changed and
//! why, worked out from the price history and the record of versions put in use. Nothing
//! is stored per event.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use domain::{IngredientId, Money, ProductId, RecipeId, RecipeVersionId, in_bakery_time};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::PgConnection;

use crate::Error;
use crate::cost::{PieceCost, Prices, UnitPrice};
use crate::formula::{Formula, IngredientRef, Part};
use crate::needs::product_recipes;
use crate::prices::{self, Price};

/// A recipe version put in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionUse {
    pub version_id: RecipeVersionId,
    pub version: i32,
    /// `None`: in use since the recipe was created, or since before this was recorded.
    pub from: Option<Timestamp>,
}

impl VersionUse {
    /// The day in Europe/Amsterdam from which it counts; `None` for since the start.
    #[must_use]
    pub fn from_date(&self) -> Option<Date> {
        self.from.map(|at| in_bakery_time(at).date())
    }
}

/// Every version a recipe had in use, the first first. Until the first switch that is
/// only the current version, since the start.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn version_uses(
    conn: &mut PgConnection,
    recipe: RecipeId,
) -> Result<Vec<VersionUse>, Error> {
    sqlx::query!(
        r#"WITH used AS (
            SELECT id, recipe_version_id, in_use_from FROM recipe_version_use
            WHERE recipe_id = $1
            UNION ALL
            SELECT 0, current_version_id, NULL FROM recipe
            WHERE id = $1 AND current_version_id IS NOT NULL
                AND NOT EXISTS (SELECT 1 FROM recipe_version_use WHERE recipe_id = $1)
        )
        SELECT used.recipe_version_id AS "recipe_version_id!", v.version,
            (extract(epoch FROM used.in_use_from) * 1000000)::bigint AS from_us
        FROM used JOIN recipe_version v ON v.id = used.recipe_version_id
        ORDER BY used.in_use_from NULLS FIRST, used.id"#,
        recipe.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(VersionUse {
            version_id: RecipeVersionId::new(row.recipe_version_id),
            version: row.version,
            from: row.from_us.map(db::time::from_micros).transpose()?,
        })
    })
    .collect()
}

/// What changed on the day of a [`CostEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CostChange {
    /// Another recipe version is in use from this day.
    Version {
        version_id: RecipeVersionId,
        version: i32,
    },
    /// An ingredient of the version in use has another price from this day; `old` is
    /// `None` when it had no price the day before.
    Price {
        ingredient: IngredientRef,
        old: Option<UnitPrice>,
        new: UnitPrice,
    },
}

/// A day on which a product's standard cost per piece changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostEvent {
    pub date: Date,
    /// The version change first, then price changes in the recipe's ingredient order.
    pub changes: Vec<CostChange>,
    /// Per piece the day before; `None` while unknown.
    pub before: Option<Money>,
    /// Per piece on the day; `None` while unknown.
    pub after: Option<Money>,
}

impl CostEvent {
    /// After minus before, when both are known.
    #[must_use]
    pub fn difference(&self) -> Option<Money> {
        self.before
            .zip(self.after)
            .map(|(before, after)| Money::from_cents(after.cents().saturating_sub(before.cents())))
    }
}

/// Everything a product's standard cost depends on over time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostTimeline {
    pub dough_g_per_piece: u32,
    /// As [`version_uses`] gives them: the first first.
    pub uses: Vec<VersionUse>,
    /// The formula of every version in `uses`.
    pub formulas: HashMap<RecipeVersionId, Formula>,
    /// Per ingredient, as [`prices::history`] gives them: the one that counts last first.
    pub prices: HashMap<IngredientId, Vec<Price>>,
}

impl CostTimeline {
    /// The version in use on `date`: the last one put in use on or before that day.
    #[must_use]
    pub fn version_on(&self, date: Date) -> Option<&VersionUse> {
        self.uses
            .iter()
            .rfind(|used| used.from_date().is_none_or(|from| from <= date))
    }

    /// The prices valid on `date`, by the rule of [`prices::valid_on`].
    #[must_use]
    pub fn prices_on(&self, date: Date) -> Prices {
        self.prices
            .iter()
            .filter_map(|(id, history)| {
                history
                    .iter()
                    .find(|price| price.valid_from <= date)
                    .map(|price| (*id, price.price))
            })
            .collect()
    }

    /// The standard cost per piece on `date` (ADR 0045): the version in use that day at
    /// that day's prices. `None` while unknown.
    #[must_use]
    pub fn cost_on(&self, date: Date) -> Option<Money> {
        if self.dough_g_per_piece == 0 {
            return None;
        }
        let formula = self.formulas.get(&self.version_on(date)?.version_id)?;
        PieceCost::new(formula, self.dough_g_per_piece, &self.prices_on(date))
            .ok()?
            .per_piece()
    }

    /// The days from `from` to `to`, both included, on which the cost per piece shown
    /// changed, the oldest first. A day without a version or price change, or whose
    /// changes leave the cost per piece in cents the same, is left out.
    #[must_use]
    pub fn events(&self, from: Date, to: Date) -> Vec<CostEvent> {
        let mut days: Vec<Date> = self
            .uses
            .iter()
            .filter_map(VersionUse::from_date)
            .chain(self.prices.values().flatten().map(|price| price.valid_from))
            .filter(|day| (from..=to).contains(day))
            .collect();
        days.sort_unstable();
        days.dedup();
        days.into_iter().filter_map(|day| self.event(day)).collect()
    }

    fn event(&self, day: Date) -> Option<CostEvent> {
        let before_day = day.yesterday().ok()?;
        let before = self.cost_on(before_day);
        let after = self.cost_on(day);
        if before == after {
            return None;
        }
        let mut changes = Vec::new();
        let old_version = self.version_on(before_day);
        let new_version = self.version_on(day);
        if let Some(used) = new_version
            && old_version.map(|u| u.version_id) != Some(used.version_id)
        {
            changes.push(CostChange::Version {
                version_id: used.version_id,
                version: used.version,
            });
        }
        let old_prices = self.prices_on(before_day);
        let new_prices = self.prices_on(day);
        let mut seen = Vec::new();
        for used in [new_version, old_version].into_iter().flatten() {
            let Some(formula) = self.formulas.get(&used.version_id) else {
                continue;
            };
            for ingredient in leaves(formula) {
                if seen.contains(&ingredient.id) {
                    continue;
                }
                seen.push(ingredient.id);
                let old = old_prices.get(&ingredient.id).copied();
                if let Some(new) = new_prices.get(&ingredient.id).copied()
                    && old != Some(new)
                {
                    changes.push(CostChange::Price {
                        ingredient: ingredient.clone(),
                        old,
                        new,
                    });
                }
            }
        }
        (!changes.is_empty()).then_some(CostEvent {
            date: day,
            changes,
            before,
            after,
        })
    }
}

/// The ingredients of a formula and its sub-recipes, each once, in order of first use.
fn leaves(formula: &Formula) -> Vec<&IngredientRef> {
    fn walk<'a>(formula: &'a Formula, out: &mut Vec<&'a IngredientRef>) {
        for line in &formula.lines {
            match &line.part {
                Part::Ingredient(ingredient) => {
                    if !out.iter().any(|known| known.id == ingredient.id) {
                        out.push(ingredient);
                    }
                }
                Part::Sub(sub) => walk(&sub.formula, out),
            }
        }
    }
    let mut out = Vec::new();
    walk(formula, &mut out);
    out
}

/// A product's [`CostTimeline`]; `None` when it does not exist or has no recipe.
///
/// # Errors
/// [`Error::Db`], [`Error::Corrupt`] or [`Error::Nesting`].
pub async fn timeline(
    conn: &mut PgConnection,
    product: ProductId,
) -> Result<Option<CostTimeline>, Error> {
    let Some(found) = product_recipes(conn, &[product]).await?.into_iter().next() else {
        return Ok(None);
    };
    let Some(recipe) = found.recipe else {
        return Ok(None);
    };
    let uses = version_uses(conn, recipe.recipe_id).await?;
    let mut formulas = HashMap::new();
    let mut prices = HashMap::new();
    for used in &uses {
        if formulas.contains_key(&used.version_id) {
            continue;
        }
        let formula = crate::recipes::formula(conn, used.version_id).await?;
        for ingredient in leaves(&formula) {
            if let Entry::Vacant(entry) = prices.entry(ingredient.id) {
                entry.insert(prices::history(conn, ingredient.id).await?);
            }
        }
        formulas.insert(used.version_id, formula);
    }
    Ok(Some(CostTimeline {
        dough_g_per_piece: found.dough_g_per_piece,
        uses,
        formulas,
        prices,
    }))
}

/// The [`CostTimeline::events`] of a product from `from` to `to`; empty without a recipe.
///
/// # Errors
/// As [`timeline`].
pub async fn cost_history(
    conn: &mut PgConnection,
    product: ProductId,
    from: Date,
    to: Date,
) -> Result<Vec<CostEvent>, Error> {
    Ok(timeline(conn, product)
        .await?
        .map(|timeline| timeline.events(from, to))
        .unwrap_or_default())
}
