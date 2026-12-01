//! Turns what was read from a recipe photo into a draft proposal the baker checks (F20).
//! Pure: no I/O. Every number in a proposal is a number that was read, or integer
//! arithmetic on those numbers: grams from the amount and its unit, baker's percentages
//! against the main-dough flour (ADR 0053), and the flour brought to exactly 100%
//! ([`flour::to_hundred`]).

use domain::IngredientId;
use i18n::search_key;

use crate::flour::{self, Share};
use crate::formula::{IngredientRole, MAX_STARTER_HYDRATION, Pct, RecipeKind, pct_for_grams};
use crate::ingredients::Ingredient;
use crate::recipes::MAX_LINE_PCT;

const HUNDRED: u64 = Pct::HUNDRED.thousandths() as u64;

/// A read percentage that differs from the one the grams give by more than this, in
/// thousandths, is flagged: one percentage point.
const PCT_TOLERANCE: u32 = 1_000;

const STARTER_WORDS: [&str; 4] = ["levain", "desem", "starter", "poolish"];
const WATER_WORDS: [&str; 3] = ["water", "melk", "milk"];

/// A recipe as read from photos, before any arithmetic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extract {
    pub name: String,
    pub kind: Option<RecipeKind>,
    /// The dough weight in grams as read, such as `"1.920"`.
    pub dough_weight_g: Option<String>,
    pub lines: Vec<ExtractLine>,
    pub steps: Vec<String>,
    pub notes: Option<String>,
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
    New { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftProposal {
    pub name: String,
    pub kind: Option<RecipeKind>,
    /// The dough weight as read, or else the sum of the lines when every line has grams.
    pub dough_grams_x1000: Option<u64>,
    pub lines: Vec<ProposedLine>,
    pub steps: Vec<String>,
    pub notes: Option<String>,
    pub warnings: Vec<Warning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedLine {
    pub text: String,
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
    /// The read percentage differs by more than one point from the one the grams give.
    PctDiffers { read: Pct, computed: Pct },
    /// 0% or above 1000%: a draft line cannot hold it.
    PctOutOfRange,
    /// No existing ingredient has this name: a new one is proposed.
    NoMatch,
    /// More than one existing ingredient has these words.
    AmbiguousMatch,
    /// The existing ingredient has another role than the one read.
    RoleDiffers {
        read: IngredientRole,
        ingredient: IngredientRole,
    },
    /// A new starter without a hydration that was read.
    StarterNoHydration,
    /// A hydration that is not a number from 0 to 500%.
    HydrationUnreadable,
    /// The existing starter has another hydration than the one read.
    HydrationDiffers { read: Pct, ingredient: Pct },
    /// Under a starter section: not part of the main dough, so not in the flour base.
    InStarterSection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The main-dough flour added up to `from`; it was scaled to exactly 100%.
    FlourRescaled {
        from: Pct,
    },
    /// No flour line in the main dough: the percentages are shares of the weight.
    NoMainFlour,
    DoughWeightUnreadable,
}

/// The draft proposal for `extract`, with names matched against `ingredients`.
#[must_use]
pub fn propose(extract: &Extract, ingredients: &[Ingredient]) -> DraftProposal {
    let mut lines: Vec<ProposedLine> = extract
        .lines
        .iter()
        .map(|line| propose_line(line, ingredients))
        .collect();
    let read_pcts: Vec<Option<Pct>> = extract.lines.iter().map(read_pct).collect();
    let mut warnings = percentages(&extract.lines, &read_pcts, &mut lines);

    let dough_grams_x1000 = match &extract.dough_weight_g {
        Some(text) => match parse(text) {
            Some(number) => Some(number.thousandths),
            None => {
                warnings.push(Warning::DoughWeightUnreadable);
                None
            }
        },
        None => lines
            .iter()
            .map(|line| line.grams_x1000)
            .sum::<Option<u64>>()
            .filter(|_| !lines.is_empty()),
    };
    DraftProposal {
        name: extract.name.clone(),
        kind: extract.kind,
        dough_grams_x1000,
        lines,
        steps: extract.steps.clone(),
        notes: extract.notes.clone(),
        warnings,
    }
}

fn propose_line(line: &ExtractLine, ingredients: &[Ingredient]) -> ProposedLine {
    let mut warnings = Vec::new();
    let read_role = if is_starter_name(&line.name) {
        IngredientRole::Starter
    } else {
        line.role_hint
    };
    let found = find(&line.name, ingredients);
    let (matched, role, stored_hydration) = match found {
        Found::One(ingredient) => {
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
            warnings.push(if found == Found::Many {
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
    if line.section.as_deref().is_some_and(is_starter_name) {
        warnings.push(LineWarning::InStarterSection);
    }
    let hydration = if role == IngredientRole::Starter {
        starter_hydration(line, stored_hydration, &mut warnings)
    } else {
        None
    };
    let grams_x1000 = grams(line, role, &mut warnings);
    ProposedLine {
        text: line.text.clone(),
        section: line.section.clone(),
        matched,
        role,
        hydration,
        grams_x1000,
        pct: None,
        warnings,
    }
}

fn starter_hydration(
    line: &ExtractLine,
    stored: Option<Option<Pct>>,
    warnings: &mut Vec<LineWarning>,
) -> Option<Pct> {
    let read = line.hydration_pct.as_deref().and_then(|text| {
        let pct = parse(text)
            .and_then(|number| u32::try_from(number.thousandths).ok())
            .map(Pct::from_thousandths)
            .filter(|pct| *pct <= MAX_STARTER_HYDRATION);
        if pct.is_none() {
            warnings.push(LineWarning::HydrationUnreadable);
        }
        pct
    });
    match (stored, read) {
        (Some(Some(ingredient)), Some(read)) if read != ingredient => {
            warnings.push(LineWarning::HydrationDiffers { read, ingredient });
            Some(ingredient)
        }
        (Some(Some(ingredient)), _) => Some(ingredient),
        (_, Some(read)) => Some(read),
        (_, None) => {
            warnings.push(LineWarning::StarterNoHydration);
            None
        }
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
    let number = amount(line, warnings)?;
    number.thousandths.checked_mul(factor)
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
fn read_pct(line: &ExtractLine) -> Option<Pct> {
    let text = if line.unit == Unit::Pct {
        line.amount.as_deref()
    } else {
        line.pct.as_deref()
    };
    text.and_then(parse)
        .and_then(|number| u32::try_from(number.thousandths).ok())
        .map(Pct::from_thousandths)
}

/// Sets every line's percentage and returns the proposal-level warnings.
///
/// When every main-dough flour line has grams, those grams are 100% and every line with
/// grams is a percentage of them; a percentage that was read only fills in a line without
/// grams. Otherwise the percentages read are taken as given, and without main-dough flour
/// or any percentage read, the grams become shares of the weight. The main-dough flour
/// ends at exactly 100%.
fn percentages(
    read: &[ExtractLine],
    read_pcts: &[Option<Pct>],
    lines: &mut [ProposedLine],
) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let main: Vec<bool> = lines
        .iter()
        .zip(read)
        .map(|(line, read)| {
            line.role == IngredientRole::Flour
                && !read.section.as_deref().is_some_and(is_starter_name)
        })
        .collect();
    let flour_grams: Option<u64> = lines
        .iter()
        .zip(&main)
        .filter(|(_, main)| **main)
        .map(|(line, _)| line.grams_x1000)
        .sum::<Option<u64>>()
        .filter(|grams| *grams > 0);
    let no_main = !main.contains(&true);
    let shares_of_weight = no_main && read_pcts.iter().all(Option::is_none);
    let total_grams: u64 = lines.iter().filter_map(|line| line.grams_x1000).sum();
    if no_main && !lines.is_empty() {
        warnings.push(Warning::NoMainFlour);
    }

    for (line, read_pct) in lines.iter_mut().zip(read_pcts) {
        let computed = match (flour_grams, line.grams_x1000) {
            (Some(base), Some(grams)) => pct_for_grams(grams, base, HUNDRED),
            (None, Some(grams)) if shares_of_weight && total_grams > 0 => {
                pct_for_grams(grams, total_grams, HUNDRED)
            }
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
    if !flour::is_hundred(&shares) {
        if flour_grams.is_none() {
            let from: u64 = shares
                .iter()
                .filter(|share| share.flour)
                .map(|share| u64::from(share.pct.thousandths()))
                .sum();
            warnings.push(Warning::FlourRescaled {
                from: Pct::from_thousandths(u32::try_from(from).unwrap_or(u32::MAX)),
            });
        }
        for (&i, pct) in counted.iter().zip(flour::to_hundred(&shares)) {
            lines[i].pct = Some(pct);
        }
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

#[derive(Debug, PartialEq, Eq)]
enum Found<'a> {
    None,
    One(&'a Ingredient),
    Many,
}

/// The existing ingredient with the same name, ignoring case, accents and spacing, or else
/// the one with the same words in any order.
fn find<'a>(name: &str, ingredients: &'a [Ingredient]) -> Found<'a> {
    let words = |text: &str| -> Vec<String> {
        search_key(text)
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let read = words(name);
    if read.is_empty() {
        return Found::None;
    }
    let mut sorted = read.clone();
    sorted.sort_unstable();
    let pick = |same: &dyn Fn(&[String]) -> bool| -> Found<'a> {
        let mut hits = ingredients.iter().filter(|i| same(&words(&i.name)));
        match (hits.next(), hits.next()) {
            (None, _) => Found::None,
            (Some(one), None) => Found::One(one),
            (Some(_), Some(_)) => Found::Many,
        }
    };
    match pick(&|candidate| candidate == read.as_slice()) {
        Found::None => pick(&|candidate| {
            let mut candidate = candidate.to_vec();
            candidate.sort_unstable();
            candidate == sorted
        }),
        found => found,
    }
}

fn is_starter_name(name: &str) -> bool {
    let key = search_key(name);
    STARTER_WORDS.iter().any(|word| key.contains(word))
}

fn is_water_name(name: &str) -> bool {
    let key = search_key(name);
    WATER_WORDS.iter().any(|word| key.contains(word))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Number {
    thousandths: u64,
    ambiguous: bool,
}

/// A plain decimal as read, in thousandths, rounded half up. With both `.` and `,`, the
/// last one is the decimal separator and the other groups thousands. Alone, a separator
/// that occurs more than once groups thousands. A single `,` is a decimal comma and a
/// single `.` a decimal point, except before exactly three digits, where it groups
/// thousands as in Dutch; a single separator before exactly three digits after a whole
/// part other than 0 could be read either way, so the number is marked ambiguous.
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
    let mut thousandths: u64 = 0;
    for c in whole.chars() {
        thousandths = thousandths
            .checked_mul(10)?
            .checked_add(u64::from(c.to_digit(10)?))?;
    }
    thousandths = thousandths.checked_mul(1_000)?;
    let mut scale = 100;
    for (index, c) in fraction.chars().enumerate() {
        let digit = u64::from(c.to_digit(10)?);
        if index < 3 {
            thousandths += digit * scale;
            scale /= 10;
        } else if index == 3 && digit >= 5 {
            thousandths = thousandths.checked_add(1)?;
        }
    }
    Some(Number {
        thousandths,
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
