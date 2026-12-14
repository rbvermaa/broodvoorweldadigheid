//! Matches a name read from a photo to an existing ingredient (F20, ADR 0061 "Matching").
//! The word lists in this file are the whole vocabulary: synonyms, grains, Dutch compound
//! prefixes and filler words. Add words here, nowhere else.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use i18n::search_key;

use crate::formula::IngredientRole;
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
    ("milk", &["milk"]),
    ("melk", &["milk"]),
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

/// Whole ingredient names. A word in one of these names is not enough to identify
/// the ingredient: almond paste, almond flour and almonds are three different things.
const EQUIVALENTS: &[&[&str]] = &[
    &["raisins", "raisin", "rozijnen", "rozijn"],
    &[
        "sultanas",
        "sultana",
        "sultana raisins",
        "sultanarozijnen",
        "sultana rozijnen",
    ],
    &["golden raisins", "gele rozijnen", "gouden rozijnen"],
    &["currants", "currant", "dried currants", "krenten", "krent"],
    &["dates", "date", "dadels", "dadel"],
    &["figs", "fig", "vijgen", "vijg"],
    &["dried figs", "gedroogde vijgen"],
    &["dried apricots", "gedroogde abrikozen"],
    &[
        "dried cranberries",
        "gedroogde cranberries",
        "gedroogde veenbessen",
    ],
    &["candied peel", "gekonfijte schil", "gekonfijte schillen"],
    &[
        "candied orange peel",
        "gekonfijte sinaasappelschil",
        "gekonfijte sinaasappelschillen",
        "oranjesnippers",
    ],
    &[
        "candied lemon peel",
        "gekonfijte citroenschil",
        "gekonfijte citroenschillen",
    ],
    &["candied citron peel", "candied citron", "sukade", "sucade"],
    &[
        "orange zest",
        "sinaasappelrasp",
        "geraspte sinaasappelschil",
    ],
    &["lemon zest", "citroenrasp", "geraspte citroenschil"],
    &["almond paste", "amandelspijs", "amandel spijs"],
    &["marzipan", "marsepein"],
    &[
        "almond flour",
        "amandelmeel",
        "amandel meel",
        "amandelbloem",
    ],
    &["ground almonds", "gemalen amandelen"],
    &[
        "flaked almonds",
        "sliced almonds",
        "amandelschaafsel",
        "geschaafde amandelen",
    ],
    &["almonds", "almond", "amandelen", "amandel"],
    &["nuts", "nut", "noten", "noot"],
    &["mixed nuts", "gemengde noten", "notenmix"],
    &["hazelnuts", "hazelnut", "hazelnoten", "hazelnoot"],
    &["walnuts", "walnut", "walnoten", "walnoot"],
    &["pecans", "pecan", "pecan nuts", "pecannoten", "pecannoot"],
    &["peanuts", "peanut", "pinda s", "pinda"],
    &[
        "pistachios",
        "pistachio",
        "pistachio nuts",
        "pistachenoten",
        "pistachenoot",
    ],
    &[
        "cashews",
        "cashew",
        "cashew nuts",
        "cashewnoten",
        "cashewnoot",
    ],
    &["pine nuts", "pine kernels", "pijnboompitten"],
    &["seeds", "seed", "zaden", "zaad"],
    &["mixed seeds", "seed mix", "zadenmix", "gemengde zaden"],
    &[
        "sesame",
        "sesame seeds",
        "sesame seed",
        "sesam",
        "sesamzaad",
        "sesamzaadjes",
    ],
    &[
        "black sesame seeds",
        "black sesame",
        "zwart sesamzaad",
        "zwarte sesam",
    ],
    &[
        "sunflower seeds",
        "sunflower seed",
        "sunflower kernels",
        "zonnebloempitten",
        "zonnebloemzaad",
    ],
    &[
        "pumpkin seeds",
        "pumpkin seed",
        "pumpkin kernels",
        "pompoenpitten",
        "pompoenzaad",
    ],
    &[
        "flaxseed",
        "flaxseeds",
        "flax seed",
        "flax seeds",
        "linseed",
        "linseeds",
        "lijnzaad",
    ],
    &["ground flaxseed", "gemalen lijnzaad"],
    &["poppy seeds", "poppy seed", "maanzaad"],
    &["chia seeds", "chia seed", "chiazaad"],
    &["caraway seeds", "caraway", "karwijzaad", "karwij"],
    &["fennel seeds", "fennel seed", "venkelzaad"],
    &["anise seeds", "aniseed", "anijszaad"],
    &["cinnamon", "kaneel"],
    &["ground cinnamon", "kaneelpoeder", "gemalen kaneel"],
    &["cardamom", "kardemom", "kardamom"],
    &["nutmeg", "nootmuskaat"],
    &["cloves", "clove", "kruidnagels", "kruidnagel"],
    &["ginger", "gember"],
    &[
        "ground ginger",
        "ginger powder",
        "gemberpoeder",
        "gemalen gember",
    ],
    &["vanilla", "vanille"],
    &["vanilla extract", "vanille extract", "vanilleextract"],
    &["speculaas spices", "speculaaskruiden"],
    &["egg", "eggs", "ei", "eieren"],
    &["egg yolk", "egg yolks", "eidooier", "eidooiers", "eigeel"],
    &["egg white", "egg whites", "eiwit", "eiwitten"],
    &["butter", "boter", "roomboter"],
    &[
        "unsalted butter",
        "ongezouten boter",
        "ongezouten roomboter",
    ],
    &["salted butter", "gezouten boter", "gezouten roomboter"],
    &["milk", "melk"],
    &["whole milk", "full fat milk", "volle melk"],
    &["semi skimmed milk", "halfvolle melk"],
    &["skimmed milk", "skim milk", "magere melk"],
    &["buttermilk", "karnemelk"],
    &["milk powder", "powdered milk", "melkpoeder"],
    &["almond milk", "amandelmelk"],
    &["oat milk", "havermelk"],
    &["soy milk", "soya milk", "sojamelk"],
    &["cream", "room"],
    &["whipping cream", "slagroom"],
    &["sugar", "suiker"],
    &["granulated sugar", "kristalsuiker"],
    &["caster sugar", "castor sugar", "fijne kristalsuiker"],
    &[
        "icing sugar",
        "powdered sugar",
        "confectioners sugar",
        "poedersuiker",
    ],
    &["cane sugar", "rietsuiker"],
    &["brown sugar", "bruine suiker"],
    &["soft brown sugar", "bruine basterdsuiker"],
    &["vanilla sugar", "vanillesuiker"],
    &["pearl sugar", "parelsuiker"],
    &["yeast", "gist"],
    &["fresh yeast", "compressed yeast", "verse gist", "persgist"],
    &[
        "dry yeast",
        "dried yeast",
        "droge gist",
        "gedroogde gist",
        "drooggist",
    ],
    &[
        "instant yeast",
        "instant dry yeast",
        "instant dried yeast",
        "instantgist",
        "instant gist",
        "instant droge gist",
        "instant drooggist",
    ],
    &[
        "active dry yeast",
        "active dried yeast",
        "actieve droge gist",
        "actieve gedroogde gist",
        "actieve drooggist",
    ],
    &["baking powder", "bakpoeder"],
    &[
        "baking soda",
        "bicarbonate of soda",
        "zuiveringszout",
        "natriumbicarbonaat",
    ],
    &["olive oil", "olijfolie"],
    &["sunflower oil", "zonnebloemolie"],
    &["cocoa powder", "cacao powder", "cacaopoeder"],
    &["chocolate", "chocolade"],
    &["dark chocolate", "pure chocolade"],
    &["milk chocolate", "melkchocolade", "melk chocolade"],
    &["chocolate milk", "chocolademelk", "chocolade melk"],
    &["white chocolate", "witte chocolade"],
    &["chocolate chips", "chocoladedruppels"],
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

const OPTIONAL_WORDS: &[&str] = &[
    "the",
    "de",
    "het",
    "biologisch",
    "biologische",
    "organic",
    "bio",
];

/// Dropped only after matching complete names such as "fijne kristalsuiker".
const FILLER: &[&str] = &["of", "fine", "fijn", "fijne", "type", "tipo"];

const WHOLE: &str = "whole";

/// Shorter tokens must be spelled exactly in a fuzzy match.
const FUZZY_MIN_CHARS: usize = 5;

/// Folded ingredient and label names, with their Dutch and English search terms.
#[must_use]
pub fn ingredient_search_terms(ingredient: &Ingredient) -> String {
    let mut terms = BTreeSet::new();
    for text in [&ingredient.name, &ingredient.label_name] {
        let folded = search_key(text.trim());
        if folded.is_empty() || !terms.insert(folded) {
            continue;
        }
        let name = Name::new(text);
        if let Some(aliases) = name.aliases {
            terms.extend(aliases.iter().copied().map(str::to_owned));
            continue;
        }
        for aliases in &name.phrases {
            terms.extend(aliases.iter().copied().map(str::to_owned));
        }
        for token in &name.tokens {
            terms.extend(spellings(token).map(str::to_owned));
        }
        for &(spelling, tokens) in SYNONYMS {
            if tokens.len() > 1 && tokens.iter().all(|t| name.tokens.contains(*t)) {
                terms.insert(spelling.to_owned());
            }
        }
        for prefix in PREFIXES {
            if !synonym(prefix)
                .is_some_and(|tokens| tokens.iter().all(|t| name.grains.contains(*t)))
            {
                continue;
            }
            if name.tokens.contains("flour") {
                let whole = name.tokens.contains(WHOLE);
                if whole {
                    terms.insert(format!("{prefix}volkorenmeel"));
                    terms.insert(format!("volkoren{prefix}meel"));
                } else {
                    terms.insert(format!("{prefix}bloem"));
                }
                let meal = format!("{prefix}meel");
                if is_wholegrain(&meal) == whole {
                    terms.insert(meal);
                }
            }
            if name.tokens.contains("starter") {
                terms.insert(format!("{prefix}desem"));
                terms.insert(format!("{prefix}zuurdesem"));
            }
            if name.tokens.contains("milk") {
                terms.insert(format!("{prefix}melk"));
            }
        }
    }
    terms.into_iter().collect::<Vec<_>>().join(" ")
}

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
/// 2. an equivalent ingredient or label name;
/// 3. the tokens of one name all in the other, with the same wholegrain token;
/// 4. every token paired with one of the other name's, allowing one edit in tokens of
///    [`FUZZY_MIN_CHARS`] or more.
///
/// Only explicit translations can bypass the grain spelling check.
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
    let read = Name::new(name);
    let same_words = pick(ingredients.iter(), false, |i| {
        let mut candidate = words(&i.name);
        candidate.sort_unstable();
        candidate == sorted && read.ingredients == Name::new(&i.name).ingredients
    });
    if same_words != Found::None {
        return same_words;
    }

    if read.tokens.is_empty() {
        return Found::None;
    }
    let names: Vec<_> = ingredients
        .iter()
        .map(|ingredient| (ingredient, Name::new(&ingredient.name)))
        .collect();
    let equivalent = pick(
        names
            .iter()
            .filter(|(ingredient, stored)| {
                read.same(stored) || read.matches_label(ingredient, stored)
            })
            .map(|(ingredient, _)| *ingredient),
        true,
        |_| true,
    );
    if equivalent != Found::None {
        return equivalent;
    }
    let steps: [&dyn Fn(&Name) -> bool; 2] = [
        &|candidate| {
            !read.needs_full_match()
                && !candidate.needs_full_match()
                && wholegrain(candidate) == wholegrain(&read)
                && (candidate.tokens.is_subset(&read.tokens)
                    || read.tokens.is_subset(&candidate.tokens))
        },
        &|candidate| read.typo_matches(candidate),
    ];
    for step in steps {
        let found = pick(
            names
                .iter()
                .filter(|(_, n)| !n.tokens.is_empty() && n.grains == read.grains && step(n))
                .map(|(i, _)| *i),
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
    let whole = wholegrain(&name);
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
    words: Vec<String>,
    tokens: BTreeSet<String>,
    aliases: Option<Aliases>,
    phrases: Vec<Aliases>,
    /// Word order distinguishes milk chocolate from chocolate milk, and egg white from a white egg.
    ingredients: Vec<&'static str>,
    /// The grain tokens, and `~word` for any other word that contains a grain's spelling or
    /// is one edit from one, such as "ryeflour" or "rey": such a word matches nothing similar.
    grains: BTreeSet<String>,
}

impl Name {
    fn new(name: &str) -> Self {
        let key = search_key(name);
        let mut words = joined(&key);
        words.retain(|word| !OPTIONAL_WORDS.contains(&word.as_str()));
        let aliases = equivalents(&words.join(" ")).or_else(|| {
            let (noun, qualifier) = key.split_once(", ")?;
            equivalents(&format!("{} {}", qualifier.trim(), noun.trim()))
        });
        let phrases = aliases.map_or_else(|| ingredient_phrases(&words), |group| vec![group]);
        let mut ingredients = Vec::new();
        let mut tokens = BTreeSet::new();
        let mut after_type = false;
        for word in &words {
            let word = word.as_str();
            let type_number = word.chars().all(|c| c.is_ascii_digit()) && after_type;
            after_type = matches!(word, "type" | "tipo");
            if type_number || is_filler(word) {
                continue;
            }
            for token in known(word).unwrap_or_else(|| vec![word]) {
                if let Some(group) = equivalents(token) {
                    ingredients.push(group[0]);
                } else if token == "white" {
                    ingredients.push("white");
                }
                tokens.insert(token.to_owned());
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
                } else if phrases.iter().any(|group| {
                    group
                        .iter()
                        .any(|name| name.split_whitespace().any(|part| part == token))
                }) {
                    None
                } else {
                    grainy(token).then(|| format!("~{token}"))
                }
            })
            .collect();
        Self {
            words,
            tokens,
            grains,
            aliases,
            phrases,
            ingredients,
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self.aliases, other.aliases) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.tokens == other.tokens && self.phrases == other.phrases,
            _ => false,
        }
    }

    fn needs_full_match(&self) -> bool {
        !self.phrases.is_empty()
    }

    fn typo_matches(&self, other: &Self) -> bool {
        if !self.needs_full_match() && !other.needs_full_match() {
            return pair_up(&self.tokens, &other.tokens);
        }
        (self.aliases.is_none() || other.aliases.is_none())
            && self.words.len() == other.words.len()
            && self.words.iter().zip(&other.words).all(|(a, b)| {
                a == b || ((equivalents(a).is_none() || equivalents(b).is_none()) && pairs(a, b))
            })
    }

    fn matches_label(&self, ingredient: &Ingredient, stored: &Self) -> bool {
        if ingredient.label_name.trim().is_empty() {
            return false;
        }
        let starter =
            ingredient.role == IngredientRole::Starter || stored.tokens.contains("starter");
        let flour = ingredient.role == IngredientRole::Flour || stored.tokens.contains("flour");
        if starter != self.tokens.contains("starter")
            || ((!stored.grains.is_empty() || starter) && stored.grains != self.grains)
            || ((flour || starter) && wholegrain(stored) != wholegrain(self))
        {
            return false;
        }
        self.same(&Self::new(&ingredient.label_name))
            && (!stored.needs_full_match() || self.phrases == stored.phrases)
    }
}

type Aliases = &'static [&'static str];

static BY_PHRASE: LazyLock<BTreeMap<&str, Aliases>> = LazyLock::new(|| {
    EQUIVALENTS
        .iter()
        .flat_map(|&group| group.iter().map(move |&name| (name, group)))
        .collect()
});

fn equivalents(phrase: &str) -> Option<Aliases> {
    BY_PHRASE.get(phrase).copied()
}

fn ingredient_phrases(mut words: &[String]) -> Vec<Aliases> {
    static LONGEST: LazyLock<usize> = LazyLock::new(|| {
        BY_PHRASE
            .keys()
            .map(|name| name.split_whitespace().count())
            .max()
            .unwrap_or(0)
    });
    let mut groups = Vec::new();
    while !words.is_empty() {
        let longest = (1..=words.len().min(*LONGEST))
            .rev()
            .find_map(|len| equivalents(&words[..len].join(" ")).map(|group| (len, group)));
        if let Some((len, group)) = longest {
            groups.push(group);
            words = &words[len..];
        } else {
            if let Some(tokens) = known(&words[0]) {
                groups.extend(tokens.into_iter().filter_map(equivalents));
            }
            words = &words[1..];
        }
    }
    groups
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
    fn f20_all_ingredient_equivalents_match_only_their_own_group() {
        let mut seen = BTreeSet::new();
        for &aliases in EQUIVALENTS {
            for &spelling in aliases {
                assert!(seen.insert(spelling), "{spelling} is listed twice");
                let name = Name::new(spelling);
                assert_eq!(name.aliases, Some(aliases), "{spelling}");
                for &other in aliases {
                    assert!(name.same(&Name::new(other)), "{spelling} → {other}");
                }
            }
        }
    }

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
