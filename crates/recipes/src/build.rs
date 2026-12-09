//! What a preferment is built with on top of what the doughs use (ADR 0071): the part the
//! baker keeps back, such as the mother starter, and what sticks to the jar. Pure: no I/O.
//!
//! The dough is not touched: it gets exactly the grams its formula asks for. The extra is
//! scaled on its own from the preferment's formula, so its ingredients add up to the extra
//! exactly and sit next to the doughs on the shopping list.

use std::collections::HashMap;
use std::fmt;

use domain::{RecipeId, RecipeVersionId};

use crate::formula::{Part, Pct, RecipeKind, Scaled, SubRecipe};
use crate::needs::DoughGrams;

/// The extra of a preferment recipe: a fixed weight per bake day, or a share of what the
/// day's doughs use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildExtra {
    Grams(u32),
    /// In steps of 0.1%.
    Pct(Pct),
}

impl BuildExtra {
    pub const MAX_GRAMS: u32 = 100_000;
    pub const MAX_PCT: Pct = Pct::HUNDRED;
    const PCT_STEP: u32 = 100;

    /// `None` for 0 g or more than [`Self::MAX_GRAMS`].
    #[must_use]
    pub fn grams(grams: i64) -> Option<Self> {
        u32::try_from(grams)
            .ok()
            .filter(|g| (1..=Self::MAX_GRAMS).contains(g))
            .map(Self::Grams)
    }

    /// `None` for 0%, more than [`Self::MAX_PCT`] or between two steps of 0.1%.
    #[must_use]
    pub fn pct(thousandths: i64) -> Option<Self> {
        u32::try_from(thousandths)
            .ok()
            .filter(|t| (1..=Self::MAX_PCT.thousandths()).contains(t) && t % Self::PCT_STEP == 0)
            .map(|t| Self::Pct(Pct::from_thousandths(t)))
    }

    /// As typed: `100` or `100 g` for grams, `10%` or `12,5 %` for a percentage with at
    /// most one decimal. `None` for anything else or a value out of range.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let digits =
            |s: &str| !s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit());
        let input = input.trim();
        if let Some(percent) = input.strip_suffix('%') {
            let percent = percent.trim_end();
            let (whole, tenth) = percent.split_once([',', '.']).unwrap_or((percent, "0"));
            if !digits(whole) || !digits(tenth) || tenth.len() > 1 {
                return None;
            }
            let whole: i64 = whole.parse().ok()?;
            let tenth: i64 = tenth.parse().ok()?;
            return Self::pct(whole * 1000 + tenth * 100);
        }
        let grams = input.strip_suffix('g').map_or(input, str::trim_end);
        if !digits(grams) {
            return None;
        }
        Self::grams(grams.parse().ok()?)
    }

    /// The extra in grams when the doughs use `use_g`, a percentage rounded half up.
    #[must_use]
    pub fn of(self, use_g: u64) -> u64 {
        match self {
            Self::Grams(grams) => u64::from(grams),
            Self::Pct(pct) => {
                let exact = u128::from(use_g) * u128::from(pct.thousandths());
                u64::try_from((exact + 50_000) / 100_000).unwrap_or(u64::MAX)
            }
        }
    }
}

/// `100 g` or `12.5%`; [`BuildExtra::parse`] reads it back.
impl fmt::Display for BuildExtra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Grams(grams) => write!(f, "{grams} g"),
            Self::Pct(pct) => {
                let (whole, tenth) = (
                    pct.thousandths() / 1000,
                    pct.thousandths() % 1000 / Self::PCT_STEP,
                );
                if tenth == 0 {
                    write!(f, "{whole}%")
                } else {
                    write!(f, "{whole}.{tenth}%")
                }
            }
        }
    }
}

/// The preferments in a scaled dough with the grams the dough uses of each: every
/// sub-recipe of kind [`RecipeKind::Preferment`] at any depth, each version once, in order
/// of first appearance.
#[must_use]
pub fn uses(scaled: &[Scaled<'_>]) -> Vec<(SubRecipe, u64)> {
    let mut found: Vec<(&SubRecipe, u64)> = Vec::new();
    collect(scaled, &mut found);
    found
        .into_iter()
        .map(|(sub, grams)| (sub.clone(), grams))
        .collect()
}

fn collect<'a>(scaled: &[Scaled<'a>], found: &mut Vec<(&'a SubRecipe, u64)>) {
    for line in scaled {
        let Part::Sub(sub) = &line.line.part else {
            continue;
        };
        if sub.kind == RecipeKind::Preferment {
            match found
                .iter_mut()
                .find(|(known, _)| known.version_id == sub.version_id)
            {
                Some((_, grams)) => *grams += line.grams,
                None => found.push((sub, line.grams)),
            }
        }
        collect(&line.lines, found);
    }
}

/// Grams per dough, as (index of the dough, grams).
type Parts = Vec<(usize, u64)>;

/// One preferment to build for a bake day: what the doughs use and what is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub version_id: RecipeVersionId,
    pub recipe_id: RecipeId,
    pub name: String,
    pub version: i32,
    pub extra: BuildExtra,
    /// The grams each dough uses, as (index of the dough, grams); they add up to `use_g`.
    pub parts: Vec<(usize, u64)>,
    pub use_g: u64,
    /// The extra broken down to its ingredients; they add up to [`Self::keep_g`].
    pub keep: DoughGrams,
}

impl Build {
    #[must_use]
    pub fn keep_g(&self) -> u64 {
        self.keep.total()
    }

    /// What to build: use plus keep.
    #[must_use]
    pub fn build_g(&self) -> u64 {
        self.use_g.saturating_add(self.keep_g())
    }
}

/// The preferments with a build extra over all doughs of a day, by name (ignoring case),
/// then version. `doughs` holds per dough what [`uses`] gives; `extras` the extra per
/// preferment recipe. A version is built once for the day: a fixed extra counts once, a
/// percentage is taken of all the doughs use together. A preferment no dough uses, or
/// whose extra comes to 0 g, is left out.
#[must_use]
pub fn builds<'a, D>(doughs: D, extras: &HashMap<RecipeId, BuildExtra>) -> Vec<Build>
where
    D: IntoIterator<Item = &'a [(SubRecipe, u64)]>,
{
    let mut found: Vec<(&SubRecipe, BuildExtra, Parts)> = Vec::new();
    for (index, dough) in doughs.into_iter().enumerate() {
        for (sub, grams) in dough.iter().filter(|(_, grams)| *grams > 0) {
            let Some(&extra) = extras.get(&sub.recipe_id) else {
                continue;
            };
            match found
                .iter_mut()
                .find(|(known, _, _)| known.version_id == sub.version_id)
            {
                Some((_, _, parts)) => parts.push((index, *grams)),
                None => found.push((sub, extra, vec![(index, *grams)])),
            }
        }
    }
    let mut builds: Vec<Build> = found
        .into_iter()
        .filter_map(|(sub, extra, parts)| {
            let use_g = parts.iter().map(|(_, grams)| grams).sum();
            let keep_g = extra.of(use_g);
            if keep_g == 0 {
                return None;
            }
            Some(Build {
                version_id: sub.version_id,
                recipe_id: sub.recipe_id,
                name: sub.name.clone(),
                version: sub.version,
                extra,
                parts,
                use_g,
                keep: DoughGrams::from_formula(&sub.formula, keep_g).ok()?,
            })
        })
        .collect();
    builds.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.version_id.cmp(&b.version_id))
    });
    builds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grams_and_percentages() {
        for (typed, extra) in [
            ("100", BuildExtra::Grams(100)),
            ("100 g", BuildExtra::Grams(100)),
            (" 100g ", BuildExtra::Grams(100)),
            ("1", BuildExtra::Grams(1)),
            ("100000", BuildExtra::Grams(100_000)),
            ("10%", BuildExtra::Pct(Pct::from_thousandths(10_000))),
            ("12,5 %", BuildExtra::Pct(Pct::from_thousandths(12_500))),
            ("0.1%", BuildExtra::Pct(Pct::from_thousandths(100))),
            ("100%", BuildExtra::Pct(Pct::HUNDRED)),
            ("100.0%", BuildExtra::Pct(Pct::HUNDRED)),
        ] {
            assert_eq!(BuildExtra::parse(typed), Some(extra), "{typed}");
        }
        for refused in [
            "", "0", "0 g", "100001", "1000000", "-5", "1.5", "1,5 g", "g", "%", "0%", "0.0%",
            "100.1%", "101%", "1.25%", "1.%", ".5%", "ten", "10 %%", "1000000%",
        ] {
            assert_eq!(BuildExtra::parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn bounds() {
        assert_eq!(BuildExtra::grams(0), None);
        assert_eq!(BuildExtra::grams(-1), None);
        assert_eq!(BuildExtra::grams(1), Some(BuildExtra::Grams(1)));
        assert_eq!(BuildExtra::grams(100_001), None);
        assert_eq!(BuildExtra::pct(0), None);
        assert_eq!(BuildExtra::pct(-100), None);
        assert_eq!(BuildExtra::pct(150), None);
        assert_eq!(BuildExtra::pct(100_100), None);
        assert_eq!(
            BuildExtra::pct(100_000),
            Some(BuildExtra::Pct(Pct::HUNDRED))
        );
    }

    #[test]
    fn shows_what_parses_back() {
        for extra in [
            BuildExtra::Grams(1),
            BuildExtra::Grams(100),
            BuildExtra::Grams(100_000),
            BuildExtra::Pct(Pct::from_thousandths(100)),
            BuildExtra::Pct(Pct::from_thousandths(12_500)),
            BuildExtra::Pct(Pct::HUNDRED),
        ] {
            assert_eq!(BuildExtra::parse(&extra.to_string()), Some(extra));
        }
        assert_eq!(BuildExtra::Grams(100).to_string(), "100 g");
        assert_eq!(
            BuildExtra::Pct(Pct::from_thousandths(12_500)).to_string(),
            "12.5%"
        );
        assert_eq!(
            BuildExtra::Pct(Pct::from_thousandths(10_000)).to_string(),
            "10%"
        );
    }

    #[test]
    fn a_percentage_rounds_half_up_and_grams_stay() {
        let ten = BuildExtra::Pct(Pct::from_thousandths(10_000));
        assert_eq!(ten.of(1856), 186);
        assert_eq!(ten.of(1854), 185);
        assert_eq!(ten.of(1855), 186);
        assert_eq!(ten.of(4), 0);
        assert_eq!(ten.of(5), 1);
        assert_eq!(BuildExtra::Grams(100).of(0), 100);
        assert_eq!(BuildExtra::Grams(100).of(1856), 100);
        assert_eq!(BuildExtra::Pct(Pct::HUNDRED).of(u64::MAX), u64::MAX);
    }
}
