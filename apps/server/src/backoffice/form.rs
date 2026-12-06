//! Reading back-office forms: urlencoded pairs, Dutch amounts, dates and times entered in
//! the bakery's time zone, and the per-field error messages the templates show.

use std::collections::BTreeMap;

use domain::in_bakery_time;
use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time};
use serde::Deserialize;

/// The posted fields in order. Checkboxes that are off are simply absent.
#[derive(Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct Fields(Vec<(String, String)>);

impl Fields {
    #[cfg(test)]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        )
    }

    /// The first value posted under `name`, trimmed; empty when absent.
    pub fn text(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value.trim())
    }

    /// Like [`Self::text`], but keeps the value as typed (multi-line text).
    pub fn raw(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value.as_str())
    }

    /// Every value posted under `name`, such as repeated hidden fields.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.0
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn checked(&self, name: &str) -> bool {
        self.0.iter().any(|(key, _)| key == name)
    }
}

/// Error messages by field name, already translated.
#[derive(Debug, Default)]
pub struct Errors(BTreeMap<String, String>);

impl Errors {
    pub fn add(&mut self, field: &str, message: String) {
        self.0.entry(field.to_owned()).or_insert(message);
    }

    /// The message for `field`, or empty; the field macros show nothing for empty.
    pub fn get(&self, field: &str) -> &str {
        self.0.get(field).map_or("", String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Adds `other`, keeping a message already there for the same field.
    pub fn extend(&mut self, other: Self) {
        for (field, message) in other.0 {
            self.0.entry(field).or_insert(message);
        }
    }
}

/// Cents from an amount such as `6.50`, `1,234.50`, `6,50` or `1.234,50`, with or without
/// `€`. A lone `.` is a decimal point, so `1.234` is refused rather than read as 1234. Refuses
/// negative amounts and more than two decimals.
pub fn parse_money(input: &str) -> Option<i64> {
    let cleaned: String = input
        .trim()
        .trim_start_matches('€')
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let english = matches!((cleaned.rfind(','), cleaned.rfind('.')), (Some(comma), Some(point)) if comma < point);
    let (whole, fraction) = match cleaned.rsplit_once(',') {
        _ if english => {
            let (whole, fraction) = cleaned.rsplit_once('.')?;
            (thousands(whole, ',')?, fraction.to_owned())
        }
        Some((whole, fraction)) => (thousands(whole, '.')?, fraction.to_owned()),
        None => match cleaned.rsplit_once('.') {
            Some((whole, fraction)) if !whole.contains('.') => {
                (whole.to_owned(), fraction.to_owned())
            }
            _ => (thousands(&cleaned, '.')?, String::new()),
        },
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(&whole) || fraction.len() > 2 || !(fraction.is_empty() || digits(&fraction)) {
        return None;
    }
    let euros: i64 = whole.parse().ok()?;
    let cents: i64 = format!("{fraction:0<2}").parse().ok()?;
    euros.checked_mul(100)?.checked_add(cents)
}

/// `1.234.567` or `1,234,567` without its separators; `None` unless every group after a
/// separator has 3 digits.
fn thousands(whole: &str, separator: char) -> Option<String> {
    let mut groups = whole.split(separator);
    let first = groups.next()?;
    let mut out = first.to_owned();
    for group in groups {
        if group.len() != 3 || first.is_empty() {
            return None;
        }
        out.push_str(group);
    }
    Some(out)
}

/// The value a money field shows: `6.50`, `1234.50`; no thousands separator.
pub fn money_value(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let cents = cents.unsigned_abs();
    format!("{sign}{}.{:02}", cents / 100, cents % 100)
}

/// Whole grams such as `25000`, `25,000` or `25.000`; `None` for anything else.
pub fn parse_grams(input: &str) -> Option<u32> {
    let input = input.trim();
    let separator = if input.contains(',') { ',' } else { '.' };
    let digits = thousands(input, separator)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// A whole number of at least zero.
pub fn parse_count(input: &str) -> Option<u32> {
    input.trim().parse().ok()
}

/// A baker's percentage such as `2`, `0.5`, `0,125` or `75%`, in thousandths of a percent.
/// Refuses more than three decimals and anything negative.
pub fn parse_pct(input: &str) -> Option<recipes::Pct> {
    let cleaned = input.trim().trim_end_matches('%').trim_end();
    let (whole, fraction) = cleaned.split_once([',', '.']).unwrap_or((cleaned, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || fraction.len() > 3 || !digits(fraction) {
        return None;
    }
    let whole: u32 = whole.parse().ok()?;
    let fraction: u32 = format!("{fraction:0<3}").parse().ok()?;
    Some(recipes::Pct::from_thousandths(
        whole.checked_mul(1000)?.checked_add(fraction)?,
    ))
}

/// A percentage as typed and shown: `75`, `0.5`, `66.667`.
pub fn pct_value(pct: recipes::Pct) -> String {
    let whole = pct.thousandths() / 1000;
    let fraction = format!("{:03}", pct.thousandths() % 1000);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        whole.to_string()
    } else {
        format!("{whole}.{fraction}")
    }
}

/// A starter's hydration in an input: in steps of 0.1% ([`recipes::flour::step`]), no
/// trailing `.0`: `89.2`, `5`, and `0.1` for 0.04. A value posted back unchanged keeps
/// what is stored ([`kept_or_rounded`]).
pub fn bakers_pct_value(pct: recipes::Pct) -> String {
    pct_text(recipes::flour::step(pct))
        .trim_end_matches('%')
        .to_owned()
}

/// What a baker's percentage input posted: `stored` when the input showed it and was left
/// as it was, so an older value in thousandths is never rounded by a save of another
/// field; otherwise the typed percentage in steps of 0.1% ([`recipes::flour::step`]).
pub fn kept_or_rounded(typed: recipes::Pct, stored: recipes::Pct) -> recipes::Pct {
    if typed == recipes::flour::step(stored) {
        stored
    } else {
        recipes::flour::step(typed)
    }
}

/// A line's percentage in an input, in the step it is stored in
/// ([`recipes::flour::step_for`]): `89.2`, `5`, and for a line that is not flour `0.24`,
/// or `0.01` for 0.004. A value posted back unchanged keeps what is stored
/// ([`line_kept_or_rounded`]).
pub fn line_pct_value(line: recipes::Share) -> String {
    pct_text(recipes::flour::step_for(line))
        .trim_end_matches('%')
        .to_owned()
}

/// [`kept_or_rounded`] for a line's percentage: `stored.pct` when the input showed it and
/// was left as it was, otherwise `typed` in the line's step.
pub fn line_kept_or_rounded(typed: recipes::Pct, stored: recipes::Share) -> recipes::Pct {
    if typed == recipes::flour::step_for(stored) {
        stored.pct
    } else {
        recipes::flour::step_for(recipes::Share {
            pct: typed,
            ..stored
        })
    }
}

/// A percentage as shown on screens and PDFs, rounded half up with no trailing zero: at
/// most one decimal from 1% on, at most two below ([`recipes::Pct::round_small`]):
/// `113.3%`, `2.2%`, `100%`, `0.24%`, `0.2%`.
pub fn pct_text(pct: recipes::Pct) -> String {
    let hundredths = pct.round_small().thousandths() / 10;
    match (hundredths % 100 / 10, hundredths % 10) {
        (0, 0) => format!("{}%", hundredths / 100),
        (tenth, 0) => format!("{}.{tenth}%", hundredths / 100),
        (tenth, hundredth) => format!("{}.{tenth}{hundredth}%", hundredths / 100),
    }
}

/// `HH:MM` from a time input.
pub fn parse_time(input: &str) -> Option<Time> {
    Time::strptime("%H:%M", input.trim()).ok()
}

pub fn time_value(time: Time) -> String {
    i18n::time(time)
}

/// `YYYY-MM-DD` from a date input.
pub fn parse_date(input: &str) -> Option<Date> {
    input.trim().parse().ok()
}

/// A `datetime-local` value (`2026-12-05T04:00`), read as bakery time. A time that the
/// clocks skip moves forward; an ambiguous one takes the earlier instant.
pub fn parse_local(input: &str) -> Option<Timestamp> {
    let local = DateTime::strptime("%Y-%m-%dT%H:%M", input.trim()).ok()?;
    bakedays::schedule::bakery_timestamp(local.date(), local.time()).ok()
}

/// The `datetime-local` value for `at` in bakery time.
pub fn local_value(at: Timestamp) -> String {
    in_bakery_time(at).strftime("%Y-%m-%dT%H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_and_dutch_amounts_become_cents() {
        for (input, cents) in [
            ("6,50", 650),
            ("6,5", 650),
            ("6", 600),
            ("€ 6,50", 650),
            ("1.234,50", 123_450),
            ("6.50", 650),
            ("0,05", 5),
            ("1,234.50", 123_450),
            ("1234.50", 123_450),
        ] {
            assert_eq!(parse_money(input), Some(cents), "{input}");
        }
        for input in [
            "",
            "-1",
            "6,505",
            "zes",
            "6,5x",
            ",50",
            "1,2,3",
            "1.2.3",
            "1.234.5",
            "1.234",
            "0.125",
            "21.375",
            "6.5000",
            "6.5.0",
            "12.34,50",
            ".500",
            "1,23.50",
            "1,234.5.0",
        ] {
            assert_eq!(parse_money(input), None, "{input}");
        }
        assert_eq!(parse_money(&money_value(123_456)), Some(123_456));
    }

    #[test]
    fn bakers_percentages_show_one_decimal_and_keep_an_untouched_value() {
        let pct = recipes::Pct::from_thousandths;
        assert_eq!(bakers_pct_value(pct(89_178)), "89.2");
        assert_eq!(bakers_pct_value(pct(5_000)), "5");
        assert_eq!(bakers_pct_value(pct(5_450)), "5.5");
        assert_eq!(kept_or_rounded(pct(89_200), pct(89_178)), pct(89_178));
        assert_eq!(kept_or_rounded(pct(89_250), pct(89_178)), pct(89_300));
        assert_eq!(kept_or_rounded(pct(2_000), pct(2_000)), pct(2_000));
        assert_eq!(kept_or_rounded(pct(40), pct(2_000)), pct(100));
        assert_eq!(bakers_pct_value(pct(40)), "0.1");
        assert_eq!(kept_or_rounded(pct(100), pct(40)), pct(40));
        assert_eq!(kept_or_rounded(pct(0), pct(40)), pct(0));
    }

    #[test]
    fn a_line_below_one_percent_shows_and_keeps_two_decimals_unless_it_is_flour() {
        let other = |thousandths| recipes::Share {
            pct: recipes::Pct::from_thousandths(thousandths),
            flour: false,
        };
        let flour = |thousandths| recipes::Share {
            flour: true,
            ..other(thousandths)
        };
        let pct = recipes::Pct::from_thousandths;
        for (stored, shown) in [
            (240, "0.24"),
            (200, "0.2"),
            (50, "0.05"),
            (4, "0.01"),
            (5, "0.01"),
            (244, "0.24"),
            (245, "0.25"),
            (994, "0.99"),
            (995, "1"),
            (999, "1"),
            (1_000, "1"),
            (1_040, "1"),
            (1_050, "1.1"),
            (89_178, "89.2"),
        ] {
            assert_eq!(line_pct_value(other(stored)), shown, "{stored}");
        }
        assert_eq!(line_pct_value(flour(240)), "0.2");
        assert_eq!(line_pct_value(flour(40)), "0.1");
        assert_eq!(line_kept_or_rounded(pct(240), other(2_000)), pct(240));
        assert_eq!(line_kept_or_rounded(pct(245), other(2_000)), pct(250));
        assert_eq!(line_kept_or_rounded(pct(1_240), other(240)), pct(1_200));
        assert_eq!(line_kept_or_rounded(pct(240), other(244)), pct(244));
        assert_eq!(line_kept_or_rounded(pct(250), other(244)), pct(250));
        assert_eq!(line_kept_or_rounded(pct(0), other(244)), pct(0));
        assert_eq!(line_kept_or_rounded(pct(240), flour(2_000)), pct(200));
        assert_eq!(
            line_kept_or_rounded(pct(89_200), flour(89_178)),
            pct(89_178)
        );
        assert_eq!(
            line_kept_or_rounded(pct(89_200), other(89_178)),
            pct(89_178)
        );
    }

    #[test]
    fn percentages_read_both_separators_and_round_trip() {
        for (input, thousandths) in [
            ("2", 2000),
            ("0,5", 500),
            ("0.125", 125),
            ("75%", 75_000),
            (" 100 % ", 100_000),
            ("1000", 1_000_000),
        ] {
            assert_eq!(
                parse_pct(input).map(recipes::Pct::thousandths),
                Some(thousandths),
                "{input}"
            );
        }
        for input in ["", "-1", ",5", "0,1234", "twee", "1,2,3", "99999999"] {
            assert_eq!(parse_pct(input), None, "{input}");
        }
        for thousandths in [0, 500, 2000, 66_667, 1_000_000] {
            let pct = recipes::Pct::from_thousandths(thousandths);
            assert_eq!(parse_pct(&pct_value(pct)), Some(pct));
        }
        assert_eq!(pct_value(recipes::Pct::from_thousandths(75_500)), "75.5");
        assert_eq!(pct_value(recipes::Pct::from_thousandths(0)), "0");
    }

    #[test]
    fn percentages_show_with_at_most_one_decimal_and_two_below_one_percent() {
        for (thousandths, shown) in [
            (113_333, "113.3%"),
            (79_050, "79.1%"),
            (2_200, "2.2%"),
            (100_000, "100%"),
            (99_960, "100%"),
            (66_667, "66.7%"),
            (40, "0.04%"),
            (4, "0%"),
            (5, "0.01%"),
            (50, "0.05%"),
            (200, "0.2%"),
            (240, "0.24%"),
            (994, "0.99%"),
            (995, "1%"),
            (999, "1%"),
            (1_000, "1%"),
            (1_040, "1%"),
            (1_050, "1.1%"),
            (0, "0%"),
            (1_000_000, "1000%"),
        ] {
            assert_eq!(pct_text(recipes::Pct::from_thousandths(thousandths)), shown);
        }
    }

    #[test]
    fn local_times_round_trip_across_the_clock_change() {
        let winter = parse_local("2026-10-31T04:00").expect("winter");
        assert_eq!(winter, "2026-10-31T03:00:00Z".parse().expect("ts"));
        assert_eq!(local_value(winter), "2026-10-31T04:00");
        let summer = parse_local("2026-10-24T04:00").expect("summer");
        assert_eq!(summer, "2026-10-24T02:00:00Z".parse().expect("ts"));
        assert_eq!(parse_local("2026-10-24"), None);
    }

    #[test]
    fn fields_read_text_and_checkboxes() {
        let fields = Fields::from_pairs(&[("name", "  Desem "), ("milk", "ja"), ("note", " a\n")]);
        assert_eq!(fields.text("name"), "Desem");
        assert_eq!(fields.raw("note"), " a\n");
        assert_eq!(fields.text("missing"), "");
        assert!(fields.checked("milk"));
        assert!(!fields.checked("eggs"));
        assert_eq!(parse_time("11:00"), Some(jiff::civil::time(11, 0, 0, 0)));
        assert_eq!(parse_time("25:00"), None);
        assert_eq!(
            parse_date("2026-12-05"),
            Some(jiff::civil::date(2026, 12, 5))
        );
        assert_eq!(parse_count("3"), Some(3));
        assert_eq!(parse_grams(" 25000 "), Some(25_000));
        assert_eq!(parse_grams("25.000"), Some(25_000));
        assert_eq!(parse_grams("25,000"), Some(25_000));
        assert_eq!(parse_grams("1.000.000"), Some(1_000_000));
        for bad in ["", "25,5", "2.50", "-1", ".500", "25 000", "abc"] {
            assert_eq!(parse_grams(bad), None, "{bad}");
        }
        assert_eq!(parse_count("-3"), None);
    }

    #[test]
    fn errors_keep_the_first_message_per_field() {
        let mut errors = Errors::default();
        assert!(errors.is_empty());
        errors.add("name", "eerste".to_owned());
        errors.add("name", "tweede".to_owned());
        assert_eq!(errors.get("name"), "eerste");
        assert_eq!(errors.get("price"), "");
    }
}
