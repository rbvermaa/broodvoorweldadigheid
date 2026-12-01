//! F20 (ADR 0061): answers pasted from the Claude or Gemini chat app.
#![forbid(unsafe_code)]

use ai::recipe::{
    MAX_PASTE_BYTES, PasteError, PastedSource, RECIPE_PROMPT, chat_prompt, parse_pasted,
};

const GOOD: &str = r#"{"name": "Desembrood", "kind": "brood", "dough_weight_g": null,
  "lines": [{"text": "500 g tarwebloem {fijn}", "name": "tarwebloem", "amount": "500",
             "unit": "g", "role_hint": "flour", "section": "Deeg"}],
  "steps": ["Meng \"alles\"."], "notes": null}"#;

#[test]
fn the_chat_prompt_has_the_rules_the_schema_and_the_answer_format() {
    let prompt = chat_prompt();
    assert!(prompt.starts_with(RECIPE_PROMPT));
    assert!(prompt.contains("Never calculate"));
    assert!(prompt.contains("\"dough_weight_g\""));
    assert!(prompt.contains("\"additionalProperties\": false"));
    assert!(prompt.ends_with("Answer with only one JSON object in a ```json code block."));
}

#[test]
fn prose_around_a_fenced_answer_is_ignored() {
    let text = format!(
        "Sure! Here is the recipe {{as asked}}:\n\n```json\n{GOOD}\n```\n\nLet me know if you need more."
    );
    let pasted = parse_pasted(&text).unwrap();
    assert_eq!(pasted.value.name, "Desembrood");
    assert_eq!(pasted.value.lines[0].text, "500 g tarwebloem {fijn}");
    assert_eq!(pasted.value.steps, ["Meng \"alles\"."]);
    assert!(!pasted.more_than_one);
}

#[test]
fn a_bare_object_is_read() {
    let pasted = parse_pasted(GOOD).unwrap();
    assert_eq!(pasted.value.lines.len(), 1);
    assert!(!pasted.more_than_one);

    let with_braces = format!("The recipe {{as asked}}: {GOOD} {{done}}");
    let pasted = parse_pasted(&with_braces).unwrap();
    assert_eq!(pasted.value.name, "Desembrood");
    assert!(!pasted.more_than_one);

    let not_json_first = format!("Shape {{\"name\": text}}, then:\n{GOOD}");
    assert_eq!(
        parse_pasted(&not_json_first).unwrap().value.name,
        "Desembrood"
    );
}

#[test]
fn any_code_fence_is_read() {
    for fence in ["```JSON\n", "```\n", "``` json\n", "```"] {
        let text = format!("Here:\n{fence}{GOOD}\n```\nDone.");
        let pasted = parse_pasted(&text).unwrap_or_else(|e| panic!("{fence:?}: {e}"));
        assert_eq!(pasted.value.name, "Desembrood", "{fence:?}");
    }
}

#[test]
fn of_two_objects_the_first_is_taken_with_a_warning() {
    let second = GOOD.replace("Desembrood", "Tweede");
    let pasted = parse_pasted(&format!("{GOOD}\n\nOr this one:\n{second}")).unwrap();
    assert_eq!(pasted.value.name, "Desembrood");
    assert!(pasted.more_than_one);

    let fenced = format!("```json\n{GOOD}\n```\nAlso:\n```json\n{second}\n```");
    let pasted = parse_pasted(&fenced).unwrap();
    assert_eq!(pasted.value.name, "Desembrood");
    assert!(pasted.more_than_one);

    let bare_then_fenced = format!("{second}\nCleaned up:\n```json\n{GOOD}\n```");
    let pasted = parse_pasted(&bare_then_fenced).unwrap();
    assert_eq!(pasted.value.name, "Desembrood", "the fenced one wins");
    assert!(pasted.more_than_one, "the bare one before it counts too");

    let not_json = format!("{GOOD}\nThat is {{all}}.");
    assert!(!parse_pasted(&not_json).unwrap().more_than_one);
}

#[test]
fn broken_json_says_why_and_how_to_fix_it() {
    let error = parse_pasted("```json\n{\"name\": \"Desem\", }\n```").unwrap_err();
    assert!(matches!(error, PasteError::BadJson(_)), "{error:?}");
    assert!(error.fix().contains("valid JSON object"));

    let unclosed = parse_pasted("Here: {\"name\": \"Desem").unwrap_err();
    assert_eq!(
        unclosed,
        PasteError::BadJson("the JSON object is not closed".to_owned())
    );

    let none = parse_pasted("I can't read these photos.").unwrap_err();
    assert_eq!(none, PasteError::NoJson);
    assert!(none.fix().contains("```json"));
}

#[test]
fn a_schema_violation_is_rejected_like_a_model_answer() {
    let computed = GOOD.replace(r#""amount": "500""#, r#""amount": "1.000,5""#);
    let error = parse_pasted(&computed).unwrap_err();
    let PasteError::Invalid(reason) = &error else {
        panic!("expected invalid, got {error:?}");
    };
    assert!(reason.contains("not a decimal"), "{reason}");
    assert!(error.fix().contains(reason.as_str()));

    let unknown_unit = GOOD.replace(r#""unit": "g""#, r#""unit": "cups""#);
    assert!(matches!(
        parse_pasted(&unknown_unit),
        Err(PasteError::Invalid(_))
    ));
}

#[test]
fn a_very_large_paste_is_refused_before_reading() {
    let huge = format!("{GOOD}{}", " ".repeat(MAX_PASTE_BYTES));
    let error = parse_pasted(&huge).unwrap_err();
    assert_eq!(error, PasteError::TooLarge);
    assert!(error.fix().contains("too long"));
    assert!(
        parse_pasted(&format!(
            "{GOOD}{}",
            " ".repeat(MAX_PASTE_BYTES - GOOD.len())
        ))
        .is_ok()
    );
}

#[test]
fn pasted_answers_name_their_source() {
    assert_eq!(PastedSource::ClaudeApp.model(), "claude-app (pasted)");
    assert_eq!(PastedSource::GeminiApp.model(), "gemini-app (pasted)");
    assert_eq!(PastedSource::Other.model(), "other (pasted)");
}
