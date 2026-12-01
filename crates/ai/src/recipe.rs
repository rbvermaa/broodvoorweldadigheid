//! F20: read a recipe from photos or screenshots into a [`RecipeExtract`]. This is the
//! wire format the model returns; `recipes::import` turns it into a draft.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{Failure, Image, Output, Reply, schema_in_prompt};
use crate::provider::Provider;

pub const RECIPE_PROMPT: &str = "\
You read bread and pastry recipes from photos and screenshots. The recipe is usually in \
Dutch. Return the recipe as JSON that follows the schema. Several images show one recipe.

Rules:
- Copy every number exactly as it is written. Never calculate, convert, round, scale or \
add up anything. Leave a value null when it is not written.
- Write amounts with a point as decimal separator and without thousands separators: \
\"1,5\" becomes \"1.5\" and \"1.000 g\" becomes \"1000\". When an amount is not a plain \
number, such as a range, a fraction or \"a pinch\", set amount to null and unit to \"other\".
- yield_text is the yield as written, such as \"makes eight 121-gram buns\" or \"2 broden\", \
or null.
- sections lists every heading of the recipe in order: title as written, and kind_hint: \
starter for a starter, levain, desem, poolish, biga or other preferment; dough for a dough; \
filling for a filling, schmear, cream or spread; topping for a topping, crumble or glaze; \
note for a heading with only text and no ingredients of the recipe, such as timing, \
equipment, or an ingredient used outside the recipe such as butter for the tin; other \
otherwise. text is the text under a note heading as written, otherwise null. A recipe \
without headings has no sections.
- One entry in lines per ingredient line. text is the whole line as written. name is the \
ingredient name as written, without the amount or unit.
- unit is the unit as written: g, kg, ml, l, % (baker's percentage), pcs (pieces), el \
(eetlepel), tl (theelepel), or other.
- pct is the baker's percentage printed next to the line's amount, such as \"6.5\" for \
\"6.5%\", or null.
- role_hint is flour for any flour or meal, water for water, starter for a sourdough \
starter, levain, desem or zuurdesem, and other for everything else.
- section is the title of the heading the line is under, exactly as in sections, or null.
- refers_to is the title of another section, exactly as in sections, when the line uses \
that section, such as \"Freshly fed starter (above)\", \"levain (hierboven)\" or a line \
named after a section; otherwise null.
- steps are the method steps in order, each as written. notes is any other text, or null.
- Keep the language of the recipe. Do not translate.";

pub const RECIPE_USER_TEXT: &str = "Read the recipe in these images.";

/// The model's reading of a recipe. Numbers are decimal strings as written, such as
/// `"500"` or `"1.5"`; nothing in here is computed. Answers from before sections existed
/// have no `yield_text`, `sections`, `pct` or `refers_to` and still read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeExtract {
    pub name: String,
    pub kind: Option<String>,
    /// Such as "makes eight 121-gram buns".
    #[serde(default)]
    pub yield_text: Option<String>,
    pub dough_weight_g: Option<String>,
    /// Empty: one recipe without headings.
    #[serde(default)]
    pub sections: Vec<Section>,
    pub lines: Vec<ExtractLine>,
    pub steps: Vec<String>,
    pub notes: Option<String>,
}

/// A heading of the recipe: a part with its own ingredients, or a note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub kind_hint: SectionHint,
    /// The text under a note heading.
    pub text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionHint {
    Starter,
    Dough,
    Filling,
    Topping,
    Other,
    Note,
}

impl SectionHint {
    const ALL: [&'static str; 6] = ["starter", "dough", "filling", "topping", "other", "note"];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractLine {
    /// The whole line as written.
    pub text: String,
    pub name: String,
    pub amount: Option<String>,
    pub unit: Unit,
    /// The baker's percentage printed next to the amount.
    #[serde(default)]
    pub pct: Option<String>,
    pub role_hint: RoleHint,
    /// The title of the section the line is under.
    pub section: Option<String>,
    /// The title of another section this line uses, such as "starter (above)".
    #[serde(default)]
    pub refers_to: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unit {
    #[serde(rename = "g")]
    Gram,
    #[serde(rename = "kg")]
    Kilogram,
    #[serde(rename = "ml")]
    Millilitre,
    #[serde(rename = "l")]
    Litre,
    /// Baker's percentage.
    #[serde(rename = "%")]
    Percent,
    #[serde(rename = "pcs")]
    Pieces,
    /// Eetlepel.
    #[serde(rename = "el")]
    Tablespoon,
    /// Theelepel.
    #[serde(rename = "tl")]
    Teaspoon,
    #[serde(rename = "other")]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleHint {
    Flour,
    Water,
    Starter,
    Other,
}

/// Digits with at most one decimal point.
fn is_decimal(text: &str) -> bool {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    !whole.is_empty()
        && !fraction.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.bytes().all(|b| b.is_ascii_digit())
}

const DECIMAL_PATTERN: &str = r"^[0-9]+(\.[0-9]+)?$";

impl Output for RecipeExtract {
    const SCHEMA_NAME: &'static str = "recipe_extract";

    fn schema() -> Value {
        let text = json!({ "type": "string" });
        let optional_text = json!({ "type": ["string", "null"] });
        let decimal = json!({ "type": ["string", "null"], "pattern": DECIMAL_PATTERN });
        let line = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["text", "name", "amount", "unit", "pct", "role_hint", "section", "refers_to"],
            "properties": {
                "text": text,
                "name": text,
                "amount": decimal,
                "unit": { "type": "string", "enum": ["g", "kg", "ml", "l", "%", "pcs", "el", "tl", "other"] },
                "pct": decimal,
                "role_hint": { "type": "string", "enum": ["flour", "water", "starter", "other"] },
                "section": optional_text,
                "refers_to": optional_text,
            },
        });
        let section = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["title", "kind_hint", "text"],
            "properties": {
                "title": text,
                "kind_hint": { "type": "string", "enum": SectionHint::ALL },
                "text": optional_text,
            },
        });
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["name", "kind", "yield_text", "dough_weight_g", "sections", "lines", "steps", "notes"],
            "properties": {
                "name": text,
                "kind": optional_text,
                "yield_text": optional_text,
                "dough_weight_g": decimal,
                "sections": { "type": "array", "items": section },
                "lines": { "type": "array", "items": line },
                "steps": { "type": "array", "items": text },
                "notes": optional_text,
            },
        })
    }

    fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("the recipe has no name".to_owned());
        }
        if let Some(weight) = self.dough_weight_g.as_deref().filter(|w| !is_decimal(w)) {
            return Err(format!("dough_weight_g {weight:?} is not a decimal"));
        }
        let mut titles: Vec<String> = Vec::with_capacity(self.sections.len());
        for (index, section) in self.sections.iter().enumerate() {
            let title = title_key(&section.title);
            if title.is_empty() {
                return Err(format!("section {index} has no title"));
            }
            if titles.contains(&title) {
                return Err(format!(
                    "two sections are titled {:?}; give each its own title",
                    section.title.trim()
                ));
            }
            titles.push(title);
        }
        for (index, line) in self.lines.iter().enumerate() {
            if line.name.trim().is_empty() {
                return Err(format!("line {index} has no name"));
            }
            if let Some(amount) = line.amount.as_deref().filter(|a| !is_decimal(a)) {
                return Err(format!("line {index} amount {amount:?} is not a decimal"));
            }
            if let Some(pct) = line.pct.as_deref().filter(|p| !is_decimal(p)) {
                return Err(format!("line {index} pct {pct:?} is not a decimal"));
            }
            if let Some(section) = line.section.as_deref().filter(|_| !titles.is_empty())
                && !titles.contains(&title_key(section))
            {
                return Err(format!(
                    "line {index} section {section:?} is not the title of one of the sections"
                ));
            }
            if line
                .refers_to
                .as_deref()
                .is_some_and(|to| title_key(to).is_empty())
            {
                return Err(format!("line {index} refers_to is empty; use null"));
            }
        }
        Ok(())
    }
}

/// A section title as it is compared: trimmed and lowercase.
fn title_key(title: &str) -> String {
    title.trim().to_lowercase()
}

/// Reads one recipe from `images`, in the order given.
///
/// # Errors
/// See [`Provider::complete`].
pub async fn extract(
    provider: &Provider,
    images: &[Image<'_>],
) -> Result<Reply<RecipeExtract>, Failure> {
    provider
        .complete::<RecipeExtract>(RECIPE_PROMPT, RECIPE_USER_TEXT, images)
        .await
}

/// The text the owner pastes into the Claude or Gemini chat app, with the photos attached
/// there: the same rules as [`RECIPE_PROMPT`], and the schema written out.
#[must_use]
pub fn chat_prompt() -> String {
    format!(
        "{RECIPE_PROMPT}\n\nRead the recipe in the attached photos.\n\n{}\n\n\
         Answer with only one JSON object in a ```json code block.",
        schema_in_prompt(&RecipeExtract::schema())
    )
}

/// The largest answer [`parse_pasted`] reads, in bytes.
pub const MAX_PASTE_BYTES: usize = 200 * 1024;

/// Where a pasted answer came from; `ai_task.model` keeps [`PastedSource::model`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PastedSource {
    ClaudeApp,
    GeminiApp,
    Other,
}

impl PastedSource {
    #[must_use]
    pub const fn model(self) -> &'static str {
        match self {
            Self::ClaudeApp => "claude-app (pasted)",
            Self::GeminiApp => "gemini-app (pasted)",
            Self::Other => "other (pasted)",
        }
    }
}

/// A pasted answer that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pasted {
    pub value: RecipeExtract,
    /// The answer held more than one JSON object; the first was taken.
    pub more_than_one: bool,
}

/// Why a pasted answer was not accepted. [`PasteError::fix`] is a message for the owner to
/// paste back into the chat.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PasteError {
    #[error("the answer is longer than {MAX_PASTE_BYTES} bytes")]
    TooLarge,
    #[error("the answer has no JSON object")]
    NoJson,
    #[error("the JSON cannot be read: {0}")]
    BadJson(String),
    #[error("the JSON does not follow the schema: {0}")]
    Invalid(String),
}

impl PasteError {
    #[must_use]
    pub fn fix(&self) -> String {
        match self {
            Self::TooLarge => "Your answer is too long. Answer again with only the JSON object \
                 in a ```json code block, without any other text."
                .to_owned(),
            Self::NoJson => "I could not find a JSON object in your answer. Answer with only \
                 one JSON object in a ```json code block that follows the schema."
                .to_owned(),
            Self::BadJson(detail) => format!(
                "Your JSON could not be read ({detail}). Answer again with only one complete, \
                 valid JSON object in a ```json code block."
            ),
            Self::Invalid(reason) => format!(
                "Your answer was rejected: {reason}. Answer again with only one JSON object in \
                 a ```json code block that follows the schema."
            ),
        }
    }
}

/// Reads a recipe from an answer pasted from a chat app: the first JSON object in it,
/// inside the first ``` block when there is one, with prose around it allowed. It gets the
/// same [`Output::check`] as a model's answer.
///
/// # Errors
/// A [`PasteError`] saying why it was not accepted.
pub fn parse_pasted(text: &str) -> Result<Pasted, PasteError> {
    if text.len() > MAX_PASTE_BYTES {
        return Err(PasteError::TooLarge);
    }
    let found = match fenced(text).and_then(valid_object) {
        Some(Ok(found)) => Ok(found),
        _ => valid_object(text).ok_or(PasteError::NoJson)?,
    };
    let (object, rest) = found.map_err(PasteError::BadJson)?;
    let value: RecipeExtract =
        serde_json::from_str(object).map_err(|error| PasteError::Invalid(error.to_string()))?;
    value.check().map_err(PasteError::Invalid)?;
    let before = &text[..offset_in(text, object)];
    let after = &text[offset_in(text, rest)..];
    Ok(Pasted {
        value,
        more_than_one: [before, after]
            .into_iter()
            .any(|part| matches!(valid_object(part), Some(Ok(_)))),
    })
}

/// The byte offset of `part`, a slice of `whole`.
fn offset_in(whole: &str, part: &str) -> usize {
    (part.as_ptr() as usize).saturating_sub(whole.as_ptr() as usize)
}

/// The inside of the first ``` block, without its language tag (`json`, `JSON` or none).
fn fenced(text: &str) -> Option<&str> {
    let start = text.find("```")? + "```".len();
    let inside = &text[start..];
    let inside = match inside.split_once('\n') {
        Some((tag, body)) if !tag.contains('{') => body,
        _ => inside,
    };
    Some(inside.find("```").map_or(inside, |end| &inside[..end]))
}

/// The first `{` that opens a JSON object: one followed by a key or `}`. Braces in prose,
/// such as "{as asked}", do not count.
fn object_start(text: &str) -> Option<usize> {
    text.match_indices('{')
        .map(|(at, _)| at)
        .find(|&at| matches!(text[at + 1..].trim_start().chars().next(), Some('"' | '}')))
}

/// The first JSON-looking `{…}` in `text` with its braces balanced, and the text after it.
/// `Err` when the object is not closed or is not valid JSON.
fn first_object(text: &str) -> Option<(Result<&str, String>, &str)> {
    let start = object_start(text)?;
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    for (at, c) in text[start..].char_indices() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let end = start + at + 1;
                    let object = &text[start..end];
                    let parsed = serde_json::from_str::<Value>(object)
                        .map(|_| object)
                        .map_err(|error| error.to_string());
                    return Some((parsed, &text[end..]));
                }
            }
            _ => {}
        }
    }
    Some((
        Err("the JSON object is not closed".to_owned()),
        &text[text.len()..],
    ))
}

/// The first valid JSON object in `text` and the text after it, skipping invalid ones;
/// `Err` with the first one's error when none is valid.
fn valid_object(mut text: &str) -> Option<Result<(&str, &str), String>> {
    let mut first_error = None;
    while let Some((object, rest)) = first_object(text) {
        match object {
            Ok(object) => return Some(Ok((object, rest))),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
        if rest.is_empty() {
            break;
        }
        text = rest;
    }
    first_error.map(Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_are_digits_with_one_optional_point() {
        for good in ["0", "500", "1.5", "0.25", "1000"] {
            assert!(is_decimal(good), "{good}");
        }
        for bad in ["", "1,5", "1.", ".5", "1.2.3", "-1", "½", "1 000", "abc"] {
            assert!(!is_decimal(bad), "{bad}");
        }
    }

    fn extract_with(edit: impl FnOnce(&mut RecipeExtract)) -> Result<(), String> {
        let mut value = RecipeExtract {
            name: "Desembrood".to_owned(),
            kind: None,
            yield_text: None,
            dough_weight_g: Some("900".to_owned()),
            sections: vec![],
            lines: vec![ExtractLine {
                text: "500 g tarwebloem".to_owned(),
                name: "tarwebloem".to_owned(),
                amount: Some("500".to_owned()),
                unit: Unit::Gram,
                pct: None,
                role_hint: RoleHint::Flour,
                section: None,
                refers_to: None,
            }],
            steps: vec![],
            notes: None,
        };
        edit(&mut value);
        value.check()
    }

    fn section(title: &str, kind_hint: SectionHint) -> Section {
        Section {
            title: title.to_owned(),
            kind_hint,
            text: None,
        }
    }

    #[test]
    fn check_accepts_a_plain_reading() {
        assert_eq!(extract_with(|_| {}), Ok(()));
        assert_eq!(extract_with(|v| v.lines[0].amount = None), Ok(()));
    }

    #[test]
    fn check_refuses_what_the_schema_cannot_stop() {
        assert!(extract_with(|v| v.name = " ".to_owned()).is_err());
        assert!(extract_with(|v| v.dough_weight_g = Some("ca. 900".to_owned())).is_err());
        assert!(extract_with(|v| v.lines[0].name = String::new()).is_err());
        assert!(extract_with(|v| v.lines[0].amount = Some("1,5".to_owned())).is_err());
        assert!(extract_with(|v| v.lines[0].pct = Some("6,5".to_owned())).is_err());
    }

    #[test]
    fn check_accepts_sections_and_references() {
        let sections = |v: &mut RecipeExtract| {
            v.sections = vec![
                section("STARTER", SectionHint::Starter),
                section("Dough", SectionHint::Dough),
                section("Timing", SectionHint::Note),
            ];
            v.lines[0].section = Some("dough ".to_owned());
            v.lines[0].pct = Some("6.5".to_owned());
            v.lines[0].refers_to = Some("Starter".to_owned());
        };
        assert_eq!(extract_with(sections), Ok(()));
        assert_eq!(
            extract_with(|v| v.lines[0].section = Some("Deeg".to_owned())),
            Ok(()),
            "without sections a line's heading is free text"
        );
    }

    #[test]
    fn check_refuses_sections_that_do_not_fit_together() {
        let with = |edit: fn(&mut RecipeExtract)| {
            extract_with(|v| {
                v.sections = vec![
                    section("Starter", SectionHint::Starter),
                    section("Dough", SectionHint::Dough),
                ];
                edit(v);
            })
        };
        assert!(with(|v| v.sections[1].title = " ".to_owned()).is_err());
        assert!(with(|v| v.sections[1].title = "starter".to_owned()).is_err());
        assert!(with(|v| v.lines[0].section = Some("Filling".to_owned())).is_err());
        assert!(with(|v| v.lines[0].refers_to = Some(String::new())).is_err());
        assert_eq!(
            with(|v| v.lines[0].refers_to = Some("Filling".to_owned())),
            Ok(()),
            "recipes::import warns about a reference it cannot place"
        );
    }

    #[test]
    fn an_answer_from_before_sections_still_reads() {
        let old: RecipeExtract = serde_json::from_str(
            r#"{"name": "Desembrood", "kind": null, "dough_weight_g": null,
              "lines": [{"text": "500 g tarwebloem", "name": "tarwebloem", "amount": "500",
                         "unit": "g", "role_hint": "flour", "section": "Deeg"}],
              "steps": [], "notes": null}"#,
        )
        .unwrap();
        assert!(old.sections.is_empty());
        assert_eq!(old.yield_text, None);
        assert_eq!(old.lines[0].pct, None);
        assert_eq!(old.lines[0].refers_to, None);
        assert_eq!(old.check(), Ok(()));
    }

    #[test]
    fn units_use_the_short_names_on_the_wire() {
        let units: Vec<Unit> =
            serde_json::from_str(r#"["g","kg","ml","l","%","pcs","el","tl","other"]"#).unwrap();
        assert_eq!(units.len(), 9);
        assert_eq!(serde_json::to_string(&Unit::Percent).unwrap(), r#""%""#);
        assert_eq!(
            serde_json::to_string(&RoleHint::Starter).unwrap(),
            r#""starter""#
        );
        let hints: Vec<SectionHint> = serde_json::from_value(json!(SectionHint::ALL)).unwrap();
        assert_eq!(hints.len(), 6);
    }

    #[test]
    fn the_schema_requires_every_field_and_lists_every_unit() {
        let schema = RecipeExtract::schema();
        assert_eq!(schema["required"].as_array().unwrap().len(), 8);
        let line = &schema["properties"]["lines"]["items"];
        assert_eq!(
            line["properties"]["unit"]["enum"].as_array().unwrap().len(),
            9
        );
        assert_eq!(line["required"].as_array().unwrap().len(), 8);
        for field in ["pct", "refers_to"] {
            assert!(line["required"].as_array().unwrap().contains(&json!(field)));
        }
        let section = &schema["properties"]["sections"]["items"];
        assert_eq!(section["required"], json!(["title", "kind_hint", "text"]));
        assert_eq!(section["additionalProperties"], json!(false));
        assert_eq!(
            section["properties"]["kind_hint"]["enum"],
            json!(["starter", "dough", "filling", "topping", "other", "note"])
        );
    }
}
