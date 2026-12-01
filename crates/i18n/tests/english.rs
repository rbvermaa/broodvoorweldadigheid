#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use i18n::{Locale, Translator};
use jiff::civil::date;

fn en() -> Translator {
    Translator::english().expect("English bundle loads")
}

fn nl() -> Translator {
    Translator::dutch().expect("Dutch bundle loads")
}

#[test]
fn each_translator_knows_its_locale() {
    assert_eq!(en().locale(), Locale::English);
    assert_eq!(nl().locale(), Locale::Dutch);
    assert_eq!(Locale::English.lang(), "en");
    assert_eq!(Locale::Dutch.lang(), "nl");
    assert_eq!(Locale::English.html_lang(), "en-GB");
}

#[test]
fn english_numbers_use_a_decimal_point_and_thousands_commas() {
    let t = en();
    assert_eq!(t.decimal(123_456, 2), "1,234.56");
    assert_eq!(t.decimal(5, 3), "0.005");
    assert_eq!(t.decimal(-1_234_567, 3), "-1,234.567");
    assert_eq!(t.decimal(999, 0), "999");
    assert_eq!(nl().decimal(123_456, 2), "1.234,56");
}

#[test]
fn english_money_has_no_space_and_the_sign_first() {
    let t = en();
    assert_eq!(t.money(450), "€4.50");
    assert_eq!(t.money(0), "€0.00");
    assert_eq!(t.money(123_456_789), "€1,234,567.89");
    assert_eq!(t.money(-450), "-€4.50");
    assert_eq!(t.money(i64::MIN), "-€92,233,720,368,547,758.08");
    assert_eq!(nl().money(-450), "€\u{a0}-4,50");
}

#[test]
fn english_dates_use_english_names() {
    let t = en();
    assert_eq!(t.long_date(date(2026, 11, 30)), "Monday 30 November 2026");
    assert_eq!(t.short_date(date(2026, 11, 30)), "Mon 30 Nov");
    assert_eq!(t.short_date_with_year(date(2027, 1, 9)), "Sat 9 Jan 2027");
    assert_eq!(t.compact_date(date(2026, 12, 5)), "5 Dec 2026");
    assert_eq!(nl().compact_date(date(2026, 12, 5)), "05-12-2026");
}

#[test]
fn every_english_ftl_file_is_compiled_in_and_has_a_dutch_twin() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../locales/en");
    let on_disk: BTreeSet<String> = std::fs::read_dir(&dir)
        .expect("locales/en exists")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "ftl"))
        .collect();
    let compiled: BTreeSet<String> = i18n::resource_files(Locale::English)
        .map(str::to_owned)
        .collect();
    assert_eq!(on_disk, compiled);
    let dutch: BTreeSet<&str> = i18n::resource_files(Locale::Dutch).collect();
    for file in &compiled {
        assert!(
            dutch.contains(file.as_str()),
            "{file} has no locales/nl twin"
        );
    }
}

/// Message id to the `$variables` and message references its value and variants use.
fn placeables(dir: &str) -> BTreeMap<(String, String), BTreeSet<String>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../locales")
        .join(dir);
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "ftl") {
            continue;
        }
        let file = path.file_name().unwrap().to_str().unwrap().to_owned();
        let source = std::fs::read_to_string(&path).unwrap();
        let mut id = String::new();
        for line in source.lines() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            let value = if line.starts_with(|c: char| c.is_ascii_alphabetic()) {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                key.trim().clone_into(&mut id);
                value
            } else {
                line
            };
            let names: &mut BTreeSet<String> = out.entry((file.clone(), id.clone())).or_default();
            names.extend(references(value));
        }
    }
    out
}

fn references(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        let inner = rest.split('}').next().unwrap_or("").trim();
        let name = inner.split_whitespace().next().unwrap_or("");
        if name.starts_with('$') || name.starts_with(|c: char| c.is_ascii_alphabetic()) {
            out.push(name.to_owned());
        }
    }
    out
}

#[test]
fn every_english_message_has_a_dutch_one_with_the_same_placeables() {
    let dutch = placeables("nl");
    let english = placeables("en");
    assert!(english.len() > 500, "found only {} messages", english.len());
    for (key, names) in &english {
        let Some(nl_names) = dutch.get(key) else {
            panic!("{} {} is not in locales/nl/{0}", key.0, key.1);
        };
        assert_eq!(names, nl_names, "{} {}: placeables differ", key.0, key.1);
    }
}

#[test]
fn reference_scanner_reads_variables_selects_and_messages() {
    assert_eq!(references("Hoi { $name }!"), ["$name"]);
    assert_eq!(references("{ $n ->"), ["$n"]);
    assert_eq!(references("Logo van { app-name }"), ["app-name"]);
    assert!(references("Gewoon tekst").is_empty());
}
