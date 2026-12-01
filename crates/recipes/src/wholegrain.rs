//! What share of a recipe's flour is wholegrain, guessed from the ingredient names (F14).
//! Pure: no I/O.

use crate::formula::{Formula, IngredientRole, Line, Part};

/// 100% in thousandths.
const HUNDRED: u128 = 100_000;

/// Checked first: sifted flour ("bloem"), and meals that are not grain flour.
const NOT: [&str; 6] = [
    "bloem",
    "zelfrijzend",
    "maismeel",
    "rijstmeel",
    "amandelmeel",
    "griesmeel",
];

const WHOLEGRAIN: [&str; 7] = [
    "volkoren",
    "integraal",
    "wholemeal",
    "wholegrain",
    "whole wheat",
    "wholewheat",
    "whole grain",
];

/// Grains whose "…meel" is the whole grain: "tarwemeel", "roggemeel", or "meel" alone.
const MEEL_GRAINS: [&str; 13] = [
    "", "tarwe", "rogge", "spelt", "volkoren", "emmer", "einkorn", "eenkoorn", "kamut", "khorasan",
    "gerst", "haver", "boekweit",
];

/// Whether an ingredient name says wholegrain flour. In Dutch, "meel" is the whole grain
/// and "bloem" the sifted flour.
#[must_use]
pub fn is_wholegrain(name: &str) -> bool {
    let key = i18n::search_key(name).replace('-', " ");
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

/// A fraction in lowest terms; every operation is `None` on overflow.
#[derive(Debug, Clone, Copy)]
struct Frac {
    num: u128,
    den: u128,
}

impl Frac {
    const ZERO: Self = Self { num: 0, den: 1 };
    const ONE: Self = Self { num: 1, den: 1 };

    fn new(num: u128, den: u128) -> Option<Self> {
        if den == 0 {
            return None;
        }
        let g = gcd(num, den);
        Some(Self {
            num: num / g,
            den: den / g,
        })
    }

    fn times(self, num: u128, den: u128) -> Option<Self> {
        let a = gcd(self.num, den).max(1);
        let b = gcd(num, self.den).max(1);
        Self::new(
            (self.num / a).checked_mul(num / b)?,
            (self.den / b).checked_mul(den / a)?,
        )
    }

    fn plus(self, other: Self) -> Option<Self> {
        let g = gcd(self.den, other.den);
        let num = self
            .num
            .checked_mul(other.den / g)?
            .checked_add(other.num.checked_mul(self.den / g)?)?;
        Self::new(num, (self.den / g).checked_mul(other.den)?)
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

struct Sums {
    wholegrain: Frac,
    known: Frac,
    unknown: bool,
}

/// Wholegrain flour ÷ flour of a known kind, over every flour line, those in sub-recipes
/// included, in exact fractions of the percentages. A starter ingredient counts by its own
/// name when that says wholegrain; otherwise its flour is of unknown kind and left out.
/// `None` without flour of a known kind, when a sub-recipe has no weight to split, or in
/// the unlikely case that the fractions do not fit in 128 bits.
#[must_use]
pub fn share(formula: &Formula) -> Option<Wholegrain> {
    let mut sums = Sums {
        wholegrain: Frac::ZERO,
        known: Frac::ZERO,
        unknown: false,
    };
    add_up(&formula.lines, Frac::ONE, &mut sums)?;
    let (w, k) = (sums.wholegrain, sums.known);
    if k.num == 0 {
        return None;
    }
    // floor(100·W/K + ½) = floor((200·W + K) / 2K) with W = w.num/w.den, K = k.num/k.den.
    let top = w
        .num
        .checked_mul(200)?
        .checked_mul(k.den)?
        .checked_add(k.num.checked_mul(w.den)?)?;
    let bottom = k.num.checked_mul(w.den)?.checked_mul(2)?;
    Some(Wholegrain {
        percent: u32::try_from(top / bottom).ok()?,
        excludes_starter: sums.unknown,
    })
}

/// `factor`: the weight of one thousandth of a percent of these lines, in thousandths of
/// the recipe's own lines.
fn add_up(lines: &[Line], factor: Frac, sums: &mut Sums) -> Option<()> {
    for line in lines {
        let amount = factor.times(u128::from(line.pct.thousandths()), 1)?;
        match &line.part {
            Part::Ingredient(ingredient) => {
                let flour = match (ingredient.role, ingredient.hydration) {
                    (IngredientRole::Flour, _) => amount,
                    (IngredientRole::Starter, Some(hydration)) => amount.times(
                        HUNDRED,
                        HUNDRED.checked_add(u128::from(hydration.thousandths()))?,
                    )?,
                    _ => continue,
                };
                if flour.num == 0 {
                    continue;
                }
                let wholegrain = is_wholegrain(&ingredient.name);
                if ingredient.role == IngredientRole::Flour || wholegrain {
                    sums.known = sums.known.plus(flour)?;
                    if wholegrain {
                        sums.wholegrain = sums.wholegrain.plus(flour)?;
                    }
                } else {
                    sums.unknown = true;
                }
            }
            Part::Sub(sub) => {
                let sum = u128::from(sub.formula.line_sum());
                add_up(&sub.formula.lines, amount.times(1, sum)?, sums)?;
            }
        }
    }
    Some(())
}
