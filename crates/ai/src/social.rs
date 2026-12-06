//! Instagram post drafts for a Bread Drop (ADR 0066). The model writes a caption from
//! public shop facts that Rust collects; a person reviews it and posts it by hand. The
//! prompt never holds customer data.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use domain::{AiTaskId, BakeDayId, Clock, StaffUserId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection};

use crate::client::{Failure, Output, Reply, Temperature};
use crate::provider::Provider;
use crate::tasks::{self, Error, Kind, NewTask, Task};

/// Instagram's limit for a caption, in characters.
pub const MAX_CAPTION_CHARS: usize = 2200;
/// The earlier drafts a new attempt is told about.
pub const MAX_EARLIER: usize = 3;
pub const MAX_HINT_CHARS: usize = 200;
/// Each attempt should read differently; Claude takes no temperature and varies on the
/// prompt alone.
pub const TEMPERATURE: Temperature = Temperature::tenths(9);

/// One way to open a post per attempt, in turn.
const ANGLES: [&str; 5] = [
    "Open with what is baked this week.",
    "Open with one detail the facts give about one of the breads, such as its weight.",
    "Open with the charity if the facts name one, then say what is baked.",
    "Open with the bake day and keep the whole post to two short paragraphs.",
    "Open with a short question or remark to the readers, then say what is baked.",
];

/// What a post may say about a drop. Every text is ready to print, in Dutch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub bakery: String,
    /// Such as `zaterdag 12 december 2026`.
    pub bake_day: String,
    pub pickup: Option<PickupFact>,
    /// Day and time, such as `donderdag 10 december 2026, 22:00`.
    pub deadline: Option<String>,
    pub menu: Vec<MenuFact>,
    /// `None` for a normal sale.
    pub charity: Option<CharityFact>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupFact {
    pub day: String,
    pub from: String,
    pub until: String,
    pub place: String,
    pub address: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuFact {
    pub name: String,
    pub description: String,
    pub weight_g: Option<i32>,
    pub price: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharityFact {
    pub name: String,
    pub text: String,
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Facts {
    /// The facts as the prompt carries them.
    #[must_use]
    pub fn block(&self) -> String {
        let mut out = String::from("Facts (use only these; add no others):\n");
        let _ = writeln!(out, "- Bakery: {}", one_line(&self.bakery));
        let _ = writeln!(out, "- Bake day: {}", self.bake_day);
        match &self.pickup {
            Some(pickup) => {
                let _ = write!(
                    out,
                    "- Pickup: {}, between {} and {}, at {}",
                    pickup.day,
                    pickup.from,
                    pickup.until,
                    one_line(&pickup.place)
                );
                let address = one_line(&pickup.address);
                if !address.is_empty() {
                    let _ = write!(out, " ({address})");
                }
                out.push('\n');
            }
            None => out.push_str("- Pickup: not set yet; do not mention a pickup time or place\n"),
        }
        match &self.deadline {
            Some(deadline) => {
                let _ = writeln!(out, "- Order deadline: {deadline}");
            }
            None => out.push_str("- Order deadline: none; do not mention one\n"),
        }
        if self.menu.is_empty() {
            out.push_str("- Menu: not set yet; do not name any bread\n");
        } else {
            out.push_str("- Menu:\n");
        }
        for item in &self.menu {
            let _ = write!(out, "  - {}", one_line(&item.name));
            let description = one_line(&item.description);
            if !description.is_empty() {
                let _ = write!(out, "; {description}");
            }
            if let Some(grams) = item.weight_g {
                let _ = write!(out, "; {grams} g");
            }
            let _ = writeln!(out, "; {}", item.price);
        }
        match &self.charity {
            Some(charity) => {
                let _ = write!(out, "- Charity: {}", one_line(&charity.name));
                let text = one_line(&charity.text);
                if !text.is_empty() {
                    let _ = write!(out, "; {text}");
                }
                out.push('\n');
            }
            None => out.push_str("- Charity: none this time; do not name a charity\n"),
        }
        out.push_str(
            "- Ordering: on the website; the link is in the Instagram bio (\"link in bio\"). \
             Never write a web address.",
        );
        out
    }
}

/// The owner's texts from Settings, or their defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Texts<'a> {
    pub instructions: &'a str,
    pub style: &'a str,
    pub examples: &'a str,
}

/// What differs per attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt<'a> {
    /// Earlier drafts for the drop, newest first; the first [`MAX_EARLIER`] are shown.
    pub earlier: &'a [String],
    /// The owner's wish for this attempt, such as `korter`; empty for none.
    pub hint: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub system: String,
    pub user: String,
}

impl Prompt {
    /// As `ai_task.prompt` keeps it.
    #[must_use]
    pub fn stored(&self) -> String {
        format!("{}\n\n---\n\n{}", self.system, self.user)
    }

    /// For a chat app: the whole prompt as one text, asking for the caption only.
    #[must_use]
    pub fn chat(&self) -> String {
        format!(
            "{}\n\n{}\n\nAnswer with only the caption text.",
            self.system, self.user
        )
    }
}

/// The owner's instructions, style and examples, then the facts, which are always added
/// and cannot be edited away, then what makes this attempt its own.
#[must_use]
pub fn prompt(texts: Texts<'_>, facts: &Facts, attempt: Attempt<'_>) -> Prompt {
    let mut system = format!(
        "{}\n\nStyle of the posts:\n{}",
        texts.instructions.trim(),
        texts.style.trim()
    );
    let examples = texts.examples.trim();
    if !examples.is_empty() {
        let _ = write!(
            system,
            "\n\nExample posts in this style. Copy their tone, never their facts:\n{examples}"
        );
    }
    let mut user = facts.block();
    let earlier = &attempt.earlier[..attempt.earlier.len().min(MAX_EARLIER)];
    if !earlier.is_empty() {
        user.push_str(
            "\n\nEarlier drafts for this bake day. Write a clearly different one: another \
             opening, other sentences.",
        );
        for (n, draft) in earlier.iter().enumerate() {
            let _ = write!(user, "\n\nEarlier draft {}:\n{}", n + 1, draft.trim());
        }
    }
    let angle = ANGLES[attempt.earlier.len() % ANGLES.len()];
    let _ = write!(user, "\n\nFor this draft: {angle}");
    let hint = one_line(attempt.hint);
    if !hint.is_empty() {
        let _ = write!(user, "\n\nThe baker's wish for this draft: {hint}");
    }
    user.push_str("\n\nWrite the caption now, in Dutch.");
    Prompt { system, user }
}

/// The model's answer: the caption and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caption {
    pub caption: String,
}

impl Output for Caption {
    const SCHEMA_NAME: &'static str = "instagram_caption";

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": { "caption": { "type": "string" } },
            "required": ["caption"],
            "additionalProperties": false,
        })
    }

    fn check(&self) -> Result<(), String> {
        if self.caption.trim().is_empty() {
            return Err("the caption is empty".to_owned());
        }
        Ok(())
    }
}

/// Asks for one caption.
///
/// # Errors
/// See [`Provider::complete_at`].
pub async fn draft(provider: &Provider, prompt: &Prompt) -> Result<Reply<Caption>, Failure> {
    provider
        .complete_at::<Caption>(&prompt.system, &prompt.user, &[], TEMPERATURE)
        .await
}

/// The caption in a stored answer; `None` when it does not read.
#[must_use]
pub fn caption_of(raw_output: &str) -> Option<String> {
    serde_json::from_str::<Caption>(raw_output)
        .ok()
        .map(|answer| answer.caption.trim().to_owned())
        .filter(|caption| !caption.is_empty())
}

/// Something in a draft the owner should look at before posting. None of these block
/// copying.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Warning {
    /// A web address; the posts say "link in bio".
    Url,
    /// A hashtag while the style asks for none.
    Hashtag,
    /// A time that is not in the facts, such as `10:30`.
    UnknownTime(String),
    /// A weekday, month or date that is not in the facts, such as `vrijdag` or `5 januari`.
    UnknownDay(String),
    /// Longer than [`MAX_CAPTION_CHARS`]; holds the length.
    TooLong(usize),
}

const WEEKDAYS: [&str; 7] = [
    "maandag",
    "dinsdag",
    "woensdag",
    "donderdag",
    "vrijdag",
    "zaterdag",
    "zondag",
];

const MONTHS: [&str; 12] = [
    "januari",
    "februari",
    "maart",
    "april",
    "mei",
    "juni",
    "juli",
    "augustus",
    "september",
    "oktober",
    "november",
    "december",
];

const TLDS: [&str; 12] = [
    "nl", "com", "org", "net", "be", "eu", "ly", "io", "app", "shop", "frl", "info",
];

/// Whether the style description asks for posts without hashtags.
#[must_use]
pub fn forbids_hashtags(style: &str) -> bool {
    let style = style.to_lowercase();
    [
        "no hashtag",
        "geen hashtag",
        "without hashtag",
        "zonder hashtag",
    ]
    .iter()
    .any(|phrase| style.contains(phrase))
}

fn has_url(text: &str) -> bool {
    text.split_whitespace().any(|token| {
        let token = token
            .trim_matches(|c: char| !c.is_alphanumeric() && c != '@')
            .to_lowercase();
        if token.contains("://") || token.starts_with("www.") {
            return true;
        }
        if token.contains('@') {
            return false;
        }
        let host = token.split('/').next().unwrap_or_default();
        host.rsplit_once('.')
            .is_some_and(|(name, tld)| TLDS.contains(&tld) && name.chars().any(char::is_alphabetic))
    })
}

fn has_hashtag(text: &str) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '#' && chars.peek().is_some_and(|next| next.is_alphanumeric()) {
            return true;
        }
    }
    false
}

/// Words a clock time follows: `om 9 uur`, `tussen 10.00 en 12.30`.
const TIME_WORDS: [&str; 7] = ["om", "tot", "vanaf", "van", "tussen", "en", "rond"];

/// The clock times in `text` as `H:MM`: `11:00`, `09.30 uur`, `11u30`, and after a word
/// such as `om` or `tussen` also `10.00`, `11 uur` and `11u`. A bare `18 uur` is a
/// duration ("18 uur gerezen") and `6.50` a price.
fn times(text: &str) -> BTreeSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let digits = |from: usize| {
        chars.get(from..).map_or(0, |rest| {
            rest.iter().take_while(|c| c.is_ascii_digit()).count()
        })
    };
    let number = |from: usize, len: usize| {
        chars[from..from + len]
            .iter()
            .collect::<String>()
            .parse::<u32>()
            .ok()
    };
    let word_after = |from: usize| -> String {
        chars.get(from..).map_or_else(String::new, |rest| {
            rest.iter()
                .skip_while(|c| c.is_whitespace())
                .take_while(|c| c.is_alphabetic())
                .flat_map(|c| c.to_lowercase())
                .collect()
        })
    };
    let hour_word = |from: usize| matches!(word_after(from).as_str(), "uur" | "u");
    let after_time_word = |at: usize| {
        let mut word: Vec<char> = chars[..at]
            .iter()
            .rev()
            .skip_while(|c| c.is_whitespace())
            .take_while(|c| c.is_alphabetic())
            .flat_map(|c| c.to_lowercase())
            .collect();
        word.reverse();
        TIME_WORDS.contains(&word.iter().collect::<String>().as_str())
    };
    let blanks = |from: usize| {
        chars.get(from..).map_or(0, |rest| {
            rest.iter().take_while(|c| c.is_whitespace()).count()
        })
    };
    let range_follows = |from: usize| {
        let dash = from + blanks(from);
        matches!(chars.get(dash), Some('-' | '–')) && digits(dash + 1 + blanks(dash + 1)) > 0
    };
    let after_range = |at: usize| {
        let mut before = chars[..at].iter().rev().skip_while(|c| c.is_whitespace());
        matches!(before.next(), Some('-' | '–'))
            && before
                .find(|c| !c.is_whitespace())
                .is_some_and(char::is_ascii_digit)
    };
    let mut found = BTreeSet::new();
    let mut at = 0;
    while at < chars.len() {
        let len = digits(at);
        if len == 0 {
            at += 1;
            continue;
        }
        let end = at + len;
        let after_number = at > 0 && matches!(chars[at - 1], ':' | '.' | ',');
        if len <= 2
            && !after_number
            && let Some(hour) = number(at, len).filter(|hour| *hour <= 24)
        {
            let separator = chars.get(end).copied();
            let minutes = digits(end + 1);
            let minute = (minutes == 2)
                .then(|| number(end + 1, 2))
                .flatten()
                .filter(|minute| *minute <= 59);
            let dotted = || hour_word(end + 3) || after_time_word(at) || range_follows(end + 3);
            match (separator, minute) {
                (Some(':' | 'u' | 'U'), Some(minute)) => {
                    found.insert(format!("{hour}:{minute:02}"));
                    at = end + 3;
                    continue;
                }
                (Some('.'), Some(minute)) if dotted() => {
                    found.insert(format!("{hour}:{minute:02}"));
                    at = end + 3;
                    continue;
                }
                _ if hour_word(end) && (after_time_word(at) || after_range(at)) => {
                    found.insert(format!("{hour}:00"));
                }
                _ => {}
            }
        }
        at = end;
    }
    found
}

/// The weekdays, months and dates in `text`: `zaterdag` (also from `zaterdagochtend`),
/// `december`, `12 december`.
fn days(text: &str) -> BTreeSet<String> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let mut found = BTreeSet::new();
    for (n, word) in words.iter().enumerate() {
        if let Some(weekday) = WEEKDAYS.iter().find(|day| word.starts_with(**day)) {
            found.insert((*weekday).to_owned());
        }
        if MONTHS.contains(word) {
            found.insert((*word).to_owned());
            let day = n
                .checked_sub(1)
                .and_then(|before| words[before].parse::<u32>().ok())
                .filter(|day| (1..=31).contains(day));
            if let Some(day) = day {
                found.insert(format!("{day} {word}"));
            }
        }
    }
    found
}

/// Cheap checks on a draft against the facts it was written from: `facts` is
/// [`Facts::block`], `no_hashtags` whether the style it was asked in forbids them.
#[must_use]
pub fn check(caption: &str, facts: &str, no_hashtags: bool) -> Vec<Warning> {
    let mut warnings = Vec::new();
    if has_url(caption) {
        warnings.push(Warning::Url);
    }
    if no_hashtags && has_hashtag(caption) {
        warnings.push(Warning::Hashtag);
    }
    let known = times(facts);
    warnings.extend(
        times(caption)
            .into_iter()
            .filter(|time| !known.contains(time))
            .map(Warning::UnknownTime),
    );
    let known = days(facts);
    let unknown: Vec<String> = days(caption)
        .into_iter()
        .filter(|day| !known.contains(day))
        .collect();
    // "5 januari" already says the month is wrong.
    let dated: Vec<&String> = unknown.iter().filter(|day| day.contains(' ')).collect();
    warnings.extend(
        unknown
            .iter()
            .filter(|day| !dated.iter().any(|date| date.ends_with(&format!(" {day}"))))
            .cloned()
            .map(Warning::UnknownDay),
    );
    let length = caption.chars().count();
    if length > MAX_CAPTION_CHARS {
        warnings.push(Warning::TooLong(length));
    }
    warnings
}

/// A draft: its task, what the owner asked for and what it was written from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub task: Task,
    pub hint: String,
    /// [`Facts::block`] as the prompt carried it.
    pub facts: String,
    pub no_hashtags: bool,
}

impl Draft {
    /// The caption of a finished draft.
    #[must_use]
    pub fn caption(&self) -> Option<String> {
        self.task.raw_output.as_deref().and_then(caption_of)
    }

    /// What to look at in `caption`, this draft's text as it stands.
    #[must_use]
    pub fn warnings(&self, caption: &str) -> Vec<Warning> {
        check(caption, &self.facts, self.no_hashtags)
    }
}

/// A new draft for a drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewDraft<'a> {
    pub day: BakeDayId,
    /// As `ai_task.model` keeps it.
    pub model: &'a str,
    pub prompt: &'a Prompt,
    pub facts: &'a str,
    pub no_hashtags: bool,
    pub hint: &'a str,
    pub staff_user_id: Option<StaffUserId>,
}

/// Holds the drop until the transaction ends, so two callers cannot both find no draft
/// being written and each start one.
///
/// # Errors
/// [`Error::NotFound`] for an unknown bake day, or [`Error::Db`].
pub async fn lock_day(conn: &mut PgConnection, day: BakeDayId) -> Result<(), Error> {
    sqlx::query_scalar!(
        "SELECT id FROM bake_day WHERE id = $1 FOR UPDATE",
        day.get()
    )
    .fetch_optional(conn)
    .await?
    .map(|_| ())
    .ok_or(Error::NotFound)
}

/// A pending task for a post about a drop.
///
/// # Errors
/// [`Error::Db`], also for an unknown bake day or a hint over [`MAX_HINT_CHARS`].
pub async fn create(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    draft: &NewDraft<'_>,
) -> Result<AiTaskId, Error> {
    let mut tx = conn.begin().await?;
    let id = tasks::create(
        &mut tx,
        clock,
        &NewTask {
            kind: Kind::InstagramPost,
            model: draft.model,
            prompt: &draft.prompt.stored(),
            staff_user_id: draft.staff_user_id,
        },
        &[],
    )
    .await?;
    sqlx::query!(
        "INSERT INTO instagram_draft (ai_task_id, bake_day_id, hint, facts, no_hashtags)
        VALUES ($1, $2, $3, $4, $5)",
        id.get(),
        draft.day.get(),
        draft.hint,
        draft.facts,
        draft.no_hashtags,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// The drafts for a drop, newest first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn for_day(conn: &mut PgConnection, day: BakeDayId) -> Result<Vec<Draft>, Error> {
    let rows = sqlx::query!(
        "SELECT ai_task_id, hint, facts, no_hashtags FROM instagram_draft
        WHERE bake_day_id = $1 ORDER BY ai_task_id DESC",
        day.get(),
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut drafts = Vec::with_capacity(rows.len());
    for row in rows {
        drafts.push(Draft {
            task: tasks::get(conn, AiTaskId::new(row.ai_task_id)).await?,
            hint: row.hint,
            facts: row.facts,
            no_hashtags: row.no_hashtags,
        });
    }
    Ok(drafts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_read_in_the_ways_people_write_them() {
        let set = |times: &[&str]| -> BTreeSet<String> {
            times.iter().map(|time| (*time).to_owned()).collect()
        };
        assert_eq!(
            times("Tussen 11:00 en 12.30 uur, of om 9 uur. Niet 6.50 of 1,5 kg; 09:05."),
            set(&["11:00", "12:30", "9:00", "9:05"])
        );
        assert_eq!(
            times("Ophalen tussen 10.00 en 12.30, of 13.00-14.30 uur, om 11u of 15u45."),
            set(&["10:00", "12:30", "13:00", "14:30", "11:00", "15:45"])
        );
        assert_eq!(times("tot\u{a0}17\u{a0}uur"), set(&["17:00"]));
        assert_eq!(
            times("Ophalen 10.00 – 12.30 uur of van 11-13 uur."),
            set(&["10:00", "12:30", "13:00"])
        );
        for none in [
            "700g, 2026, 20% volkoren, € 6,50, 12:75",
            "Het deeg heeft 18 uur gerezen, na 2 uur rusten, daarna 24 uur in de koelkast.",
            "Voor 6.50 per brood.",
        ] {
            assert!(times(none).is_empty(), "{none}: {:?}", times(none));
        }
    }

    #[test]
    fn days_are_read_from_compound_words_and_dates() {
        let found = days("Donderdagavond 3 december; zaterdags in Mei. 2026 december");
        let expected: BTreeSet<String> = ["donderdag", "3 december", "december", "zaterdag", "mei"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn web_addresses_are_found_but_handles_and_sentences_are_not() {
        for with in [
            "Bestel op https://voorbeeld.example/x",
            "zie www.voorbeeld.example",
            "Bestellen via broodvoorweldadigheid.nl.",
            "(voorbeeld.org/doel)",
            "kort.ly/brood",
        ] {
            assert!(has_url(with), "{with}");
        }
        for without in [
            "Ophalen bij De Proef. Tot zaterdag!",
            "Vers brood.De volgende keer weer.",
            "Met dank aan @een.bakker",
            "Een brood van 1.5 kg voor € 6,50.",
            "link in bio",
        ] {
            assert!(!has_url(without), "{without}");
        }
    }
}
