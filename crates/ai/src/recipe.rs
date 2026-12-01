//! F20: read a recipe from photos or screenshots into a [`RecipeExtract`]. This is the
//! wire format the model returns; `recipes::import` turns it into a draft.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{Client, Failure, Image, Output, Reply};

pub const RECIPE_PROMPT: &str = "\
You read bread and pastry recipes from photos and screenshots. The recipe is usually in \
Dutch. Return the recipe as JSON that follows the schema.

Rules:
- Copy every number exactly as it is written. Never calculate, convert, round, scale or \
add up anything. Leave a value null when it is not written.
- Write amounts with a point as decimal separator and without thousands separators: \
\"1,5\" becomes \"1.5\" and \"1.000 g\" becomes \"1000\". When an amount is not a plain \
number, such as a range, a fraction or \"a pinch\", set amount to null and unit to \"other\".
- One entry in lines per ingredient line. text is the whole line as written. name is the \
ingredient name as written, without the amount or unit.
- unit is the unit as written: g, kg, ml, l, % (baker's percentage), pcs (pieces), el \
(eetlepel), tl (theelepel), or other.
- role_hint is flour for any flour or meal, water for water, starter for a sourdough \
starter, levain, desem or zuurdesem, and other for everything else.
- section is the heading the line is under, such as \"Levain\" or \"Deeg\", or null.
- steps are the method steps in order, each as written. notes is any other text, or null.
- Keep the language of the recipe. Do not translate.";

pub const RECIPE_USER_TEXT: &str = "Read the recipe in these images.";

/// The model's reading of a recipe. Numbers are decimal strings as written, such as
/// `"500"` or `"1.5"`; nothing in here is computed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeExtract {
    pub name: String,
    pub kind: Option<String>,
    pub dough_weight_g: Option<String>,
    pub lines: Vec<ExtractLine>,
    pub steps: Vec<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractLine {
    /// The whole line as written.
    pub text: String,
    pub name: String,
    pub amount: Option<String>,
    pub unit: Unit,
    pub role_hint: RoleHint,
    /// The heading the line is under, such as a levain.
    pub section: Option<String>,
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
            "required": ["text", "name", "amount", "unit", "role_hint", "section"],
            "properties": {
                "text": text,
                "name": text,
                "amount": decimal,
                "unit": { "type": "string", "enum": ["g", "kg", "ml", "l", "%", "pcs", "el", "tl", "other"] },
                "role_hint": { "type": "string", "enum": ["flour", "water", "starter", "other"] },
                "section": optional_text,
            },
        });
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["name", "kind", "dough_weight_g", "lines", "steps", "notes"],
            "properties": {
                "name": text,
                "kind": optional_text,
                "dough_weight_g": decimal,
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
        for (index, line) in self.lines.iter().enumerate() {
            if line.name.trim().is_empty() {
                return Err(format!("line {index} has no name"));
            }
            if let Some(amount) = line.amount.as_deref().filter(|a| !is_decimal(a)) {
                return Err(format!("line {index} amount {amount:?} is not a decimal"));
            }
        }
        Ok(())
    }
}

/// Reads one recipe from `images`, in the order given.
///
/// # Errors
/// See [`Client::complete`].
pub async fn extract(
    client: &Client,
    images: &[Image<'_>],
) -> Result<Reply<RecipeExtract>, Failure> {
    client
        .complete::<RecipeExtract>(RECIPE_PROMPT, RECIPE_USER_TEXT, images)
        .await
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
            dough_weight_g: Some("900".to_owned()),
            lines: vec![ExtractLine {
                text: "500 g tarwebloem".to_owned(),
                name: "tarwebloem".to_owned(),
                amount: Some("500".to_owned()),
                unit: Unit::Gram,
                role_hint: RoleHint::Flour,
                section: None,
            }],
            steps: vec![],
            notes: None,
        };
        edit(&mut value);
        value.check()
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
    }

    #[test]
    fn the_schema_requires_every_field_and_lists_every_unit() {
        let schema = RecipeExtract::schema();
        assert_eq!(schema["required"].as_array().unwrap().len(), 6);
        assert_eq!(
            schema["properties"]["lines"]["items"]["properties"]["unit"]["enum"]
                .as_array()
                .unwrap()
                .len(),
            9
        );
    }
}
