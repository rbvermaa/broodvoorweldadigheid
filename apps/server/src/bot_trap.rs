//! Two traps for bots on public forms that send email (ADR 0018, ADR 0073): a field that
//! people never see, and the time between showing the form and sending it. Templates add
//! both with the `bot_traps` macro in components/field.html.

use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;

pub const MIN_FILL_TIME: SignedDuration = SignedDuration::from_secs(3);

#[derive(Debug, Default, Deserialize)]
pub struct Traps {
    #[serde(default)]
    website: String,
    /// Microseconds since the epoch when the form was shown, from its hidden field.
    #[serde(default)]
    shown: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Person,
    /// The hidden field was filled in. Answer as if the form was sent, and send nothing.
    Bot,
    /// Sent within [`MIN_FILL_TIME`], or without a usable time. Show the form again.
    TooFast,
}

impl Traps {
    #[must_use]
    pub fn check(&self, now: Timestamp) -> Verdict {
        if !self.website.trim().is_empty() {
            return Verdict::Bot;
        }
        let waited = self
            .shown
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(|shown| Timestamp::from_microsecond(shown).ok())
            .map(|shown| now.duration_since(shown));
        if waited.is_some_and(|waited| waited >= MIN_FILL_TIME) {
            Verdict::Person
        } else {
            Verdict::TooFast
        }
    }

    /// The value of the hidden time field, which is the same for two posts of one shown
    /// form.
    #[must_use]
    pub fn shown(&self) -> &str {
        self.shown.trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traps(website: &str, shown: &str) -> Traps {
        Traps {
            website: website.to_owned(),
            shown: shown.to_owned(),
        }
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + seconds).expect("timestamp")
    }

    fn micros(seconds: i64) -> String {
        at(seconds).as_microsecond().to_string()
    }

    #[test]
    fn a_form_sent_after_the_minimum_time_is_from_a_person() {
        assert_eq!(traps("", &micros(0)).check(at(3)), Verdict::Person);
        assert_eq!(traps(" ", &micros(0)).check(at(60)), Verdict::Person);
    }

    #[test]
    fn a_form_sent_too_soon_or_without_a_time_is_too_fast() {
        let just_under = at(3) - SignedDuration::from_micros(1);
        assert_eq!(traps("", &micros(0)).check(just_under), Verdict::TooFast);
        assert_eq!(traps("", &micros(10)).check(at(3)), Verdict::TooFast);
        for shown in ["", "soon", "1.5", "99999999999999999999"] {
            assert_eq!(traps("", shown).check(at(3)), Verdict::TooFast, "{shown}");
        }
    }

    #[test]
    fn a_filled_hidden_field_is_a_bot_whatever_the_time() {
        assert_eq!(traps("x", &micros(0)).check(at(60)), Verdict::Bot);
        assert_eq!(traps("x", "").check(at(60)), Verdict::Bot);
    }
}
