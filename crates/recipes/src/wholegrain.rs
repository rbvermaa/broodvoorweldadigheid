//! What share of a recipe's flour is wholegrain, guessed from the ingredient names (F14).
//! Pure: no I/O.

use crate::formula::{Formula, IngredientRole, Part, REFERENCE_GRAMS, Scaled};

/// Checked first: sifted flour ("bloem"), and meals that are not grain flour.
const NOT: [&str; 6] = [
    "bloem",
    "zelfrijzend",
    "maismeel",
    "rijstmeel",
    "amandelmeel",
    "griesmeel",
];

const WHOLEGRAIN: [&str; 6] = [
    "volkoren",
    "integraal",
    "wholemeal",
    "wholegrain",
    "whole wheat",
    "wholewheat",
];

/// Grains whose "…meel" is the whole grain: "tarwemeel", "roggemeel", or "meel" alone.
const MEEL_GRAINS: [&str; 11] = [
    "", "tarwe", "rogge", "spelt", "volkoren", "emmer", "einkorn", "eenkoorn", "kamut", "khorasan",
    "gerst",
];

/// Whether an ingredient name says wholegrain flour. In Dutch, "meel" is the whole grain
/// and "bloem" the sifted flour.
#[must_use]
pub fn is_wholegrain(name: &str) -> bool {
    let key = i18n::search_key(name);
    if NOT.iter().any(|word| key.contains(word)) {
        return false;
    }
    WHOLEGRAIN.iter().any(|word| key.contains(word))
        || key
            .split(|c: char| !c.is_alphanumeric())
            .filter_map(|word| word.strip_suffix("meel"))
            .any(|grain| MEEL_GRAINS.contains(&grain))
}

/// The wholegrain share of a recipe's flour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wholegrain {
    /// Rounded half up to a whole percent.
    pub percent: u32,
    /// Starter ingredients brought flour of unknown kind, which is not in the share.
    pub excludes_starter: bool,
}

#[derive(Default)]
struct Grams {
    wholegrain: u128,
    known: u128,
    unknown: u128,
}

/// Wholegrain flour ÷ flour of a known kind, over every flour line, those in sub-recipes
/// included. A starter ingredient counts by its own name when that says wholegrain;
/// otherwise its flour is of unknown kind and left out. `None` without
/// flour of a known kind or when the recipe cannot be weighed.
#[must_use]
pub fn share(formula: &Formula) -> Option<Wholegrain> {
    let scaled = formula.scale(REFERENCE_GRAMS).ok()?;
    let mut grams = Grams::default();
    add_up(&scaled, &mut grams);
    if grams.known == 0 {
        return None;
    }
    let percent = (grams.wholegrain * 200 + grams.known) / (grams.known * 2);
    Some(Wholegrain {
        percent: u32::try_from(percent).unwrap_or(u32::MAX),
        excludes_starter: grams.unknown > 0,
    })
}

fn add_up(scaled: &[Scaled<'_>], grams: &mut Grams) {
    for line in scaled {
        match &line.line.part {
            Part::Ingredient(ingredient) => {
                let flour = u128::from(ingredient.flour_and_water(line.grams).flour);
                match ingredient.role {
                    IngredientRole::Flour => {
                        grams.known += flour;
                        if is_wholegrain(&ingredient.name) {
                            grams.wholegrain += flour;
                        }
                    }
                    IngredientRole::Starter if is_wholegrain(&ingredient.name) => {
                        grams.known += flour;
                        grams.wholegrain += flour;
                    }
                    IngredientRole::Starter => grams.unknown += flour,
                    IngredientRole::Water | IngredientRole::Other => {}
                }
            }
            Part::Sub(_) => add_up(&line.lines, grams),
        }
    }
}
