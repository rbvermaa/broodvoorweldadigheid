//! What share of a recipe's flour is wholegrain, guessed from the ingredient names (F14).
//! Pure: no I/O.

use crate::formula::{Formula, IngredientRef, IngredientRole, Line, Part, REFERENCE_GRAMS, Scaled};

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

/// What kind of flour an ingredient brings, if any.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Wholegrain,
    Other,
    Unknown,
}

fn kind(ingredient: &IngredientRef) -> Option<Kind> {
    let wholegrain = is_wholegrain(&ingredient.name);
    match ingredient.role {
        IngredientRole::Flour | IngredientRole::Starter if wholegrain => Some(Kind::Wholegrain),
        IngredientRole::Flour => Some(Kind::Other),
        IngredientRole::Starter => Some(Kind::Unknown),
        IngredientRole::Water | IngredientRole::Other => None,
    }
}

struct Sums<T> {
    wholegrain: T,
    known: T,
    unknown: bool,
}

/// Wholegrain flour ÷ flour of a known kind, over every flour line, those in sub-recipes
/// included, rounded half up. A starter ingredient counts by its own name when that says
/// wholegrain; otherwise its flour is of unknown kind and left out. `None` without flour
/// of a known kind or when a sub-recipe has no weight to split.
#[must_use]
pub fn share(formula: &Formula) -> Option<Wholegrain> {
    exact(formula).unwrap_or_else(|| scaled(formula))
}

/// In exact fractions of the percentages; `None` when they do not fit in 128 bits.
fn exact(formula: &Formula) -> Option<Option<Wholegrain>> {
    let mut sums = Sums {
        wholegrain: Frac::ZERO,
        known: Frac::ZERO,
        unknown: false,
    };
    add_exact(&formula.lines, Frac::ONE, &mut sums)?;
    let (w, k) = (sums.wholegrain, sums.known);
    if k.num == 0 {
        return Some(None);
    }
    let ratio = w.times(k.den, k.num)?;
    // floor(100·r + ½) = floor((200·r + 1) / 2) for r = ratio.
    let top = ratio.num.checked_mul(200)?.checked_add(ratio.den)?;
    let bottom = ratio.den.checked_mul(2)?;
    Some(Some(Wholegrain {
        percent: u32::try_from(top / bottom).ok()?,
        excludes_starter: sums.unknown,
    }))
}

/// `factor`: the weight of one thousandth of a percent of these lines, in thousandths of
/// the recipe's own lines.
fn add_exact(lines: &[Line], factor: Frac, sums: &mut Sums<Frac>) -> Option<()> {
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
                match kind(ingredient) {
                    Some(Kind::Wholegrain) => {
                        sums.known = sums.known.plus(flour)?;
                        sums.wholegrain = sums.wholegrain.plus(flour)?;
                    }
                    Some(Kind::Other) => sums.known = sums.known.plus(flour)?,
                    Some(Kind::Unknown) => sums.unknown = true,
                    None => {}
                }
            }
            Part::Sub(sub) => {
                let sum = u128::from(sub.formula.line_sum());
                add_exact(&sub.formula.lines, amount.times(1, sum)?, sums)?;
            }
        }
    }
    Some(())
}

/// From whole grams at [`REFERENCE_GRAMS`]: an exact half percent may round down.
fn scaled(formula: &Formula) -> Option<Wholegrain> {
    let scaled = formula.scale(REFERENCE_GRAMS).ok()?;
    let mut sums = Sums {
        wholegrain: 0,
        known: 0,
        unknown: false,
    };
    add_grams(&scaled, &mut sums);
    if sums.known == 0 {
        return None;
    }
    let percent = (sums.wholegrain * 200 + sums.known) / (sums.known * 2);
    Some(Wholegrain {
        percent: u32::try_from(percent).ok()?,
        excludes_starter: sums.unknown,
    })
}

fn add_grams(scaled: &[Scaled<'_>], sums: &mut Sums<u128>) {
    for line in scaled {
        match &line.line.part {
            Part::Ingredient(ingredient) => {
                let flour = u128::from(ingredient.flour_and_water(line.grams).flour);
                if flour == 0 {
                    continue;
                }
                match kind(ingredient) {
                    Some(Kind::Wholegrain) => {
                        sums.known += flour;
                        sums.wholegrain += flour;
                    }
                    Some(Kind::Other) => sums.known += flour,
                    Some(Kind::Unknown) => sums.unknown = true,
                    None => {}
                }
            }
            Part::Sub(_) => add_grams(&line.lines, sums),
        }
    }
}

#[cfg(test)]
mod tests {
    use domain::IngredientId;

    use super::*;
    use crate::formula::Pct;

    fn line(name: &str, role: IngredientRole, hydration: Option<u32>, thousandths: u32) -> Line {
        Line {
            pct: Pct::from_thousandths(thousandths),
            part: Part::Ingredient(IngredientRef {
                id: IngredientId::new(1),
                name: name.to_owned(),
                role,
                hydration: hydration.map(Pct::from_thousandths),
            }),
        }
    }

    #[test]
    fn grams_give_the_same_share_away_from_a_midpoint() {
        let formula = Formula {
            lines: vec![
                line("Tarwebloem", IngredientRole::Flour, None, 62_000),
                line("Tarwemeel", IngredientRole::Flour, None, 38_000),
                line("Water", IngredientRole::Water, None, 70_000),
                line("Desem", IngredientRole::Starter, Some(100_000), 20_000),
                line("Volkoren desem", IngredientRole::Starter, Some(100_000), 0),
            ],
        };
        let expected = Some(Wholegrain {
            percent: 38,
            excludes_starter: true,
        });
        assert_eq!(scaled(&formula), expected);
        assert_eq!(exact(&formula), Some(expected));
        assert_eq!(scaled(&Formula { lines: Vec::new() }), None);
    }

    #[test]
    fn fractions_reduce_and_refuse_overflow() {
        let half = Frac::new(2, 4).unwrap();
        assert_eq!((half.num, half.den), (1, 2));
        assert!(Frac::new(1, 0).is_none());
        let big = Frac::new(u128::MAX, 1).unwrap();
        assert!(big.times(2, 1).is_none());
        assert!(big.plus(Frac::ONE).is_none());
    }
}
