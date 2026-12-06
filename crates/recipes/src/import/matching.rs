//! Matches a name read from a photo to an existing ingredient (F20, ADR 0061 "Matching").
//! The word lists in this file are the whole vocabulary: synonyms, grains, Dutch compound
//! prefixes and filler words. Add words here, nowhere else.

use std::collections::BTreeSet;

use i18n::search_key;

use crate::ingredients::Ingredient;
use crate::wholegrain::is_wholegrain;

/// Every spelling, after `search_key`, and the canonical tokens it stands for. "meel"
/// gets its wholegrain meaning from [`is_wholegrain`].
const SYNONYMS: &[(&str, &[&str])] = &[
    ("whole", &["whole"]),
    ("wholemeal", &["whole"]),
    ("wholegrain", &["whole"]),
    ("wholewheat", &["whole", "wheat"]),
    ("volkoren", &["whole"]),
    ("integraal", &["whole"]),
    ("flour", &["flour"]),
    ("bloem", &["flour"]),
    ("meel", &["flour"]),
    ("rye", &["rye"]),
    ("rogge", &["rye"]),
    ("wheat", &["wheat"]),
    ("tarwe", &["wheat"]),
    ("spelt", &["spelt"]),
    ("emmer", &["emmer"]),
    ("einkorn", &["einkorn"]),
    ("eenkoorn", &["einkorn"]),
    ("khorasan", &["khorasan"]),
    ("kamut", &["khorasan"]),
    ("barley", &["barley"]),
    ("gerst", &["barley"]),
    ("oat", &["oat"]),
    ("oats", &["oat"]),
    ("haver", &["oat"]),
    ("buckwheat", &["buckwheat"]),
    ("boekweit", &["buckwheat"]),
    ("rice", &["rice"]),
    ("rijst", &["rice"]),
    ("maize", &["maize"]),
    ("corn", &["maize"]),
    ("mais", &["maize"]),
    ("millet", &["millet"]),
    ("gierst", &["millet"]),
    ("teff", &["teff"]),
    ("durum", &["durum"]),
    ("sorghum", &["sorghum"]),
    ("water", &["water"]),
    ("salt", &["salt"]),
    ("zout", &["salt"]),
    ("yeast", &["yeast"]),
    ("gist", &["yeast"]),
    ("sourdough", &["starter"]),
    ("starter", &["starter"]),
    ("levain", &["starter"]),
    ("desem", &["starter"]),
    ("zuurdesem", &["starter"]),
    ("honey", &["honey"]),
    ("honing", &["honey"]),
    ("seeds", &["seeds"]),
    ("zaden", &["seeds"]),
    ("malt", &["malt"]),
    ("mout", &["malt"]),
];

/// Canonical grain tokens. Two names with different grains never match.
const GRAINS: &[&str] = &[
    "rye",
    "wheat",
    "spelt",
    "emmer",
    "einkorn",
    "khorasan",
    "barley",
    "oat",
    "buckwheat",
    "rice",
    "maize",
    "millet",
    "teff",
    "durum",
    "sorghum",
];

/// A word that starts with one of these and ends in a known word or compound is split:
/// "roggebloem" is "rogge" and "bloem", "roggevolkorenmeel" "rogge", "volkoren" and "meel".
const PREFIXES: &[&str] = &[
    "rogge", "tarwe", "spelt", "volkoren", "emmer", "einkorn", "eenkoorn", "kamut", "khorasan",
    "gerst", "haver", "boekweit", "rijst", "mais", "gierst", "durum",
];

/// Left out, as are type numbers: "T65", or a number after "type" or "tipo" ("type 550").
const FILLER: &[&str] = &[
    "of",
    "the",
    "de",
    "het",
    "fine",
    "fijn",
    "fijne",
    "biologisch",
    "biologische",
    "organic",
    "bio",
    "type",
    "tipo",
];

const WHOLE: &str = "whole";

/// Shorter tokens must be spelled exactly in a fuzzy match.
const FUZZY_MIN_CHARS: usize = 5;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Found<'a> {
    None,
    /// `similar` when the names differ in more than case, accents, spacing and word order.
    One {
        ingredient: &'a Ingredient,
        similar: bool,
    },
    Many,
}

/// The existing ingredient for `name`. In order, the first step with a hit decides; more
/// than one hit is [`Found::Many`]:
/// 1. the same `search_key`, then the same words in any order;
/// 2. the same canonical tokens;
/// 3. the tokens of one name all in the other, with the same wholegrain token;
/// 4. every token paired with one of the other name's, allowing one edit in tokens of
///    [`FUZZY_MIN_CHARS`] or more.
///
/// Steps 2 to 4 only join names with the same grains, spelled exactly.
pub(super) fn find<'a>(name: &str, ingredients: &'a [Ingredient]) -> Found<'a> {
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
    let exact = pick(ingredients.iter(), false, |i| words(&i.name) == read);
    if exact != Found::None {
        return exact;
    }
    let same_words = pick(ingredients.iter(), false, |i| {
        let mut candidate = words(&i.name);
        candidate.sort_unstable();
        candidate == sorted
    });
    if same_words != Found::None {
        return same_words;
    }

    let read = Name::new(name);
    if read.tokens.is_empty() {
        return Found::None;
    }
    let names: Vec<(&Ingredient, Name)> = ingredients
        .iter()
        .map(|ingredient| (ingredient, Name::new(&ingredient.name)))
        .filter(|(_, candidate)| !candidate.tokens.is_empty() && candidate.grains == read.grains)
        .collect();
    let steps: [&dyn Fn(&Name) -> bool; 3] = [
        &|candidate| candidate.tokens == read.tokens,
        &|candidate| {
            wholegrain(candidate) == wholegrain(&read)
                && (candidate.tokens.is_subset(&read.tokens)
                    || read.tokens.is_subset(&candidate.tokens))
        },
        &|candidate| pair_up(&read.tokens, &candidate.tokens),
    ];
    for step in steps {
        let found = pick(
            names.iter().filter(|(_, n)| step(n)).map(|(i, _)| *i),
            true,
            |_| true,
        );
        if found != Found::None {
            return found;
        }
    }
    Found::None
}

/// The one grain a name says, spelled exactly, and whether it says wholegrain. No grain
/// word is `Some(None)`; two grains, or a word that only looks like one, is `None`.
pub(super) fn grain(name: &str) -> Option<(Option<&'static str>, bool)> {
    let name = Name::new(name);
    let whole = name.tokens.contains(WHOLE);
    let mut grains = name.grains.iter();
    match (grains.next(), grains.next()) {
        (None, _) => Some((None, whole)),
        (Some(only), None) => GRAINS
            .iter()
            .find(|grain| **grain == only.as_str())
            .map(|grain| (Some(*grain), whole)),
        (Some(_), Some(_)) => None,
    }
}

/// Also true for any word one edit from a spelling of "whole", however short, so a typo
/// never makes sifted flour a subset.
fn wholegrain(name: &Name) -> bool {
    name.tokens
        .iter()
        .any(|token| spellings(WHOLE).any(|spelling| distance(token, spelling) <= 1))
}

fn pick<'a>(
    ingredients: impl Iterator<Item = &'a Ingredient>,
    similar: bool,
    same: impl Fn(&Ingredient) -> bool,
) -> Found<'a> {
    let mut hits = ingredients.filter(|ingredient| same(ingredient));
    match (hits.next(), hits.next()) {
        (None, _) => Found::None,
        (Some(ingredient), None) => Found::One {
            ingredient,
            similar,
        },
        (Some(_), Some(_)) => Found::Many,
    }
}

#[derive(Debug)]
struct Name {
    tokens: BTreeSet<String>,
    /// The grain tokens, and `~word` for any other word that contains a grain's spelling or
    /// is one edit from one, such as "ryeflour" or "rey": such a word matches nothing similar.
    grains: BTreeSet<String>,
}

impl Name {
    fn new(name: &str) -> Self {
        let mut tokens = BTreeSet::new();
        let mut after_type = false;
        for word in &joined(&search_key(name)) {
            let word = word.as_str();
            let type_number = word.chars().all(|c| c.is_ascii_digit()) && after_type;
            after_type = matches!(word, "type" | "tipo");
            if type_number || is_filler(word) {
                continue;
            }
            match known(word) {
                Some(canonical) => tokens.extend(canonical.into_iter().map(str::to_owned)),
                None => {
                    tokens.insert(word.to_owned());
                }
            }
        }
        if is_wholegrain(name) {
            tokens.insert(WHOLE.to_owned());
        }
        let grains = tokens
            .iter()
            .filter_map(|token| {
                if GRAINS.contains(&token.as_str()) {
                    Some(token.clone())
                } else {
                    grainy(token).then(|| format!("~{token}"))
                }
            })
            .collect();
        Self { tokens, grains }
    }
}

/// The words of `key`, with two neighbours joined when together they are one known word:
/// "buck wheat" and "whole-grain" become "buckwheat" and "wholegrain".
fn joined(key: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in key
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        match words.last_mut() {
            Some(last) if synonym(&format!("{last}{word}")).is_some() => last.push_str(word),
            _ => words.push(word.to_owned()),
        }
    }
    words
}

fn is_filler(word: &str) -> bool {
    FILLER.contains(&word)
        || word
            .strip_prefix('t')
            .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

fn synonym(word: &str) -> Option<&'static [&'static str]> {
    SYNONYMS
        .iter()
        .find(|(spelling, _)| *spelling == word)
        .map(|(_, canonical)| *canonical)
}

/// The canonical tokens of a known word or compound.
fn known(word: &str) -> Option<Vec<&'static str>> {
    if let Some(canonical) = synonym(word) {
        return Some(canonical.to_vec());
    }
    PREFIXES.iter().find_map(|prefix| {
        let rest = word.strip_prefix(prefix)?;
        let mut canonical = synonym(prefix)?.to_vec();
        canonical.extend(known(rest)?);
        Some(canonical)
    })
}

/// The spellings of a canonical token: itself and every synonym of it alone.
fn spellings(token: &str) -> impl Iterator<Item = &str> {
    std::iter::once(token).chain(
        SYNONYMS
            .iter()
            .filter(move |(_, canonical)| *canonical == [token])
            .map(|(spelling, _)| *spelling),
    )
}

fn grainy(token: &str) -> bool {
    token.chars().count() >= 3
        && GRAINS
            .iter()
            .flat_map(|grain| spellings(grain))
            .any(|spelling| token.contains(spelling) || distance(token, spelling) <= 1)
}

/// One edit apart in some spelling of each, counting only spellings of
/// [`FUZZY_MIN_CHARS`] or more, so a typo on either side is forgiven.
fn pairs(a: &str, b: &str) -> bool {
    let long = |spelling: &&str| spelling.chars().count() >= FUZZY_MIN_CHARS;
    a == b
        || spellings(a)
            .filter(long)
            .any(|x| spellings(b).filter(long).any(|y| distance(x, y) <= 1))
}

/// Whether every read token pairs with its own candidate token and none is left over.
fn pair_up(read: &BTreeSet<String>, candidate: &BTreeSet<String>) -> bool {
    if read.len() != candidate.len() {
        return false;
    }
    let read: Vec<&str> = read.iter().map(String::as_str).collect();
    let candidate: Vec<&str> = candidate.iter().map(String::as_str).collect();
    let mut owner = vec![None; candidate.len()];
    (0..read.len()).all(|r| {
        augment(
            r,
            &read,
            &candidate,
            &mut owner,
            &mut vec![false; candidate.len()],
        )
    })
}

/// Kuhn's augmenting path: pairs read token `r`, moving earlier pairs when needed.
fn augment(
    r: usize,
    read: &[&str],
    candidate: &[&str],
    owner: &mut [Option<usize>],
    seen: &mut [bool],
) -> bool {
    for c in 0..candidate.len() {
        if seen[c] || !pairs(read[r], candidate[c]) {
            continue;
        }
        seen[c] = true;
        let free = match owner[c] {
            None => true,
            Some(other) => augment(other, read, candidate, owner, seen),
        };
        if free {
            owner[c] = Some(r);
            return true;
        }
    }
    false
}

/// Edits from `a` to `b`: insert, delete, replace, or swap two neighbouring letters.
/// Above 1 it only says "more than 1": longer names are not compared in full.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 1 {
        return 2;
    }
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_one_edit_each() {
        assert_eq!(distance("flour", "flour"), 0);
        assert_eq!(distance("flour", "fluor"), 1);
        assert_eq!(distance("wholemeal", "wholemael"), 1);
        assert_eq!(distance("rye", "ryes"), 1);
        assert!(distance("rye", "wheat") > 1);
        assert!(distance("", "rye") > 1);
    }

    #[test]
    fn names_become_canonical_tokens() {
        let tokens = |name: &str| -> Vec<String> { Name::new(name).tokens.into_iter().collect() };
        assert_eq!(tokens("Rye Wholemeal Flour"), ["flour", "rye", "whole"]);
        assert_eq!(tokens("roggemeel"), ["flour", "rye", "whole"]);
        assert_eq!(tokens("Tarwebloem type 550"), ["flour", "wheat"]);
        assert_eq!(tokens("Biologische T65 de bloem"), ["flour"]);
        assert_eq!(tokens("whole-grain spelt"), ["spelt", "whole"]);
        assert_eq!(tokens("maismeel"), ["flour", "maize"]);
        assert_eq!(tokens("roggevolkorenmeel"), ["flour", "rye", "whole"]);
        assert_eq!(
            Name::new("Rey").grains.into_iter().collect::<Vec<_>>(),
            ["~rey"]
        );
    }
}
