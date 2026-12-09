//! Cost history per product (F16a, ADR 0059): when its standard cost per piece changed and
//! why, worked out from the price history and the recipe's versions. Nothing is stored per
//! event.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use domain::{IngredientId, Money, ProductId, RecipeId, RecipeVersionId, in_bakery_time};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::PgConnection;

use crate::Error;
use crate::cost::{Fallbacks, PieceCost, Prices, UnitPrice};
use crate::formula::{Formula, IngredientRef, Part};
use crate::needs::product_recipes;
use crate::prices::{self, Price};
use crate::recipes::Version;

/// A recipe version in use from a time on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionUse {
    pub version_id: RecipeVersionId,
    pub version: i32,
    /// `None`: in use from the start.
    pub from: Option<Timestamp>,
    /// From the approximation before the first recorded switch (ADR 0059), not from a
    /// recorded switch.
    pub approximate: bool,
}

impl VersionUse {
    /// The day in Europe/Amsterdam from which it counts; `None` for from the start.
    #[must_use]
    pub fn from_date(&self) -> Option<Date> {
        self.from.map(|at| in_bakery_time(at).date())
    }
}

/// The versions a recipe had in use, the first first, ending with its current version.
///
/// Each switch made with [`crate::recipes::set_current`] counts from when it was made
/// ([`crate::recipes::taken_into_use`]). What was in use before the first recorded switch,
/// or all along for a recipe never switched since recording started, is approximated
/// (ADR 0059): the frozen versions up to the one then current, each from when it was
/// frozen, the first from the start; a draft then current counts from the start on its
/// own, and so does a version frozen only after the first recorded switch replaced it.
///
/// # Errors
/// [`Error::NotFound`] for an unknown recipe; [`Error::Db`] or [`Error::Corrupt`].
pub async fn version_uses(
    conn: &mut PgConnection,
    recipe: RecipeId,
) -> Result<Vec<VersionUse>, Error> {
    let Some(current) = crate::recipes::get(conn, recipe).await?.current_version_id else {
        return Ok(Vec::new());
    };
    let versions = crate::recipes::versions(conn, recipe).await?;
    let find = |id: RecipeVersionId| {
        versions
            .iter()
            .find(|v| v.id == id)
            .ok_or_else(|| Error::Corrupt("current version of another recipe".to_owned()))
    };
    let current = find(current)?;
    let recorded = crate::recipes::taken_into_use(conn, recipe).await?;
    let Some(first) = recorded.first() else {
        return Ok(approximate_uses(&versions, current));
    };
    let mut uses: Vec<VersionUse> = match first.replaced {
        Some(earlier) => {
            let earlier = find(earlier)?;
            let guessed = approximate_uses(&versions, earlier);
            if guessed
                .last()
                .is_some_and(|last| last.from.is_none_or(|from| from < first.at))
            {
                guessed
            } else {
                vec![VersionUse {
                    version_id: earlier.id,
                    version: earlier.version,
                    from: None,
                    approximate: true,
                }]
            }
        }
        None => Vec::new(),
    };
    uses.extend(recorded.iter().map(|taken| VersionUse {
        version_id: taken.version_id,
        version: taken.version,
        from: Some(taken.at),
        approximate: false,
    }));
    Ok(uses)
}

fn approximate_uses(versions: &[Version], current: &Version) -> Vec<VersionUse> {
    let mut frozen: Vec<&Version> = versions
        .iter()
        .filter(|v| v.version <= current.version && v.frozen_at.is_some())
        .collect();
    if current.frozen_at.is_none() {
        frozen = vec![current];
    }
    frozen.sort_by_key(|v| v.version);
    frozen
        .iter()
        .enumerate()
        .map(|(index, v)| VersionUse {
            version_id: v.id,
            version: v.version,
            from: if index == 0 { None } else { v.frozen_at },
            approximate: true,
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
        /// As [`VersionUse::approximate`]: the day is a guess.
        approximate: bool,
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
    /// What prices water and starters fed with a flour without a price of their own; the
    /// flours of those starters are in `prices`.
    pub fallbacks: Fallbacks,
}

impl CostTimeline {
    /// The version in use on `date`: the last one put in use on or before that day.
    #[must_use]
    pub fn version_on(&self, date: Date) -> Option<&VersionUse> {
        self.uses
            .iter()
            .rfind(|used| used.from_date().is_none_or(|from| from <= date))
    }

    /// The prices valid on `date`, by the rule of [`prices::valid_on`], with the
    /// [`Fallbacks`] as [`prices::prices_on`] fills them in.
    #[must_use]
    pub fn prices_on(&self, date: Date) -> Prices {
        let mut prices = self
            .prices
            .iter()
            .filter_map(|(id, history)| {
                history
                    .iter()
                    .find(|price| price.valid_from <= date)
                    .map(|price| (*id, price.price))
            })
            .collect();
        self.fallbacks.fill(&mut prices);
        prices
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
                approximate: used.approximate,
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
    let fallbacks = crate::ingredients::fallbacks(conn).await?;
    let mut formulas = HashMap::new();
    let mut prices = HashMap::new();
    for used in &uses {
        if formulas.contains_key(&used.version_id) {
            continue;
        }
        let formula = crate::recipes::formula(conn, used.version_id).await?;
        for ingredient in leaves(&formula) {
            let flour = fallbacks
                .starters
                .get(&ingredient.id)
                .map(|(flour, _)| *flour);
            for id in [Some(ingredient.id), flour].into_iter().flatten() {
                if let Entry::Vacant(entry) = prices.entry(id) {
                    entry.insert(prices::history(conn, id).await?);
                }
            }
        }
        formulas.insert(used.version_id, formula);
    }
    Ok(Some(CostTimeline {
        dough_g_per_piece: found.dough_g_per_piece,
        uses,
        formulas,
        prices,
        fallbacks,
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
