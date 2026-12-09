//! Weights of small lines in tenths of a gram, for display only (ADR 0037, "Tenths of a
//! gram"). Scaling stays in whole grams; this works out each line's exact share of the
//! dough so a line under [`FINE_BELOW_G`] can show as 0.5 g instead of 1 g or 0 g.
//! Pure: no I/O.

use crate::formula::{Formula, IngredientRef, Line, Part, ScaleError};

/// Lines whose exact share is below this many grams show in tenths of a gram.
pub const FINE_BELOW_G: u64 = 20;

const MICROGRAMS_PER_G: u64 = 1_000_000;
const MICROGRAMS_PER_TENTH: u64 = 100_000;

/// A line's exact share of the dough in micrograms, rounded half up per level, with its
/// sub-recipe lines in the same order as [`Formula::scale`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exact {
    pub micrograms: u64,
    pub lines: Vec<Exact>,
}

/// How a line's weight shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// Whole grams from [`Formula::scale`].
    Grams(u64),
    /// Tenths of a gram, at least 1.
    Tenths(u64),
    /// Above 0 but under 0.05 g.
    UnderTenth,
}

/// The exact share of every line in a dough of `grams`.
///
/// # Errors
/// [`ScaleError::Empty`] as for [`Formula::scale`].
pub fn exact(formula: &Formula, grams: u64) -> Result<Vec<Exact>, ScaleError> {
    exact_lines(
        &formula.lines,
        u128::from(grams) * u128::from(MICROGRAMS_PER_G),
        None,
    )
}

fn exact_lines(
    lines: &[Line],
    micrograms: u128,
    owner: Option<domain::RecipeVersionId>,
) -> Result<Vec<Exact>, ScaleError> {
    let sum: u128 = lines
        .iter()
        .map(|line| u128::from(line.pct.thousandths()))
        .sum();
    if sum == 0 {
        return Err(ScaleError::Empty(owner));
    }
    lines
        .iter()
        .map(|line| {
            let pct = u128::from(line.pct.thousandths());
            let share = (micrograms * pct * 2 + sum) / (sum * 2);
            let share = if pct > 0 && micrograms > 0 {
                share.max(1)
            } else {
                share
            };
            let lines = match &line.part {
                Part::Ingredient(_) => Vec::new(),
                Part::Sub(sub) => exact_lines(&sub.formula.lines, share, Some(sub.version_id))?,
            };
            Ok(Exact {
                micrograms: u64::try_from(share).unwrap_or(u64::MAX),
                lines,
            })
        })
        .collect()
}

/// Micrograms per ingredient over all levels, in the order of [`crate::ingredient_totals`].
#[must_use]
pub fn totals<'a>(formula: &'a Formula, exact: &[Exact]) -> Vec<(&'a IngredientRef, u64)> {
    let mut totals: Vec<(&IngredientRef, u64)> = Vec::new();
    collect(&formula.lines, exact, &mut totals);
    totals
}

fn collect<'a>(lines: &'a [Line], exact: &[Exact], totals: &mut Vec<(&'a IngredientRef, u64)>) {
    for (line, exact) in lines.iter().zip(exact) {
        match &line.part {
            Part::Ingredient(ingredient) => {
                match totals
                    .iter_mut()
                    .find(|(known, _)| known.id == ingredient.id)
                {
                    Some((_, micrograms)) => *micrograms += exact.micrograms,
                    None => totals.push((ingredient, exact.micrograms)),
                }
            }
            Part::Sub(sub) => collect(&sub.formula.lines, &exact.lines, totals),
        }
    }
}

/// How to show a line of `grams` whole grams whose exact share is `micrograms`: tenths of
/// a gram below [`FINE_BELOW_G`], never 0 for a line above 0, else the whole grams.
#[must_use]
pub const fn weight(grams: u64, micrograms: u64) -> Weight {
    if micrograms == 0 || micrograms >= FINE_BELOW_G * MICROGRAMS_PER_G {
        return Weight::Grams(grams);
    }
    let tenths = (micrograms + MICROGRAMS_PER_TENTH / 2) / MICROGRAMS_PER_TENTH;
    if tenths == 0 {
        Weight::UnderTenth
    } else {
        Weight::Tenths(tenths)
    }
}
