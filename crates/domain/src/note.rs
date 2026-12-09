/// A customer's note to the baker with an order, as plain text: trimmed, line breaks as
/// `\n`, no other control characters, at most [`OrderNote::MAX_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OrderNote(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the note has {chars} characters, more than {max}", max = OrderNote::MAX_CHARS)]
pub struct NoteTooLong {
    pub chars: usize,
}

impl OrderNote {
    pub const MAX_CHARS: usize = 300;

    /// The note as typed. Windows and old Mac line breaks become `\n`, tabs and other
    /// control characters become spaces, and the ends are trimmed. Only then are the
    /// characters counted. Nothing left means no note.
    ///
    /// # Errors
    /// [`NoteTooLong`] above [`OrderNote::MAX_CHARS`] characters.
    pub fn parse(raw: &str) -> Result<Option<Self>, NoteTooLong> {
        let text: String = raw
            .replace("\r\n", "\n")
            .chars()
            .map(|c| match c {
                '\r' | '\n' => '\n',
                c if c.is_control() || hidden(c) => ' ',
                c => c,
            })
            .collect();
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let chars = text.chars().count();
        if chars > Self::MAX_CHARS {
            return Err(NoteTooLong { chars });
        }
        Ok(Some(Self(text.to_owned())))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

/// Invisible characters that reorder or hide text where the note is shown. The zero-width
/// joiner stays: emoji are built with it.
fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{200B}' | '\u{200C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'
    )
}

impl std::fmt::Display for OrderNote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn empty_and_blank_are_no_note() {
        assert_eq!(OrderNote::parse(""), Ok(None));
        assert_eq!(OrderNote::parse("  \r\n\t "), Ok(None));
    }

    #[test]
    fn trims_and_keeps_line_breaks() {
        let note = OrderNote::parse("  graag gesneden\r\nik kom iets later \t")
            .unwrap()
            .unwrap();
        assert_eq!(note.as_str(), "graag gesneden\nik kom iets later");
        assert_eq!(
            OrderNote::parse("a\rb\u{0}c").unwrap().unwrap().as_str(),
            "a\nb c"
        );
    }

    #[test]
    fn counts_characters_after_trimming() {
        let full = "é".repeat(OrderNote::MAX_CHARS);
        assert_eq!(
            OrderNote::parse(&format!("  {full}\n "))
                .unwrap()
                .unwrap()
                .as_str(),
            full
        );
        assert_eq!(
            OrderNote::parse(&format!("{full}x")),
            Err(NoteTooLong {
                chars: OrderNote::MAX_CHARS + 1
            })
        );
    }

    #[test]
    fn hidden_direction_marks_become_spaces_but_emoji_stay() {
        let note = OrderNote::parse("Piet\u{202E}tlah\u{200B}op \u{1F468}\u{200D}\u{1F373}")
            .unwrap()
            .unwrap();
        assert_eq!(note.as_str(), "Piet tlah op \u{1F468}\u{200D}\u{1F373}");
    }

    #[test]
    fn a_windows_line_break_counts_once() {
        let lines = "ab\r\n".repeat(100);
        assert_eq!(
            OrderNote::parse(&lines)
                .unwrap()
                .unwrap()
                .as_str()
                .chars()
                .count(),
            299
        );
    }

    proptest! {
        #[test]
        fn a_note_is_trimmed_bounded_and_plain(raw in any::<String>()) {
            if let Ok(Some(note)) = OrderNote::parse(&raw) {
                let text = note.as_str();
                prop_assert_eq!(text, text.trim());
                prop_assert!(!text.is_empty());
                prop_assert!(text.chars().count() <= OrderNote::MAX_CHARS);
                prop_assert!(text.chars().all(|c| c == '\n' || !c.is_control()));
                prop_assert!(!text.chars().any(hidden));
                prop_assert_eq!(OrderNote::parse(text), Ok(Some(note.clone())));
            }
        }
    }
}
