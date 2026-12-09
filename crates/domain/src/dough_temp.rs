//! The water temperature that brings a dough to its target temperature after mixing (ADR
//! 0072): water = target × factor − (room + flour [+ preferment] + friction), with factor 4
//! when a preferment is counted and 3 without: the number of temperatures, water included. Every temperature is in tenths of a degree
//! Celsius.

use std::fmt;

/// Below this many whole degrees, tap water cannot do it.
pub const ICE_BELOW_C: i32 = 2;
/// Above this many whole degrees, the water harms the starter.
pub const TOO_HOT_ABOVE_C: i32 = 45;

/// A temperature as typed, in tenths of a degree: one decimal with a comma or a dot, a
/// minus sign allowed, and `°C` or `°` after it ignored. `None` when it does not read.
#[must_use]
pub fn parse_temp(input: &str) -> Option<i32> {
    let input = input.trim();
    let input = input
        .strip_suffix("°C")
        .or_else(|| input.strip_suffix('°'))
        .unwrap_or(input)
        .trim_end();
    let (negative, input) = match input.strip_prefix(['-', '−']) {
        Some(rest) => (true, rest),
        None => (false, input),
    };
    let digits = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    let (whole, tenths) = match input.split_once([',', '.']) {
        None => (input, 0),
        Some((whole, fraction)) if fraction.len() == 1 && digits(fraction) => {
            (whole, fraction.parse::<i32>().ok()?)
        }
        Some(_) => return None,
    };
    if !digits(whole) {
        return None;
    }
    let value = whole.parse::<i32>().ok()? * 10 + tenths;
    Some(if negative { -value } else { value })
}

fn show_tenths(f: &mut fmt::Formatter<'_>, tenths: i32) -> fmt::Result {
    let sign = if tenths < 0 { "-" } else { "" };
    let (whole, tenth) = (tenths.abs() / 10, tenths.abs() % 10);
    if tenth == 0 {
        write!(f, "{sign}{whole}")
    } else {
        write!(f, "{sign}{whole}.{tenth}")
    }
}

/// The dough temperature to aim for after mixing: 15.0 to 35.0 °C.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DoughTarget(i32);

impl DoughTarget {
    pub const MIN: Self = Self(150);
    pub const MAX: Self = Self(350);
    /// The bakery's until someone sets it.
    pub const DEFAULT: Self = Self(250);

    #[must_use]
    pub fn from_tenths(tenths: i64) -> Option<Self> {
        i32::try_from(tenths)
            .ok()
            .filter(|t| (Self::MIN.0..=Self::MAX.0).contains(t))
            .map(Self)
    }

    #[must_use]
    pub const fn tenths(self) -> i32 {
        self.0
    }

    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        parse_temp(input).and_then(|t| Self::from_tenths(i64::from(t)))
    }
}

impl Default for DoughTarget {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// `25` or `25.5`.
impl fmt::Display for DoughTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        show_tenths(f, self.0)
    }
}

/// What mixing adds, counted in the water formula like a temperature: 0 to 30.0 °C, 0 for
/// mixing by hand. A bakery measures it once from a machine mix: dough temperature × factor
/// − (room + flour [+ preferment] + water).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Friction(i32);

impl Friction {
    pub const NONE: Self = Self(0);
    pub const MAX: Self = Self(300);

    #[must_use]
    pub fn from_tenths(tenths: i64) -> Option<Self> {
        i32::try_from(tenths)
            .ok()
            .filter(|t| (0..=Self::MAX.0).contains(t))
            .map(Self)
    }

    #[must_use]
    pub const fn tenths(self) -> i32 {
        self.0
    }

    #[must_use]
    pub fn parse(input: &str) -> Option<Self> {
        parse_temp(input).and_then(|t| Self::from_tenths(i64::from(t)))
    }
}

/// `0`, `4` or `4.5`.
impl fmt::Display for Friction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        show_tenths(f, self.0)
    }
}

/// What the water temperature is worked out from. Temperatures in tenths of a degree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaterInputs {
    pub target: DoughTarget,
    pub room: i32,
    pub flour: i32,
    /// `None` for a dough without a preferment: the factor is 3, not 4.
    pub preferment: Option<i32>,
    pub friction: Friction,
}

/// Why the water temperature cannot simply be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaterAdvice {
    /// Colder than tap water gets: ice water, or cooler flour.
    Ice,
    /// Hot enough to harm the starter: the target is out of reach with water alone.
    TooHot,
}

/// The water temperature, in tenths of a degree; may be below zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Water(i32);

impl Water {
    #[must_use]
    pub const fn tenths(self) -> i32 {
        self.0
    }

    /// Rounded to a whole degree, half up.
    #[must_use]
    pub const fn whole_c(self) -> i32 {
        (self.0 + 5).div_euclid(10)
    }

    /// Judged on the whole degrees shown.
    #[must_use]
    pub const fn advice(self) -> Option<WaterAdvice> {
        let c = self.whole_c();
        if c < ICE_BELOW_C {
            Some(WaterAdvice::Ice)
        } else if c > TOO_HOT_ABOVE_C {
            Some(WaterAdvice::TooHot)
        } else {
            None
        }
    }
}

impl WaterInputs {
    /// How many temperatures meet in the dough, water included: 4 with a preferment, else 3.
    #[must_use]
    pub const fn factor(&self) -> i32 {
        if self.preferment.is_some() { 4 } else { 3 }
    }

    #[must_use]
    pub fn water(&self) -> Water {
        let others = self.room + self.flour + self.preferment.unwrap_or(0) + self.friction.tenths();
        Water(self.target.tenths() * self.factor() - others)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn target(tenths: i64) -> DoughTarget {
        DoughTarget::from_tenths(tenths).unwrap()
    }

    fn friction(tenths: i64) -> Friction {
        Friction::from_tenths(tenths).unwrap()
    }

    fn inputs(target_c: i64, room: i32, flour: i32, preferment: Option<i32>) -> WaterInputs {
        WaterInputs {
            target: target(target_c * 10),
            room,
            flour,
            preferment,
            friction: Friction::NONE,
        }
    }

    #[test]
    fn everything_at_the_target_by_hand_needs_water_at_the_target() {
        assert_eq!(inputs(25, 250, 250, None).water().tenths(), 250);
        assert_eq!(inputs(25, 250, 250, Some(250)).water().tenths(), 250);
    }

    #[test]
    fn target_25_room_20_flour_18_no_preferment_gives_37() {
        let water = inputs(25, 200, 180, None).water();
        assert_eq!(water.tenths(), 370);
        assert_eq!(water.whole_c(), 37);
        assert_eq!(water.advice(), None);
    }

    #[test]
    fn target_25_room_21_flour_20_levain_24_gives_35() {
        let shown = inputs(25, 210, 200, Some(240));
        assert_eq!(shown.factor(), 4);
        assert_eq!(shown.water().whole_c(), 35);
    }

    #[test]
    fn friction_4_takes_4_degrees_off_the_water_35_becomes_31() {
        let mut machine = inputs(25, 210, 200, Some(240));
        machine.friction = friction(40);
        assert_eq!(machine.water().whole_c(), 31);
    }

    #[test]
    fn rounds_half_up_to_whole_degrees() {
        assert_eq!(inputs(25, 200, 185, None).water().tenths(), 365);
        assert_eq!(inputs(25, 200, 185, None).water().whole_c(), 37);
        assert_eq!(inputs(25, 200, 186, None).water().whole_c(), 36);
        assert_eq!(inputs(25, 200, 184, None).water().whole_c(), 37);
        assert_eq!(Water(-15).whole_c(), -1);
        assert_eq!(Water(-16).whole_c(), -2);
        assert_eq!(Water(14).whole_c(), 1);
    }

    #[test]
    fn a_hot_kitchen_in_summer_needs_ice() {
        let summer = inputs(24, 320, 320, Some(330)).water();
        assert_eq!(summer.whole_c(), -1);
        assert_eq!(summer.advice(), Some(WaterAdvice::Ice));
        assert_eq!(Water(14).advice(), Some(WaterAdvice::Ice));
        assert_eq!(Water(15).advice(), None);
    }

    #[test]
    fn a_cold_kitchen_in_winter_cannot_reach_28() {
        let winter = inputs(28, 120, 100, Some(150)).water();
        assert_eq!(winter.whole_c(), 75);
        assert_eq!(winter.advice(), Some(WaterAdvice::TooHot));
        assert_eq!(Water(454).advice(), None);
        assert_eq!(Water(455).advice(), Some(WaterAdvice::TooHot));
    }

    #[test]
    fn targets_from_15_to_35_degrees() {
        assert_eq!(DoughTarget::default(), target(250));
        assert_eq!(DoughTarget::from_tenths(150), Some(DoughTarget::MIN));
        assert_eq!(DoughTarget::from_tenths(350), Some(DoughTarget::MAX));
        for refused in [149, 351, -10, i64::MAX] {
            assert_eq!(DoughTarget::from_tenths(refused), None, "{refused}");
        }
        assert_eq!(DoughTarget::parse("24,5"), Some(target(245)));
        assert_eq!(DoughTarget::parse(" 26 °C"), Some(target(260)));
        for refused in ["", "14.9", "36", "x", "25.55"] {
            assert_eq!(DoughTarget::parse(refused), None, "{refused}");
        }
        assert_eq!(target(250).to_string(), "25");
        assert_eq!(target(245).to_string(), "24.5");
    }

    #[test]
    fn friction_from_0_to_30_degrees() {
        assert_eq!(Friction::default(), Friction::NONE);
        assert_eq!(Friction::parse("0"), Some(Friction::NONE));
        assert_eq!(Friction::parse("30"), Some(Friction::MAX));
        assert_eq!(Friction::parse("4,5"), Some(friction(45)));
        for refused in ["", "-1", "30.1", "x"] {
            assert_eq!(Friction::parse(refused), None, "{refused}");
        }
        assert_eq!(friction(45).to_string(), "4.5");
        assert_eq!(Friction::NONE.to_string(), "0");
    }

    #[test]
    fn reads_temperatures_as_typed() {
        for (typed, tenths) in [
            ("24", 240),
            ("24.5", 245),
            ("24,5", 245),
            (" 24.5 °C ", 245),
            ("24°", 240),
            ("-1.5", -15),
            ("−2", -20),
        ] {
            assert_eq!(parse_temp(typed), Some(tenths), "{typed}");
        }
        for refused in ["", "x", "24.55", "24.", ".5", "12345", "2 4"] {
            assert_eq!(parse_temp(refused), None, "{refused}");
        }
    }

    proptest! {
        #[test]
        fn shown_targets_parse_back(tenths in 150i64..=350) {
            let t = target(tenths);
            prop_assert_eq!(DoughTarget::parse(&t.to_string()), Some(t));
        }

        #[test]
        fn the_whole_degrees_are_within_half_a_degree(
            room in -50i32..=600, flour in -50i32..=600,
            preferment in proptest::option::of(-50i32..=600),
            target_tenths in 150i64..=350, friction_tenths in 0i64..=300,
        ) {
            let shown = WaterInputs {
                target: target(target_tenths),
                room,
                flour,
                preferment,
                friction: friction(friction_tenths),
            };
            let water = shown.water();
            prop_assert!((water.whole_c() * 10 - water.tenths()).abs() <= 5);
            let back = (water.tenths() + room + flour + preferment.unwrap_or(0)
                + shown.friction.tenths()) / shown.factor();
            prop_assert_eq!(i64::from(back), target_tenths);
        }
    }
}
