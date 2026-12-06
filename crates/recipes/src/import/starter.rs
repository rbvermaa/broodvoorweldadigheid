//! Starter types on import (F20, ADR 0061 "Preferment as a starter ingredient"): a
//! sourdough preferment section as one starter ingredient, and the grain and hydration a
//! starter line's name says. Every number is one that was read, or integer arithmetic on
//! those; the model never works one out.

use domain::IngredientId;
use i18n::search_key;

use super::{ExtractLine, Match, ProposedLine, matching, parse};
use crate::formula::{IngredientRole, MAX_STARTER_HYDRATION, Pct};
use crate::ingredients::Ingredient;

/// An existing starter fits when its hydration is at most this far from the one wanted, in
/// thousandths: five percentage points.
pub const HYDRATION_TOLERANCE: u32 = 5_000;

/// What "stiff" and "liquid" stand for when no number is given, in thousandths.
const STIFF: u32 = 50_000;
const LIQUID: u32 = 100_000;

/// A hydration this close to [`STIFF`] or [`LIQUID`] is called that in a proposed name.
const STYLE_BAND: u32 = 10_000;

const STIFF_WORDS: [&str; 7] = ["stiff", "firm", "vast", "vaste", "stijf", "stijve", "madre"];
const LIQUID_WORDS: [&str; 3] = ["liquid", "vloeibaar", "vloeibare"];
const MILK_WORDS: [&str; 2] = ["melk", "milk"];

/// Section titles of a yeasted preferment: its own recipe unless the baker says otherwise.
const YEASTED_WORDS: [&str; 2] = ["poolish", "biga"];

const WHEAT: &str = "wheat";

/// The grain of a starter and whether it is wholegrain. A name without a grain word is
/// plain wheat; `grain` is `None` when the name has two grains or one that is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Kind {
    grain: Option<&'static str>,
    wholegrain: bool,
}

impl Kind {
    fn of(name: &str) -> Self {
        match matching::grain(name) {
            Some((grain, wholegrain)) => Self {
                grain: Some(grain.unwrap_or(WHEAT)),
                wholegrain,
            },
            None => Self {
                grain: None,
                wholegrain: false,
            },
        }
    }
}

/// A sourdough preferment section as a starter ingredient: what was worked out from its
/// flour and water, and the ingredient proposed for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StarterProposal {
    /// The canonical grain with the most flour by weight, the first listed on a tie;
    /// flour without a grain word is wheat. `None` when that flour's grain is not clear.
    pub grain: Option<&'static str>,
    /// More than half of the flour by weight is wholegrain.
    pub wholegrain: bool,
    /// The section's water ÷ its flour, rounded half up to 0.1%. A starter the section is
    /// fed with counts for neither.
    pub hydration: Pct,
    /// The section has a starter line of its own, left out of grain and hydration.
    pub seed: bool,
    /// The existing starter of this grain whose hydration is closest, within
    /// [`HYDRATION_TOLERANCE`], with its hydration.
    pub existing: Option<(IngredientId, Pct)>,
    /// The name proposed for a new starter ingredient.
    pub name: String,
    /// Whether "starter ingredient" is the choice proposed, not "own recipe".
    pub default: bool,
}

impl StarterProposal {
    /// A line that uses the section, as a line of the starter ingredient: the same text,
    /// grams and percentage.
    #[must_use]
    pub fn line(&self, line: &ProposedLine) -> ProposedLine {
        ProposedLine {
            matched: match self.existing {
                Some((id, _)) => Match::Existing(id),
                None => Match::New {
                    name: self.name.clone(),
                },
            },
            role: IngredientRole::Starter,
            hydration: Some(self.existing.map_or(self.hydration, |(_, stored)| stored)),
            ..line.clone()
        }
    }
}

/// The name for a new starter of this grain and hydration: "Liquid levain" and "Stiff
/// levain" for plain wheat, the grain in the name otherwise ("Rye starter", "Whole wheat
/// stiff starter"), and the hydration when it is neither about 50% nor about 100%.
#[must_use]
pub fn starter_name(grain: Option<&str>, wholegrain: bool, hydration: Pct) -> String {
    let near = |style: u32| hydration.thousandths().abs_diff(style) <= STYLE_BAND;
    let pct = pct_text(hydration);
    let grain = grain.unwrap_or(WHEAT);
    if grain == WHEAT && !wholegrain {
        return if near(LIQUID) {
            "Liquid levain".to_owned()
        } else if near(STIFF) {
            "Stiff levain".to_owned()
        } else {
            format!("Levain {pct}")
        };
    }
    let mut label = if wholegrain {
        // Names `wholegrain::is_wholegrain` knows, so the starter's flour counts as such.
        if grain == WHEAT {
            "Whole wheat".to_owned()
        } else {
            format!("Wholemeal {grain}")
        }
    } else {
        let mut chars = grain.chars();
        chars.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(chars).collect()
        })
    };
    if near(LIQUID) {
        label.push_str(" starter");
    } else if near(STIFF) {
        label.push_str(" stiff starter");
    } else {
        label.push_str(" starter ");
        label.push_str(&pct);
    }
    label
}

/// A percentage with at most one decimal, such as "80%" or "72.5%".
fn pct_text(pct: Pct) -> String {
    let tenths = pct.tenths();
    match tenths % 10 {
        0 => format!("{}%", tenths / 10),
        digit => format!("{}.{digit}%", tenths / 10),
    }
}

/// The existing starter of `kind` to use: with `wanted`, the one whose hydration is
/// closest, within [`HYDRATION_TOLERANCE`], the first on a tie; without, the only starter
/// of that kind. Starters of another grain, or of a grain that is not clear, never fit.
pub(super) fn existing(
    kind: Kind,
    wanted: Option<Pct>,
    ingredients: &[Ingredient],
) -> Option<(&Ingredient, Pct)> {
    kind.grain?;
    let mut same = ingredients.iter().filter_map(|ingredient| {
        let hydration = ingredient.hydration?;
        (ingredient.role == IngredientRole::Starter && Kind::of(&ingredient.name) == kind)
            .then_some((ingredient, hydration))
    });
    match wanted {
        Some(wanted) => {
            let off = |hydration: Pct| hydration.thousandths().abs_diff(wanted.thousandths());
            same.filter(|(_, hydration)| off(*hydration) <= HYDRATION_TOLERANCE)
                .min_by_key(|(_, hydration)| off(*hydration))
        }
        None => match (same.next(), same.next()) {
            (Some(only), None) => Some(only),
            _ => None,
        },
    }
}

/// What a starter line's name says about its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hints {
    pub(super) kind: Kind,
    /// The name has a grain word, a "stiff" or "liquid" word, or a hydration.
    pub(super) typed: bool,
    /// A percentage in the name, such as the 100 in "liquid levain 100%", or else 50% for
    /// "stiff" and 100% for "liquid". The name is not where a hydration is printed for
    /// sure, so it is never used without saying so.
    pub(super) assumed: Option<Pct>,
}

pub(super) fn hints(line: &ExtractLine) -> Hints {
    let key = search_key(&line.name);
    let words: Vec<&str> = key
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let says = |list: &[&str]| words.iter().any(|word| list.contains(word));
    let assumed = name_pct(&line.name).or_else(|| {
        if says(&STIFF_WORDS) {
            Some(Pct::from_thousandths(STIFF))
        } else if says(&LIQUID_WORDS) {
            Some(Pct::from_thousandths(LIQUID))
        } else {
            None
        }
    });
    Hints {
        kind: Kind::of(&line.name),
        typed: !plain(&line.name) || assumed.is_some(),
        assumed,
    }
}

/// The number before the first `%` in a name, when it is a hydration a starter can have.
fn name_pct(name: &str) -> Option<Pct> {
    let before = name[..name.find('%')?].trim_end();
    let start = before
        .rfind(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.'))
        .map_or(0, |at| {
            at + before[at..].chars().next().map_or(1, char::len_utf8)
        });
    parse(&before[start..])
        .and_then(|number| number.thousandths(1))
        .and_then(|thousandths| u32::try_from(thousandths).ok())
        .map(Pct::from_thousandths)
        .filter(|pct| *pct <= MAX_STARTER_HYDRATION)
}

/// The starter ingredient a preferment section stands for, when its lines are only flour,
/// water and starters it is fed with, and its flour and water all have grams, or else all
/// a percentage that was read. `None` with anything else in it, such as yeast, salt, milk
/// or another section.
pub(super) fn of_section(
    title: &str,
    lines: &[(ProposedLine, Option<Pct>)],
    ingredients: &[Ingredient],
) -> Option<StarterProposal> {
    let mut flours: Vec<(&ProposedLine, Option<Pct>)> = Vec::new();
    let mut waters: Vec<(&ProposedLine, Option<Pct>)> = Vec::new();
    let mut seed = false;
    for (line, read) in lines {
        match (&line.matched, line.role) {
            (Match::Section(_), _) | (_, IngredientRole::Other) => return None,
            (_, IngredientRole::Flour) => flours.push((line, *read)),
            (_, IngredientRole::Water) if is_milk(&line.name) => return None,
            (_, IngredientRole::Water) => waters.push((line, *read)),
            (_, IngredientRole::Starter) => seed = true,
        }
    }
    let in_grams = flours
        .iter()
        .chain(&waters)
        .all(|(line, _)| line.grams_x1000.is_some());
    let weight = |(line, read): &(&ProposedLine, Option<Pct>)| {
        if in_grams {
            line.grams_x1000
        } else {
            read.map(|pct| u64::from(pct.thousandths()))
        }
    };
    let sum = |lines: &[(&ProposedLine, Option<Pct>)]| {
        lines
            .iter()
            .try_fold(0u64, |sum, line| sum.checked_add(weight(line)?))
    };
    let (flour, water) = (sum(&flours)?, sum(&waters)?);
    if flour == 0 || water == 0 {
        return None;
    }
    // Tenths of a percent, rounded half up.
    let tenths = (u128::from(water) * 2_000 + u128::from(flour)) / (u128::from(flour) * 2);
    let hydration = u32::try_from(tenths)
        .ok()
        .and_then(|tenths| tenths.checked_mul(100))
        .map(Pct::from_thousandths)
        .filter(|pct| *pct <= MAX_STARTER_HYDRATION)?;

    let kinds: Vec<(Kind, u64)> = flours
        .iter()
        .map(|flour| (flour_kind(flour.0, ingredients), weight(flour).unwrap_or(0)))
        .collect();
    let mut grains: Vec<(Option<&'static str>, u64)> = Vec::new();
    for (kind, weight) in &kinds {
        match grains.iter_mut().find(|(grain, _)| *grain == kind.grain) {
            Some((_, sum)) => *sum = sum.saturating_add(*weight),
            None => grains.push((kind.grain, *weight)),
        }
    }
    let most = grains.iter().map(|(_, weight)| *weight).max()?;
    let grain = grains.iter().find(|(_, weight)| *weight == most)?.0;
    let whole: u64 = kinds
        .iter()
        .filter(|(kind, _)| kind.wholegrain)
        .map(|(_, weight)| *weight)
        .fold(0, u64::saturating_add);
    let kind = Kind {
        grain,
        wholegrain: u128::from(whole) * 2 > u128::from(flour),
    };
    let title = search_key(title);
    let mut name = starter_name(kind.grain, kind.wholegrain, hydration);
    // Taken by a starter that does not fit: the hydration tells them apart.
    if ingredients
        .iter()
        .any(|ingredient| search_key(&ingredient.name) == search_key(&name))
    {
        name = format!("{name} {}", pct_text(hydration));
    }
    Some(StarterProposal {
        grain: kind.grain,
        wholegrain: kind.wholegrain,
        hydration,
        seed,
        existing: existing(kind, Some(hydration), ingredients)
            .map(|(ingredient, stored)| (ingredient.id, stored)),
        name,
        default: !YEASTED_WORDS.iter().any(|word| title.contains(word)),
    })
}

/// The kind of a flour line: from the name as read, or else, when that has no grain word,
/// from the name of the ingredient it matched.
fn flour_kind(line: &ProposedLine, ingredients: &[Ingredient]) -> Kind {
    let read = Kind::of(&line.name);
    if matching::grain(&line.name).is_none_or(|(grain, _)| grain.is_some()) {
        return read;
    }
    let Match::Existing(id) = line.matched else {
        return read;
    };
    ingredients
        .iter()
        .find(|ingredient| ingredient.id == id)
        .map_or(read, |ingredient| {
            let stored = Kind::of(&ingredient.name);
            Kind {
                grain: stored.grain,
                wholegrain: read.wholegrain || stored.wholegrain,
            }
        })
}

fn is_milk(name: &str) -> bool {
    search_key(name)
        .split_whitespace()
        .last()
        .is_some_and(|last| MILK_WORDS.iter().any(|word| last.ends_with(word)))
}

/// No grain word and no wholegrain word: nothing in the name says which starter.
fn plain(name: &str) -> bool {
    matching::grain(name) == Some((None, false))
}

/// Whether a starter line named `name` can be the starter of a section: it names the same
/// grain, or none.
pub(super) fn stands_for(name: &str, starter: &StarterProposal) -> bool {
    let kind = Kind::of(name);
    plain(name) || (kind.grain, kind.wholegrain) == (starter.grain, starter.wholegrain)
}
