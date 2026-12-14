//! Turns what was read from a recipe photo into a draft proposal the baker checks (F20).
//! Pure: no I/O. Every number in a proposal is a number that was read, or integer
//! arithmetic on those numbers: grams from the amount and its unit, baker's percentages
//! against the main-dough flour (ADR 0053), rounded with the flour at exactly 100%
//! ([`flour::round_steps`]). A recipe with sections, such as a starter, a dough and a
//! filling, becomes one draft per section ([`propose_recipes`]).

use domain::IngredientId;
use i18n::search_key;

use crate::flour::{self, Share};
use crate::formula::{IngredientRole, MAX_STARTER_HYDRATION, Pct, RecipeKind, pct_for_grams};
use crate::ingredients::Ingredient;
use crate::recipes::MAX_LINE_PCT;

mod matching;
mod sections;
mod starter;
mod totals;

use matching::Found;
pub use matching::ingredient_search_terms;
pub use sections::{Proposal, SectionProposal, propose_recipes, section_kind};
pub use starter::{HYDRATION_TOLERANCE, StarterProposal, starter_name};
pub use totals::{Total, weight_as_read, weight_differs};

const HUNDRED: u64 = Pct::HUNDRED.thousandths() as u64;

/// A read percentage that differs from the one the grams give by more than this, in
/// thousandths, is flagged: one percentage point.
const PCT_TOLERANCE: u32 = 1_000;

const STARTER_WORDS: [&str; 4] = ["levain", "desem", "starter", "poolish"];
const WATER_WORDS: [&str; 3] = ["water", "melk", "milk"];

/// Words and phrases for an amount that cannot be measured, after `search_key`.
const VAGUE_AMOUNTS: [&str; 31] = [
    "a little",
    "some",
    "snufje",
    "snufjes",
    "snuf",
    "mespunt",
    "mespuntje",
    "beetje",
    "scheutje",
    "scheut",
    "handje",
    "handjevol",
    "handvol",
    "klontje",
    "klont",
    "eigroot",
    "ter grootte van",
    "naar smaak",
    "naar behoefte",
    "naar wens",
    "pinch",
    "dash",
    "splash",
    "handful",
    "knob",
    "egg sized",
    "walnut sized",
    "size of",
    "to taste",
    "as needed",
    "as required",
];

/// Counts written as words, such as "twee eieren" or "half a lemon", after `search_key`.
const NUMBER_WORDS: [&str; 28] = [
    "een",
    "twee",
    "drie",
    "vier",
    "vijf",
    "zes",
    "zeven",
    "acht",
    "negen",
    "tien",
    "twaalf",
    "half",
    "halve",
    "anderhalf",
    "a",
    "an",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "twelve",
    "dozen",
];

/// A recipe as read from photos, before any arithmetic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extract {
    pub name: String,
    pub kind: Option<RecipeKind>,
    /// The yield as written, such as "makes eight 121-gram buns".
    pub yield_text: Option<String>,
    /// The dough weight in grams as read, such as `"1.920"`.
    pub dough_weight_g: Option<String>,
    /// The headings in order. Empty: the headings the lines are under, if any.
    pub sections: Vec<Section>,
    pub lines: Vec<ExtractLine>,
    pub steps: Vec<String>,
    pub notes: Option<String>,
}

/// A heading of the recipe as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub hint: SectionHint,
    /// The text under a note heading.
    pub text: Option<String>,
}

/// What the model took a section for. A note is text only, such as timing or equipment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionHint {
    Starter,
    Dough,
    Filling,
    Topping,
    Other,
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractLine {
    /// The whole line as read, such as `"1 kg tarwebloem"`.
    pub text: String,
    pub name: String,
    /// The number as read, such as `"1"`, `"2,5"` or `"1.000"`.
    pub amount: Option<String>,
    pub unit: Unit,
    /// A percentage printed next to a weight, such as the `70` in `"700 g water (70%)"`.
    pub pct: Option<String>,
    pub role_hint: IngredientRole,
    /// The part of the recipe the line is under, such as `"Desem"`.
    pub section: Option<String>,
    /// The title of another section this line uses, such as for "starter (above)".
    pub refers_to: Option<String>,
    /// A starter's hydration as read, in percent.
    pub hydration_pct: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unit {
    G,
    Kg,
    Ml,
    L,
    Pct,
    Pcs,
    El,
    Tl,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Match {
    Existing(IngredientId),
    New {
        name: String,
    },
    /// The recipe proposed for another section, by its index in [`Proposal::sections`]:
    /// a sub-recipe line.
    Section(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftProposal {
    pub name: String,
    pub kind: Option<RecipeKind>,
    /// The dough weight as read, or else the sum of the lines when every line has grams.
    pub dough_grams_x1000: Option<u64>,
    /// The dough weight the photo prints, when it could be read. Only compared with the
    /// lines (see [`DraftProposal::total`]).
    pub printed_grams_x1000: Option<u64>,
    pub lines: Vec<ProposedLine>,
    pub steps: Vec<String>,
    pub notes: Option<String>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedLine {
    pub text: String,
    /// The ingredient name as read, or the title of the section a link uses.
    pub name: String,
    pub section: Option<String>,
    pub matched: Match,
    /// An existing ingredient's role, or else the one read.
    pub role: IngredientRole,
    /// A starter's hydration: an existing ingredient's, or else the one read.
    pub hydration: Option<Pct>,
    /// Thousandths of a gram; `None` when the unit is not a weight.
    pub grams_x1000: Option<u64>,
    pub pct: Option<Pct>,
    pub warnings: Vec<LineWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineWarning {
    /// No number, or one that is not a plain decimal (a fraction, a range).
    AmountUnreadable,
    /// `"1.000"` or `"1,250"`: read the Dutch way, `.` for thousands and `,` for decimals.
    AmbiguousNumber,
    /// A spoon, a piece, a volume of something other than water or milk: not guessed.
    NotAWeight(Unit),
    /// Neither grams against the main flour nor a percentage that was read.
    NoPct,
    /// A percentage next to a weight that is not a plain decimal.
    PctUnreadable,
    /// The read percentage differs by more than one point from the one the grams give.
    PctDiffers { read: Pct, computed: Pct },
    /// 0% or above 1000%: a draft line cannot hold it.
    PctOutOfRange,
    /// No existing ingredient has this name: a new one is proposed.
    NoMatch,
    /// More than one existing ingredient has these words.
    AmbiguousMatch,
    /// Matched by a similar name, not the same words: the baker checks it.
    SimilarName { ingredient_name: String },
    /// The existing ingredient has another role than the one read.
    RoleDiffers {
        read: IngredientRole,
        ingredient: IngredientRole,
    },
    /// A new starter without a hydration that was read.
    StarterNoHydration,
    /// A new starter called "stiff" or "liquid" without a number: 50% or 100% is filled in
    /// for the baker to check.
    StarterHydrationAssumed { hydration: Pct },
    /// The starter and its hydration come from the one starter section no line uses.
    StarterFromSection { title: String },
    /// A hydration that is not a number from 0 to 500%.
    HydrationUnreadable,
    /// The existing starter has another hydration than the one read.
    HydrationDiffers { read: Pct, ingredient: Pct },
    /// The line uses another section, but none fits: it stays an ingredient line.
    UnresolvedReference { to: String },
    /// The line says "a pinch", "an egg-sized piece", "to taste" and the like, or an amount
    /// was read for a line without a number. A read amount without a number in the line is
    /// not turned into grams: it is most likely made up.
    AmountNotMeasurable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The main-dough flour added up to `from`; it was scaled to exactly 100%.
    FlourRescaled {
        from: Pct,
    },
    /// No flour line in the main dough: the percentages are of the flour in its starters,
    /// or else of the line printed as 100%, or shares of the weight.
    NoMainFlour,
    DoughWeightUnreadable,
    /// `"1.920"` or `"1,920"`: read the Dutch way, as for [`LineWarning::AmbiguousNumber`].
    DoughWeightAmbiguous,
}

/// `None` when a line has no grams or the sum does not fit.
fn sum_grams<'a>(mut lines: impl Iterator<Item = &'a ProposedLine>) -> Option<u64> {
    lines.try_fold(0u64, |sum, line| sum.checked_add(line.grams_x1000?))
}

/// The flour in the starter lines, from their grams and hydration. `None` when one has no
/// grams or no hydration.
fn starter_flour(lines: &[ProposedLine]) -> Option<u64> {
    lines
        .iter()
        .filter(|line| line.role == IngredientRole::Starter)
        .try_fold(0u64, |sum, line| {
            let grams = u128::from(line.grams_x1000?);
            let whole = u128::from(HUNDRED + u64::from(line.hydration?.thousandths()));
            let flour = (grams * u128::from(HUNDRED) * 2 + whole) / (whole * 2);
            sum.checked_add(u64::try_from(flour).ok()?)
        })
}

/// The draft proposal for every line of `extract` as one recipe, with names matched
/// against `ingredients`. Sections and references are not looked at; see
/// [`propose_recipes`].
#[must_use]
pub fn propose(extract: &Extract, ingredients: &[Ingredient]) -> DraftProposal {
    let read = extract
        .lines
        .iter()
        .map(|line| propose_line(line, ingredients))
        .collect();
    draft(
        DraftHead {
            name: extract.name.clone(),
            kind: extract.kind,
            dough_weight: extract.dough_weight_g.as_deref(),
            steps: extract.steps.clone(),
            notes: extract.notes.clone(),
        },
        read,
        &[],
    )
}

/// What a draft proposal takes besides its lines.
struct DraftHead<'a> {
    name: String,
    kind: Option<RecipeKind>,
    dough_weight: Option<&'a str>,
    steps: Vec<String>,
    notes: Option<String>,
}

/// The draft proposal for `read`: each line with the percentage that was read.
/// `sub_flour` is the flour in each sub-recipe line, by index; missing for other lines.
fn draft(
    head: DraftHead<'_>,
    read: Vec<(ProposedLine, Option<Pct>)>,
    sub_flour: &[Option<u64>],
) -> DraftProposal {
    let (mut lines, read_pcts): (Vec<ProposedLine>, Vec<Option<Pct>>) = read.into_iter().unzip();
    let mut warnings = percentages(&read_pcts, &mut lines, sub_flour);

    let mut printed_grams_x1000 = None;
    let dough_grams_x1000 = match head.dough_weight {
        Some(text) => match parse(text).and_then(|number| Some((number.thousandths(1)?, number))) {
            Some((grams, number)) => {
                if number.ambiguous {
                    warnings.push(Warning::DoughWeightAmbiguous);
                }
                printed_grams_x1000 = Some(grams);
                Some(grams)
            }
            None => {
                warnings.push(Warning::DoughWeightUnreadable);
                None
            }
        },
        None => sum_grams(lines.iter()).filter(|_| !lines.is_empty()),
    };
    DraftProposal {
        name: head.name,
        kind: head.kind,
        dough_grams_x1000,
        printed_grams_x1000,
        lines,
        steps: head.steps,
        notes: head.notes,
        warnings,
    }
}

/// The proposed line, without its percentage yet, and the percentage that was read.
fn propose_line(line: &ExtractLine, ingredients: &[Ingredient]) -> (ProposedLine, Option<Pct>) {
    let mut warnings = Vec::new();
    let read_role = if is_starter_name(&line.name) {
        IngredientRole::Starter
    } else {
        line.role_hint
    };
    let hints = (read_role == IngredientRole::Starter).then(|| starter::hints(line));
    let mut hydration_warnings = Vec::new();
    let read_hydration = read_hydration(line, &mut hydration_warnings);
    let wanted = read_hydration.or_else(|| hints.and_then(|hints| hints.assumed));
    let mut found = matching::find(&line.name, ingredients);
    // A similar name is not enough when the line says another type of starter.
    if let (
        Found::One {
            ingredient,
            similar: true,
        },
        Some(wanted),
    ) = (&found, wanted)
        && ingredient.role == IngredientRole::Starter
        && ingredient.hydration.is_some_and(|stored| {
            stored.thousandths().abs_diff(wanted.thousandths()) > starter::HYDRATION_TOLERANCE
        })
    {
        found = Found::None;
    }
    if !matches!(found, Found::One { .. })
        && let Some(hints) = hints.filter(|hints| hints.typed)
        && let Some((ingredient, _)) = starter::existing(hints.kind, wanted, ingredients)
    {
        found = Found::One {
            ingredient,
            similar: true,
        };
    }
    let (matched, role, stored_hydration) = match found {
        Found::One {
            ingredient,
            similar,
        } => {
            if similar {
                warnings.push(LineWarning::SimilarName {
                    ingredient_name: ingredient.name.clone(),
                });
            }
            if ingredient.role != read_role {
                warnings.push(LineWarning::RoleDiffers {
                    read: read_role,
                    ingredient: ingredient.role,
                });
            }
            (
                Match::Existing(ingredient.id),
                ingredient.role,
                Some(ingredient.hydration),
            )
        }
        Found::None | Found::Many => {
            warnings.push(if matches!(found, Found::Many) {
                LineWarning::AmbiguousMatch
            } else {
                LineWarning::NoMatch
            });
            (
                Match::New {
                    name: line.name.trim().to_owned(),
                },
                read_role,
                None,
            )
        }
    };
    let hydration = if role == IngredientRole::Starter {
        warnings.append(&mut hydration_warnings);
        starter_hydration(
            read_hydration,
            hints.and_then(|hints| hints.assumed),
            stored_hydration,
            &mut warnings,
        )
    } else {
        None
    };
    let mut grams_x1000 = grams(line, role, &mut warnings);
    if not_measurable(line) {
        warnings.push(LineWarning::AmountNotMeasurable);
        if !line.text.chars().any(char::is_numeric) {
            grams_x1000 = None;
        }
    }
    let read_pct = read_pct(line, &mut warnings);
    let proposed = ProposedLine {
        text: line.text.clone(),
        name: line.name.trim().to_owned(),
        section: line.section.clone(),
        matched,
        role,
        hydration,
        grams_x1000,
        pct: None,
        warnings,
    };
    (proposed, read_pct)
}

/// A line that uses the recipe proposed for section `to`, without its percentage yet,
/// and the percentage that was read.
fn propose_reference(line: &ExtractLine, to: usize) -> (ProposedLine, Option<Pct>) {
    let mut warnings = Vec::new();
    let grams_x1000 = grams(line, IngredientRole::Other, &mut warnings);
    let read_pct = read_pct(line, &mut warnings);
    let proposed = ProposedLine {
        text: line.text.clone(),
        name: line.name.trim().to_owned(),
        section: line.section.clone(),
        matched: Match::Section(to),
        role: IngredientRole::Other,
        hydration: None,
        grams_x1000,
        pct: None,
        warnings,
    };
    (proposed, read_pct)
}

/// The hydration read for a line, as a starter can have it.
fn read_hydration(line: &ExtractLine, warnings: &mut Vec<LineWarning>) -> Option<Pct> {
    line.hydration_pct.as_deref().and_then(|text| {
        let pct = parse(text)
            .and_then(|number| number.thousandths(1))
            .and_then(|thousandths| u32::try_from(thousandths).ok())
            .map(Pct::from_thousandths)
            .filter(|pct| *pct <= MAX_STARTER_HYDRATION);
        if pct.is_none() {
            warnings.push(LineWarning::HydrationUnreadable);
        }
        pct
    })
}

/// A starter line's hydration: the existing ingredient's, or else the one read, or else
/// the one `assumed` from a word such as "stiff", which is flagged.
fn starter_hydration(
    read: Option<Pct>,
    assumed: Option<Pct>,
    stored: Option<Option<Pct>>,
    warnings: &mut Vec<LineWarning>,
) -> Option<Pct> {
    match (stored, read) {
        (Some(Some(ingredient)), Some(read)) if read != ingredient => {
            warnings.push(LineWarning::HydrationDiffers { read, ingredient });
            Some(ingredient)
        }
        (Some(Some(ingredient)), _) => Some(ingredient),
        (_, Some(read)) => Some(read),
        (_, None) => match assumed {
            Some(hydration) => {
                warnings.push(LineWarning::StarterHydrationAssumed { hydration });
                Some(hydration)
            }
            None => {
                warnings.push(LineWarning::StarterNoHydration);
                None
            }
        },
    }
}

/// The line's weight in thousandths of a gram, when its unit is a weight, or a volume of
/// water or milk at one gram per millilitre.
fn grams(line: &ExtractLine, role: IngredientRole, warnings: &mut Vec<LineWarning>) -> Option<u64> {
    let factor = match line.unit {
        Unit::G => 1,
        Unit::Kg => 1_000,
        Unit::Ml | Unit::L if role == IngredientRole::Water || is_water_name(&line.name) => {
            if line.unit == Unit::L { 1_000 } else { 1 }
        }
        Unit::Pct => return None,
        unit => {
            warnings.push(LineWarning::NotAWeight(unit));
            return None;
        }
    };
    let grams = amount(line, warnings)?.thousandths(factor);
    if grams.is_none() {
        warnings.push(LineWarning::AmountUnreadable);
    }
    grams
}

fn amount(line: &ExtractLine, warnings: &mut Vec<LineWarning>) -> Option<Number> {
    let number = line.amount.as_deref().and_then(parse);
    match number {
        None => warnings.push(LineWarning::AmountUnreadable),
        Some(Number {
            ambiguous: true, ..
        }) => warnings.push(LineWarning::AmbiguousNumber),
        Some(_) => {}
    }
    number
}

/// The percentage that was read: the amount of a `%` line, or one printed next to a weight.
fn read_pct(line: &ExtractLine, warnings: &mut Vec<LineWarning>) -> Option<Pct> {
    let number = if line.unit == Unit::Pct {
        amount(line, warnings)?
    } else {
        let Some(number) = parse(line.pct.as_deref()?) else {
            warnings.push(LineWarning::PctUnreadable);
            return None;
        };
        if number.ambiguous && !warnings.contains(&LineWarning::AmbiguousNumber) {
            warnings.push(LineWarning::AmbiguousNumber);
        }
        number
    };
    number
        .thousandths(1)
        .and_then(|thousandths| u32::try_from(thousandths).ok())
        .map(Pct::from_thousandths)
}

/// Sets every line's percentage and returns the proposal-level warnings.
///
/// The base is the flour lines' grams when every one has grams. Without flour it is the
/// flour in the starter lines, from their hydration, and in the sub-recipe lines (ADR 0053); without those, the grams
/// of the line printed as 100%. Without any of these the grams are shares of the weight
/// of the lines with grams. Every line with grams is a percentage of the base; a
/// percentage that was read only fills in a line without grams. Without a base the
/// percentages read are taken as given. The flour ends at exactly 100%.
fn percentages(
    read_pcts: &[Option<Pct>],
    lines: &mut [ProposedLine],
    sub_flour: &[Option<u64>],
) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let main: Vec<bool> = lines
        .iter()
        .map(|line| line.role == IngredientRole::Flour)
        .collect();
    let no_main = !main.contains(&true);
    let main_starter = lines
        .iter()
        .any(|line| line.role == IngredientRole::Starter);
    // The flour in the sub-recipe lines; `None` when one of them is not known.
    let in_subs = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| matches!(line.matched, Match::Section(_)))
        .try_fold(0u64, |sum, (i, _)| {
            sum.checked_add(sub_flour.get(i).copied().flatten()?)
        });
    let marked = lines
        .iter()
        .zip(read_pcts)
        .find(|(line, read)| {
            **read == Some(Pct::HUNDRED) && line.grams_x1000.is_some_and(|g| g > 0)
        })
        .and_then(|(line, _)| line.grams_x1000);
    let base = if !no_main {
        sum_grams(
            lines
                .iter()
                .zip(&main)
                .filter(|(_, main)| **main)
                .map(|(line, _)| line),
        )
    } else if main_starter || in_subs.is_some_and(|grams| grams > 0) {
        starter_flour(lines)
            .zip(in_subs)
            .and_then(|(a, b)| a.checked_add(b))
    } else {
        marked
    }
    .filter(|grams| *grams > 0);
    let shares_of_weight = no_main && !main_starter && !in_subs.is_some_and(|grams| grams > 0);
    let total_grams = lines
        .iter()
        .filter_map(|line| line.grams_x1000)
        .try_fold(0u64, u64::checked_add)
        .unwrap_or_default();
    if no_main && !lines.is_empty() {
        warnings.push(Warning::NoMainFlour);
    }

    for (line, read_pct) in lines.iter_mut().zip(read_pcts) {
        // Too large for `Pct`: kept at its maximum, so it is flagged as out of range below.
        let of = |grams, whole| {
            Some(pct_for_grams(grams, whole, HUNDRED).unwrap_or(Pct::from_thousandths(u32::MAX)))
        };
        let computed = match (base, line.grams_x1000) {
            (Some(base), Some(grams)) => of(grams, base),
            (None, Some(grams)) if shares_of_weight && total_grams > 0 => of(grams, total_grams),
            _ => None,
        };
        line.pct = match (computed, *read_pct) {
            (Some(computed), Some(read)) => {
                if computed.thousandths().abs_diff(read.thousandths()) > PCT_TOLERANCE {
                    line.warnings
                        .push(LineWarning::PctDiffers { read, computed });
                }
                Some(computed)
            }
            (computed, read) => computed.or(read),
        };
        if line.pct.is_none() {
            line.warnings.push(LineWarning::NoPct);
        }
    }

    let counted: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].pct.is_some())
        .collect();
    let shares: Vec<Share> = counted
        .iter()
        .map(|&i| Share {
            pct: lines[i].pct.unwrap_or_default(),
            flour: main[i],
        })
        .collect();
    if !flour::is_hundred(&shares) && base.is_none() {
        let from: u64 = shares
            .iter()
            .filter(|share| share.flour)
            .map(|share| u64::from(share.pct.thousandths()))
            .sum();
        warnings.push(Warning::FlourRescaled {
            from: Pct::from_thousandths(u32::try_from(from).unwrap_or(u32::MAX)),
        });
    }
    for (&i, pct) in counted.iter().zip(flour::round_steps(&shares)) {
        lines[i].pct = Some(pct);
    }
    for line in lines.iter_mut() {
        if line
            .pct
            .is_some_and(|pct| pct.thousandths() == 0 || pct > MAX_LINE_PCT)
        {
            line.warnings.push(LineWarning::PctOutOfRange);
        }
    }
    warnings
}

/// A line such as "een snufje", "an egg-sized piece" or "to taste", or one that prints
/// neither a number nor a number word while an amount was read for it.
fn not_measurable(line: &ExtractLine) -> bool {
    let padded = |text: &str| {
        let key = search_key(text);
        let words: Vec<&str> = key
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        format!(" {} ", words.join(" "))
    };
    let (text, name) = (padded(&line.text), padded(&line.name));
    let has = |padded: &str, words: &[&str]| {
        words
            .iter()
            .any(|word| padded.contains(&format!(" {word} ")))
    };
    has(&text, &VAGUE_AMOUNTS)
        || has(&name, &VAGUE_AMOUNTS)
        || (line.amount.is_some()
            && !line.text.chars().any(char::is_numeric)
            && !has(&text, &NUMBER_WORDS))
}

fn is_starter_name(name: &str) -> bool {
    let key = search_key(name);
    STARTER_WORDS.iter().any(|word| key.contains(word))
}

/// Water or milk as the last word, such as "lauw water" or "karnemelk", but not "melkpoeder".
fn is_water_name(name: &str) -> bool {
    let key = search_key(name);
    key.split_whitespace()
        .last()
        .is_some_and(|last| WATER_WORDS.iter().any(|word| last.ends_with(word)))
}

/// A decimal as read, exactly: `digits` ÷ 10^`decimals`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Number {
    digits: u128,
    decimals: u32,
    ambiguous: bool,
}

impl Number {
    /// The number times `factor`, in thousandths, rounded half up once at the end.
    fn thousandths(self, factor: u64) -> Option<u64> {
        let numerator = self.digits.checked_mul(u128::from(factor) * 1_000)?;
        let denominator = 10u128.checked_pow(self.decimals)?;
        let rounded = numerator.checked_mul(2)?.checked_add(denominator)? / (denominator * 2);
        u64::try_from(rounded).ok()
    }
}

/// A plain decimal as read. With both `.` and `,`, the last one is the decimal separator
/// and the other groups thousands. Alone, a separator that occurs more than once groups
/// thousands. A single `,` is a decimal comma and a single `.` a decimal point, except
/// before exactly three digits, where it groups thousands as in Dutch; a single separator
/// before exactly three digits after a whole part other than 0 could be read either way,
/// so the number is marked ambiguous.
fn parse(text: &str) -> Option<Number> {
    let text = text.trim();
    if !text
        .chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
    {
        return None;
    }
    let dots = text.matches('.').count();
    let commas = text.matches(',').count();
    let three_after =
        |at: usize| text.len() - at == 4 && !text[..at].trim_start_matches('0').is_empty();
    let (decimal, grouping, ambiguous) = match (dots, commas) {
        (0, 0) => (None, None, false),
        (1, 0) => match text.find('.') {
            Some(at) if three_after(at) => (None, Some('.'), true),
            at => (at, None, false),
        },
        (0, 1) => {
            let at = text.find(',');
            (at, None, at.is_some_and(three_after))
        }
        (_, 0) => (None, Some('.'), false),
        (0, _) => (None, Some(','), false),
        _ => {
            let (dot, comma) = (text.rfind('.')?, text.rfind(',')?);
            if dot > comma {
                (Some(dot), Some(','), false)
            } else {
                (Some(comma), Some('.'), false)
            }
        }
    };
    let (whole, fraction) = match decimal {
        Some(at) => (&text[..at], &text[at + 1..]),
        None => (text, ""),
    };
    let whole = match grouping {
        Some(separator) => ungroup(whole, separator)?,
        None => whole.to_owned(),
    };
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let mut digits: u128 = 0;
    for c in whole.chars().chain(fraction.chars()) {
        digits = digits
            .checked_mul(10)?
            .checked_add(u128::from(c.to_digit(10)?))?;
    }
    Some(Number {
        digits,
        decimals: u32::try_from(fraction.len()).ok()?,
        ambiguous,
    })
}

/// The digits of `whole` without its thousands separators: one to three digits, then
/// groups of exactly three.
fn ungroup(whole: &str, separator: char) -> Option<String> {
    let mut groups = whole.split(separator);
    let first = groups.next().unwrap_or_default();
    if first.is_empty() || first.len() > 3 {
        return None;
    }
    let mut digits = first.to_owned();
    for group in groups {
        if group.len() != 3 {
            return None;
        }
        digits.push_str(group);
    }
    digits.chars().all(|c| c.is_ascii_digit()).then_some(digits)
}
