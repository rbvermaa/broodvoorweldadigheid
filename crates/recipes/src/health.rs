//! Formula health of a dough: main flour, hydration and salt, worked out from its lines
//! with [`Formula::analysis`] (F14a). Pure: no I/O.

use crate::formula::{
    Analysis, Formula, IngredientRole, Part, Pct, REFERENCE_GRAMS, ScaleError, Scaled,
};

/// Words that name salt as a whole word or the end of one: "zeezout", "sea salt".
const SALT: [&str; 2] = ["zout", "salt"];

/// Salts that are not table salt: baker's ammonia, curing salt, baking soda.
const NOT_SALT: [&str; 5] = [
    "hertshoorn",
    "nitriet",
    "ammonium",
    "zuiverings",
    "bicarbonaat",
];

/// Whether an ingredient name says salt.
#[must_use]
pub fn is_salt(name: &str) -> bool {
    let key = i18n::search_key(name);
    if NOT_SALT.iter().any(|word| key.contains(word)) {
        return false;
    }
    key.split(|c: char| !c.is_alphanumeric())
        .any(|word| word == "sel" || SALT.iter().any(|salt| word.ends_with(salt)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    pub analysis: Analysis,
    /// Salt ÷ the main dough's own flour; `None` without salt or own flour.
    pub salt_of_main: Option<Pct>,
    /// Salt ÷ all flour, starters and sub-recipes included; `None` without salt or flour.
    pub salt_of_all: Option<Pct>,
}

/// # Errors
/// [`ScaleError::Empty`] as for [`Formula::scale`].
pub fn of(formula: &Formula) -> Result<Health, ScaleError> {
    let analysis = formula.analysis()?;
    let scaled = formula.scale(REFERENCE_GRAMS)?;
    let main: u64 = scaled
        .iter()
        .filter(|s| matches!(&s.line.part, Part::Ingredient(i) if i.role == IngredientRole::Flour))
        .map(|s| s.grams)
        .sum();
    let all = crate::leaf_grams(&scaled).flour;
    let salt = salt_grams(&scaled);
    let share = |whole: u64| {
        (salt > 0 && whole > 0).then(|| {
            let value = (u128::from(salt) * u128::from(Pct::HUNDRED.thousandths()) * 2
                + u128::from(whole))
                / (u128::from(whole) * 2);
            Pct::from_thousandths(u32::try_from(value).unwrap_or(u32::MAX))
        })
    };
    Ok(Health {
        analysis,
        salt_of_main: share(main),
        salt_of_all: share(all),
    })
}

fn salt_grams(scaled: &[Scaled<'_>]) -> u64 {
    scaled
        .iter()
        .map(|s| match &s.line.part {
            Part::Ingredient(i) if i.role == IngredientRole::Other && is_salt(&i.name) => s.grams,
            Part::Ingredient(_) => 0,
            Part::Sub(_) => salt_grams(&s.lines),
        })
        .sum()
}
