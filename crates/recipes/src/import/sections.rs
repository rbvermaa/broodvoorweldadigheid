//! One draft per section of a recipe read from photos (F20, ADR 0061 "Sections"): a
//! starter, a dough, a filling. A line that uses another section becomes a sub-recipe
//! line; a section no line uses is linked into the main recipe, unless the baker says no.

use i18n::search_key;

use super::{
    DraftHead, DraftProposal, Extract, HUNDRED, LineWarning, Match, ProposedLine, SectionHint,
    Warning, draft, propose_line, propose_reference,
    starter::{self, StarterProposal},
};
use crate::formula::{IngredientRole, Pct, RecipeKind};
use crate::ingredients::Ingredient;

/// Words in a section title and the kind they stand for. The word a title ends with decides,
/// the longest one first ("voordeeg" before "deeg"); else the first in this order that a
/// title word contains.
const KIND_WORDS: &[(&str, RecipeKind)] = &[
    ("starter", RecipeKind::Preferment),
    ("levain", RecipeKind::Preferment),
    ("desem", RecipeKind::Preferment),
    ("poolish", RecipeKind::Preferment),
    ("biga", RecipeKind::Preferment),
    ("voordeeg", RecipeKind::Preferment),
    ("soaker", RecipeKind::Soaker),
    ("broeiing", RecipeKind::Soaker),
    ("weeking", RecipeKind::Soaker),
    ("weekmengsel", RecipeKind::Soaker),
    ("filling", RecipeKind::Filling),
    ("vulling", RecipeKind::Filling),
    ("schmear", RecipeKind::Filling),
    ("cream", RecipeKind::Filling),
    ("creme", RecipeKind::Filling),
    ("curd", RecipeKind::Filling),
    ("topping", RecipeKind::Topping),
    ("crumble", RecipeKind::Topping),
    ("streusel", RecipeKind::Topping),
    ("glaze", RecipeKind::Topping),
    ("glazuur", RecipeKind::Topping),
    ("dough", RecipeKind::Dough),
    ("deeg", RecipeKind::Dough),
];

/// Title words of a section that is text only, whatever the model took it for: timing,
/// equipment, or an ingredient used outside the recipe such as butter for the tin.
const NOTE_WORDS: [&str; 10] = [
    "additional",
    "extra",
    "timing",
    "planning",
    "tijdschema",
    "equipment",
    "benodigdheden",
    "gereedschap",
    "tip",
    "tips",
];

/// Words that say a line uses a section printed elsewhere on the page.
const ABOVE_WORDS: [&str; 3] = ["above", "hierboven", "boven"];

/// A recipe with sections, as drafts to create together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    /// The sections with ingredients, in the order of the page.
    pub sections: Vec<SectionProposal>,
    /// The section that becomes the main recipe: the first dough, or else the first.
    pub main: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionProposal {
    /// The heading as read; the recipe's name for a recipe without sections.
    pub title: String,
    pub kind: RecipeKind,
    /// The draft, named and with its kind. A line that uses another section has
    /// [`Match::Section`]. The main draft has the steps and every note, and a line for each
    /// section with [`SectionProposal::add_to_main`].
    pub draft: DraftProposal,
    /// The sections with a line that uses this one.
    pub used_in: Vec<usize>,
    /// For a section other than the main one that no line uses: whether the main recipe
    /// links it at its whole weight unless the baker says no. Not for a dough, which is
    /// more likely a second recipe on the page than a part of the first.
    pub add_to_main: Option<bool>,
    /// For a preferment of only flour, water and the starter it is fed with: the starter
    /// ingredient that can stand for it. The lines that use the section then become lines
    /// of that ingredient ([`StarterProposal::line`]) and the section makes no recipe.
    pub starter: Option<StarterProposal>,
}

impl Proposal {
    /// The starter ingredient that can stand for the section `line` uses.
    #[must_use]
    pub fn starter_for(&self, line: &ProposedLine) -> Option<&StarterProposal> {
        match line.matched {
            Match::Section(to) => self.sections.get(to)?.starter.as_ref(),
            Match::Existing(_) | Match::New { .. } => None,
        }
    }
}

impl Proposal {
    #[must_use]
    pub fn main(&self) -> &SectionProposal {
        &self.sections[self.main]
    }
}

/// The kind a section's title or, failing that, the model's hint says; `None` for a note
/// or when neither says.
#[must_use]
pub fn section_kind(title: &str, hint: SectionHint) -> Option<RecipeKind> {
    let words = words(title);
    // The head of a compound is its end and the head of an English title its last word:
    // "desemdeeg" is a dough, "sourdough starter" a starter.
    let ending = words.iter().rev().find_map(|word| {
        KIND_WORDS
            .iter()
            .filter(|(kind_word, _)| word.ends_with(kind_word))
            .max_by_key(|(kind_word, _)| kind_word.len())
            .map(|(_, kind)| *kind)
    });
    let by_title = ending.or_else(|| {
        KIND_WORDS
            .iter()
            .find(|(kind_word, _)| words.iter().any(|word| word.contains(kind_word)))
            .map(|(_, kind)| *kind)
    });
    by_title.or(match hint {
        SectionHint::Starter => Some(RecipeKind::Preferment),
        SectionHint::Dough => Some(RecipeKind::Dough),
        SectionHint::Filling => Some(RecipeKind::Filling),
        SectionHint::Topping => Some(RecipeKind::Topping),
        SectionHint::Other | SectionHint::Note => None,
    })
}

/// The words of `text` after `search_key`, without punctuation.
fn words(text: &str) -> Vec<String> {
    search_key(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A title as part of a recipe name: as read, or with only its first letter a capital
/// when it is printed in capitals.
fn tidy(title: &str) -> String {
    let title = title.trim();
    if title.chars().any(char::is_lowercase) {
        return title.to_owned();
    }
    let lower = title.to_lowercase();
    let mut chars = lower.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// A heading with the lines under it, before anything is proposed.
struct Part {
    title: String,
    hint: SectionHint,
    text: Option<String>,
    lines: Vec<usize>,
}

impl Part {
    /// Text only: a note, a heading whose title says so, or a heading without ingredient
    /// lines such as "Dag 1".
    fn is_note(&self) -> bool {
        self.hint == SectionHint::Note
            || self.lines.is_empty()
            || words(&self.title)
                .iter()
                .any(|word| NOTE_WORDS.contains(&word.as_str()))
    }
}

/// The headings of `extract` with their lines, and the lines under none of them. A heading
/// a line is under that is not in the list of sections is one too: answers from before
/// sections were read have no list, and a local model leaves headings out of it.
fn parts(extract: &Extract) -> (Vec<Part>, Vec<usize>) {
    let mut parts: Vec<Part> = extract
        .sections
        .iter()
        .map(|section| Part {
            title: section.title.trim().to_owned(),
            hint: section.hint,
            text: section.text.clone(),
            lines: Vec::new(),
        })
        .collect();
    for title in extract
        .lines
        .iter()
        .filter_map(|line| line.section.as_deref())
    {
        let title = title.trim();
        if !title.is_empty() && find_part(&parts, title).is_none() {
            parts.push(Part {
                title: title.to_owned(),
                hint: SectionHint::Other,
                text: None,
                lines: Vec::new(),
            });
        }
    }
    let mut loose = Vec::new();
    for (i, line) in extract.lines.iter().enumerate() {
        match line
            .section
            .as_deref()
            .and_then(|title| find_part(&parts, title))
        {
            Some(part) => parts[part].lines.push(i),
            None => loose.push(i),
        }
    }
    (parts, loose)
}

fn find_part(parts: &[Part], title: &str) -> Option<usize> {
    let title = words(title);
    parts.iter().position(|part| words(&part.title) == title)
}

/// The section a line uses: by `refers_to`, or else by a name that is a section's title
/// or that says "above" and names one. `Err` with what it referred to when it said which
/// and none fits; `Ok(None)` for an ordinary line.
fn reference(
    line: &super::ExtractLine,
    titles: &[(usize, Vec<String>)],
    allowed: impl Fn(usize) -> bool,
) -> Result<Option<usize>, String> {
    if let Some(to) = &line.refers_to {
        return resolve(to, titles)
            .filter(|&index| allowed(index))
            .map(Some)
            .ok_or_else(|| to.trim().to_owned());
    }
    let name = words(&line.name);
    if let Some(&(index, _)) = titles.iter().find(|(_, title)| *title == name) {
        return if allowed(index) {
            Ok(Some(index))
        } else {
            Ok(None)
        };
    }
    let above = words(&line.text)
        .iter()
        .chain(&name)
        .any(|word| ABOVE_WORDS.contains(&word.as_str()));
    if !above {
        return Ok(None);
    }
    resolve(&line.name, titles)
        .filter(|&index| allowed(index))
        .map(Some)
        .ok_or_else(|| line.name.trim().to_owned())
}

/// The one candidate whose title is `text`, or else is part of it, or else contains it,
/// leaving out words such as "above". `None` when none or several fit.
fn resolve(text: &str, candidates: &[(usize, Vec<String>)]) -> Option<usize> {
    let text: Vec<String> = words(text)
        .into_iter()
        .filter(|word| !ABOVE_WORDS.contains(&word.as_str()))
        .collect();
    if text.is_empty() {
        return None;
    }
    let inside = |small: &[String], big: &[String]| small.iter().all(|word| big.contains(word));
    let fits = |rule: u8, title: &[String]| match rule {
        0 => title == text.as_slice(),
        1 => inside(title, &text),
        _ => inside(&text, title),
    };
    (0..3).find_map(|rule| {
        let mut hits = candidates.iter().filter(|(_, title)| fits(rule, title));
        match (hits.next(), hits.next()) {
            (Some(&(index, _)), None) => Some(Some(index)),
            (Some(_), Some(_)) => Some(None),
            _ => None,
        }
    })?
}

/// Whether `from` reaches `to` over `uses` (pairs of user and used section).
fn reaches(uses: &[(usize, usize)], from: usize, to: usize) -> bool {
    let mut seen = vec![from];
    let mut next = vec![from];
    while let Some(at) = next.pop() {
        if at == to {
            return true;
        }
        for &(user, used) in uses {
            if user == at && !seen.contains(&used) {
                seen.push(used);
                next.push(used);
            }
        }
    }
    false
}

/// The yield, the notes read, and every note section, as the main recipe's notes.
fn notes(extract: &Extract, parts: &[Part]) -> Option<String> {
    let mut blocks: Vec<String> = [&extract.yield_text, &extract.notes]
        .into_iter()
        .flatten()
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect();
    for part in parts.iter().filter(|part| part.is_note()) {
        let body: Vec<&str> = part
            .text
            .iter()
            .map(String::as_str)
            .chain(part.lines.iter().map(|&i| extract.lines[i].text.as_str()))
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .collect();
        if !body.is_empty() {
            blocks.push(format!("{}\n{}", tidy(&part.title), body.join("\n")));
        }
    }
    (!blocks.is_empty()).then(|| blocks.join("\n\n"))
}

/// One draft per section of `extract`, with names matched against `ingredients`.
///
/// Sections with ingredient lines become recipes; note sections, and lines under them, go
/// into the main recipe's notes. Each draft's percentages have their own base: its flour,
/// or else its starters' flour, the line printed as 100%, or shares of its weight. A line
/// that uses another section becomes a sub-recipe line at the grams read; one whose
/// section cannot be found, is the main recipe or would make a loop says so and stays an
/// ingredient line. Lines under no section belong to the main recipe. Without sections
/// this is [`super::propose`] as one recipe.
#[must_use]
pub fn propose_recipes(extract: &Extract, ingredients: &[Ingredient]) -> Proposal {
    let (mut parts, loose) = parts(extract);
    let mut recipes: Vec<usize> = (0..parts.len()).filter(|&p| !parts[p].is_note()).collect();
    let implicit = recipes.is_empty();
    if implicit {
        parts.push(Part {
            title: extract.name.trim().to_owned(),
            hint: SectionHint::Other,
            text: None,
            lines: Vec::new(),
        });
        recipes.push(parts.len() - 1);
    }
    let mut kinds: Vec<RecipeKind> = recipes
        .iter()
        .map(|&p| {
            let part = &parts[p];
            if implicit {
                return extract.kind.unwrap_or(RecipeKind::Dough);
            }
            section_kind(&part.title, part.hint).unwrap_or_else(|| {
                let flour = part
                    .lines
                    .iter()
                    .any(|&i| extract.lines[i].role_hint == IngredientRole::Flour);
                if flour {
                    RecipeKind::Dough
                } else {
                    RecipeKind::Filling
                }
            })
        })
        .collect();
    if let (Some(kind), [_], true) = (extract.kind, recipes.as_slice(), loose.is_empty()) {
        kinds[0] = kind;
    }
    let main = match kinds.iter().position(|kind| *kind == RecipeKind::Dough) {
        Some(dough) => dough,
        // Lines under no heading next to headings that are not a dough: the main dough.
        None if !implicit && !loose.is_empty() => {
            parts.push(Part {
                title: extract.name.trim().to_owned(),
                hint: SectionHint::Other,
                text: None,
                lines: Vec::new(),
            });
            recipes.push(parts.len() - 1);
            kinds.push(extract.kind.unwrap_or(RecipeKind::Dough));
            recipes.len() - 1
        }
        None => 0,
    };
    let main_part = recipes[main];
    parts[main_part].lines.extend(loose);
    parts[main_part].lines.sort_unstable();

    let titles: Vec<(usize, Vec<String>)> = recipes
        .iter()
        .enumerate()
        .map(|(s, &p)| (s, words(&parts[p].title)))
        .collect();
    let mut uses: Vec<(usize, usize)> = Vec::new();
    let mut read: Vec<Vec<(ProposedLine, Option<Pct>)>> = Vec::with_capacity(recipes.len());
    for (s, &p) in recipes.iter().enumerate() {
        let lines = parts[p]
            .lines
            .iter()
            .map(|&i| {
                let line = &extract.lines[i];
                match reference(line, &titles, |to| to != s && to != main) {
                    Ok(Some(to)) if !reaches(&uses, to, s) => {
                        uses.push((s, to));
                        propose_reference(line, to)
                    }
                    Ok(None) => propose_line(line, ingredients),
                    Ok(Some(_)) => unresolved(line, line.refers_to.clone(), ingredients),
                    Err(to) => unresolved(line, Some(to), ingredients),
                }
            })
            .collect();
        read.push(lines);
    }
    let used_in: Vec<Vec<usize>> = (0..recipes.len())
        .map(|to| {
            let mut users: Vec<usize> = uses
                .iter()
                .filter(|(_, used)| *used == to)
                .map(|(user, _)| *user)
                .collect();
            users.dedup();
            users
        })
        .collect();
    // A starter line of its own in the main recipe most likely stands for an unused starter
    // section; adding the section as well would count the starter twice.
    let main_starter = read[main].iter().any(|(line, _)| {
        line.role == IngredientRole::Starter && !matches!(line.matched, Match::Section(_))
    });
    let add_to_main: Vec<Option<bool>> = (0..recipes.len())
        .map(|s| {
            (s != main && used_in[s].is_empty()).then_some(
                kinds[s] != RecipeKind::Dough
                    && !(main_starter && kinds[s] == RecipeKind::Preferment),
            )
        })
        .collect();
    let starters: Vec<Option<StarterProposal>> = (0..recipes.len())
        .map(|s| {
            (s != main && kinds[s] == RecipeKind::Preferment)
                .then(|| starter::of_section(&parts[recipes[s]].title, &read[s], ingredients))
                .flatten()
        })
        .collect();
    // A starter line that names no section, next to the one starter section no line uses:
    // most likely that starter.
    let mut spare = (0..recipes.len()).filter(|&s| starters[s].is_some() && used_in[s].is_empty());
    if let (Some(s), None) = (spare.next(), spare.next())
        && let Some(from) = &starters[s]
    {
        for (line, _) in &mut read[main] {
            if line.role == IngredientRole::Starter
                && matches!(line.matched, Match::New { .. })
                && line.warnings.contains(&LineWarning::StarterNoHydration)
                && starter::stands_for(&line.name, from)
            {
                let title = tidy(&parts[recipes[s]].title);
                *line = from.line(line);
                line.warnings.retain(|warning| {
                    !matches!(
                        warning,
                        LineWarning::StarterNoHydration
                            | LineWarning::NoMatch
                            | LineWarning::AmbiguousMatch
                    )
                });
                line.warnings
                    .push(LineWarning::StarterFromSection { title });
            }
        }
    }

    let name = extract.name.trim();
    let count = recipes.len();
    let mut drafts: Vec<Option<DraftProposal>> = vec![None; count];
    let mut flour: Vec<Option<Flour>> = vec![None; count];
    let mut reads: Vec<Option<Vec<Read>>> = read.into_iter().map(Some).collect();
    let mut main_lines = reads[main].take().unwrap_or_default();
    for (s, add) in add_to_main.iter().enumerate() {
        if add.is_some() {
            let title = tidy(&parts[recipes[s]].title);
            main_lines.push((
                ProposedLine {
                    name: title.clone(),
                    text: title,
                    section: None,
                    matched: Match::Section(s),
                    role: IngredientRole::Other,
                    hydration: None,
                    grams_x1000: None,
                    pct: None,
                    warnings: Vec::new(),
                },
                None,
            ));
        }
    }
    reads[main] = Some(main_lines);
    // A section is drafted after the sections it uses, so their flour is known; the main
    // recipe, which nothing uses, comes last.
    let mut left: Vec<usize> = (0..count).filter(|&s| s != main).collect();
    left.push(main);
    while !left.is_empty() {
        let next = left
            .iter()
            .position(|&s| {
                s != main
                    && uses
                        .iter()
                        .filter(|(user, _)| *user == s)
                        .all(|(_, used)| drafts[*used].is_some())
            })
            .unwrap_or(0);
        let s = left.remove(next);
        let mut lines = reads[s].take().unwrap_or_default();
        let mut sub_flour = Vec::with_capacity(lines.len());
        for (line, _) in &mut lines {
            sub_flour.push(match line.matched {
                Match::Section(to) => {
                    if s == main && add_to_main[to].is_some() {
                        line.grams_x1000 = drafts[to].as_ref().and_then(|d| d.dough_grams_x1000);
                    }
                    flour[to].and_then(|f| f.in_grams(line.grams_x1000?))
                }
                _ => None,
            });
        }
        let head = if s == main {
            DraftHead {
                name: name.to_owned(),
                kind: Some(kinds[main]),
                dough_weight: extract.dough_weight_g.as_deref(),
                steps: extract.steps.clone(),
                notes: notes(extract, &parts),
            }
        } else {
            DraftHead {
                name: format!("{name} – {}", tidy(&parts[recipes[s]].title)),
                kind: Some(kinds[s]),
                dough_weight: None,
                steps: Vec::new(),
                notes: None,
            }
        };
        let made = draft(head, lines, &sub_flour);
        flour[s] = Flour::of(&made, &sub_flour);
        drafts[s] = Some(made);
    }

    let sections = drafts
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(s, mut draft)| {
            if matches!(kinds[s], RecipeKind::Filling | RecipeKind::Topping) {
                draft
                    .warnings
                    .retain(|warning| *warning != Warning::NoMainFlour);
            }
            SectionProposal {
                title: parts[recipes[s]].title.clone(),
                kind: kinds[s],
                draft,
                used_in: used_in[s].clone(),
                add_to_main: add_to_main[s],
                starter: starters[s].clone(),
            }
        })
        .collect();
    Proposal { sections, main }
}

/// An ordinary line that said it uses a section `to` that cannot be used.
fn unresolved(
    line: &super::ExtractLine,
    to: Option<String>,
    ingredients: &[Ingredient],
) -> (ProposedLine, Option<Pct>) {
    let (mut proposed, read) = propose_line(line, ingredients);
    let to = to.unwrap_or_else(|| line.name.trim().to_owned());
    proposed
        .warnings
        .push(LineWarning::UnresolvedReference { to });
    (proposed, read)
}

/// A proposed line and the percentage that was read.
type Read = (ProposedLine, Option<Pct>);

/// The flour in a drafted section and its whole weight, in thousandths of a gram.
#[derive(Debug, Clone, Copy)]
struct Flour {
    flour: u64,
    total: u64,
}

impl Flour {
    /// `None` when a line has no grams, or a starter or sub-recipe line has flour that is
    /// not known.
    fn of(draft: &DraftProposal, sub_flour: &[Option<u64>]) -> Option<Self> {
        let mut flour = 0u64;
        for (i, line) in draft.lines.iter().enumerate() {
            let grams = line.grams_x1000?;
            let in_line = match (&line.matched, line.role) {
                (Match::Section(_), _) => sub_flour.get(i).copied().flatten()?,
                (_, IngredientRole::Flour) => grams,
                (_, IngredientRole::Starter) => {
                    let whole = HUNDRED + u64::from(line.hydration?.thousandths());
                    (u128::from(grams) * u128::from(HUNDRED) * 2 + u128::from(whole))
                        .checked_div(u128::from(whole) * 2)
                        .and_then(|f| u64::try_from(f).ok())?
                }
                _ => 0,
            };
            flour = flour.checked_add(in_line)?;
        }
        Some(Self {
            flour,
            total: draft.dough_grams_x1000?,
        })
    }

    /// The flour in `grams` of this section, rounded half up.
    fn in_grams(self, grams: u64) -> Option<u64> {
        let scaled = (u128::from(grams) * u128::from(self.flour) * 2 + u128::from(self.total))
            .checked_div(u128::from(self.total) * 2)?;
        u64::try_from(scaled).ok()
    }
}
