use std::fmt;

/// Dough that stays behind in the tub, on the hands and on the bench, as a percentage of
/// the dough the pieces need (ADR 0071): 0 to 10% in steps of 0.1%, held in thousandths
/// of a percent like every stored percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct DoughLoss(u16);

impl DoughLoss {
    pub const NONE: Self = Self(0);
    /// 10%.
    pub const MAX: Self = Self(10_000);
    const STEP: u16 = 100;

    /// `None` above 10% or between two steps of 0.1%.
    #[must_use]
    pub fn from_thousandths(thousandths: i64) -> Option<Self> {
        u16::try_from(thousandths)
            .ok()
            .filter(|t| *t <= Self::MAX.0 && t % Self::STEP == 0)
            .map(Self)
    }

    #[must_use]
    pub const fn thousandths(self) -> u16 {
        self.0
    }

    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// As typed: `1.5`, `1,5` or `2`, with or without a percent sign. `None` for anything
    /// else, more than one decimal or more than 10%.
    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        let cleaned = input.trim().trim_end_matches('%').trim_end();
        let (whole, tenth) = cleaned.split_once([',', '.']).unwrap_or((cleaned, "0"));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || !digits(tenth) || tenth.len() > 1 || whole.len() > 2 {
            return None;
        }
        let whole: i64 = whole.parse().ok()?;
        let tenth: i64 = tenth.parse().ok()?;
        Self::from_thousandths(whole * 1000 + tenth * 100)
    }

    /// The grams lost on `net` grams of dough, rounded half up.
    #[must_use]
    pub fn grams(self, net: u64) -> u64 {
        let exact = u128::from(net) * u128::from(self.0);
        u64::try_from((exact + 50_000) / 100_000).unwrap_or(u64::MAX)
    }

    /// The dough to make so `net` grams are left for the pieces.
    #[must_use]
    pub fn with_loss(self, net: u64) -> u64 {
        net.saturating_add(self.grams(net))
    }
}

/// `1.5` or `2`: at most one decimal, no percent sign.
impl fmt::Display for DoughLoss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (whole, tenth) = (self.0 / 1000, self.0 % 1000 / Self::STEP);
        if tenth == 0 {
            write!(f, "{whole}")
        } else {
            write!(f, "{whole}.{tenth}")
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn loss(thousandths: i64) -> DoughLoss {
        DoughLoss::from_thousandths(thousandths).unwrap()
    }

    #[test]
    fn twelve_loaves_of_900_g_with_one_and_a_half_percent() {
        let net = 12 * 900;
        assert_eq!(loss(1_500).grams(net), 162);
        assert_eq!(loss(1_500).with_loss(net), 10_962);
    }

    #[test]
    fn no_loss_changes_nothing() {
        assert!(DoughLoss::NONE.is_none());
        assert!(!loss(100).is_none());
        assert_eq!(DoughLoss::default(), DoughLoss::NONE);
        assert_eq!(DoughLoss::NONE.with_loss(10_800), 10_800);
    }

    #[test]
    fn grams_round_half_up() {
        assert_eq!(loss(1_000).grams(49), 0);
        assert_eq!(loss(1_000).grams(50), 1);
        assert_eq!(loss(1_000).grams(149), 1);
        assert_eq!(loss(1_000).grams(150), 2);
        assert_eq!(loss(10_000).grams(u64::MAX), u64::MAX / 10 + 1);
        assert_eq!(loss(10_000).with_loss(u64::MAX), u64::MAX);
    }

    #[test]
    fn only_steps_of_a_tenth_up_to_ten_percent() {
        assert_eq!(DoughLoss::from_thousandths(0), Some(DoughLoss::NONE));
        assert_eq!(DoughLoss::from_thousandths(10_000), Some(DoughLoss::MAX));
        assert_eq!(loss(1_500).thousandths(), 1_500);
        for refused in [-100, 50, 1_550, 10_100, 70_000] {
            assert_eq!(DoughLoss::from_thousandths(refused), None, "{refused}");
        }
    }

    #[test]
    fn parses_what_a_baker_types() {
        for (typed, thousandths) in [
            ("0", 0),
            ("2", 2_000),
            ("1.5", 1_500),
            ("1,5", 1_500),
            (" 1.5 % ", 1_500),
            ("10", 10_000),
            ("10.0", 10_000),
            ("0.1", 100),
        ] {
            assert_eq!(DoughLoss::parse(typed), Some(loss(thousandths)), "{typed}");
        }
        for refused in [
            "", "%", "-1", "1.55", "10.1", "11", "100", "1.", ".5", "1.5.0", "x",
        ] {
            assert_eq!(DoughLoss::parse(refused), None, "{refused}");
        }
    }

    #[test]
    fn shows_at_most_one_decimal() {
        assert_eq!(DoughLoss::NONE.to_string(), "0");
        assert_eq!(loss(1_500).to_string(), "1.5");
        assert_eq!(loss(2_000).to_string(), "2");
        assert_eq!(loss(10_000).to_string(), "10");
        assert_eq!(loss(100).to_string(), "0.1");
    }

    proptest! {
        #[test]
        fn what_is_shown_parses_back(tenths in 0i64..=100) {
            let loss = loss(tenths * 100);
            prop_assert_eq!(DoughLoss::parse(&loss.to_string()), Some(loss));
        }

        #[test]
        fn the_loss_is_within_half_a_gram_of_its_share(tenths in 0i64..=100, net in 0u64..10_000_000) {
            let loss = loss(tenths * 100);
            let exact = u128::from(net) * u128::from(loss.thousandths());
            let grams = u128::from(loss.grams(net)) * 100_000;
            prop_assert!(grams.abs_diff(exact) <= 50_000);
            prop_assert_eq!(loss.with_loss(net), net + loss.grams(net));
        }
    }
}
