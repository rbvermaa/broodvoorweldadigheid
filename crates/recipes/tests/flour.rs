#![forbid(unsafe_code)]

use domain::IngredientId;
use proptest::prelude::*;
use recipes::flour::{self, Edit, dough_after, is_hundred, to_hundred};
use recipes::{
    Amount, Error, Formula, IngredientRef, IngredientRole, Line, Part, Pct, Share, pct_for_grams,
};

fn pct(thousandths: u32) -> Pct {
    Pct::from_thousandths(thousandths)
}

fn flour(thousandths: u32) -> Share {
    Share {
        pct: pct(thousandths),
        flour: true,
    }
}

fn other(thousandths: u32) -> Share {
    Share {
        pct: pct(thousandths),
        flour: false,
    }
}

fn thousandths(pcts: &[Pct]) -> Vec<u32> {
    pcts.iter().map(|p| p.thousandths()).collect()
}

fn set(index: usize, thousandths: u32) -> Edit {
    Edit::Set {
        index,
        amount: Amount::Pct(pct(thousandths)),
    }
}

fn grams(grams: u64, dough_grams: u64) -> Amount {
    Amount::Grams { grams, dough_grams }
}

/// Wheat 80%, rye 20%, water 70%.
fn wheat_rye() -> Vec<Share> {
    vec![flour(80_000), flour(20_000), other(70_000)]
}

#[test]
fn a_flour_percentage_moves_the_other_flour_lines() {
    let after = flour::apply(&wheat_rye(), &set(1, 30_000)).unwrap();
    assert_eq!(thousandths(&after), vec![70_000, 30_000, 70_000]);

    let three = vec![flour(50_000), other(2_000), flour(30_000), flour(20_000)];
    let after = flour::apply(&three, &set(0, 60_000)).unwrap();
    assert_eq!(thousandths(&after), vec![60_000, 2_000, 24_000, 16_000]);

    let thirds = vec![flour(33_334), flour(33_333), flour(33_333)];
    let after = flour::apply(&thirds, &set(2, 50_000)).unwrap();
    assert_eq!(thousandths(&after), vec![25_000, 25_000, 50_000]);

    let odd = vec![flour(50_000), flour(50_000), flour(1)];
    let after = flour::apply(&odd, &set(0, 99_000)).unwrap();
    assert_eq!(thousandths(&after), vec![99_000, 900, 100]);
}

#[test]
fn a_flour_line_leaves_the_others_at_least_a_tenth() {
    let refused = flour::apply(&wheat_rye(), &set(0, 100_000));
    assert!(
        matches!(refused, Err(Error::FlourTooHigh(max)) if max == pct(99_900)),
        "{refused:?}"
    );
    let three = vec![flour(50_000), flour(30_000), flour(20_000)];
    assert!(matches!(
        flour::apply(&three, &set(1, 99_900)),
        Err(Error::FlourTooHigh(max)) if max == pct(99_800)
    ));
    let after = flour::apply(&three, &set(1, 99_800)).unwrap();
    assert_eq!(thousandths(&after), vec![100, 99_800, 100]);
    let after = flour::apply(&wheat_rye(), &set(0, 99_900)).unwrap();
    assert_eq!(thousandths(&after), vec![99_900, 100, 70_000]);
}

#[test]
fn typed_and_worked_out_percentages_are_rounded_to_their_step() {
    let after = flour::apply(&wheat_rye(), &set(1, 10_822)).unwrap();
    assert_eq!(thousandths(&after), vec![89_200, 10_800, 70_000]);
    let after = flour::apply(&wheat_rye(), &set(2, 64_949)).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 64_900]);
    let after = flour::apply(&wheat_rye(), &set(2, 4)).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 10]);
    // 1 g of yeast at 1700 g is 0.1%.
    let yeast = Edit::Add {
        flour: false,
        amount: grams(1, 1700),
    };
    let after = flour::apply(&wheat_rye(), &yeast).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 70_000, 100]);
    let lines = vec![flour(89_178), flour(10_822), other(64_949), other(0)];
    assert_eq!(
        thousandths(&flour::round_steps(&lines)),
        vec![89_200, 10_800, 64_900, 0]
    );
    let zero_flour = vec![flour(100_000), flour(0), other(65_000)];
    assert_eq!(
        thousandths(&flour::round_steps(&zero_flour)),
        vec![100_000, 0, 65_000]
    );
}

#[test]
fn a_line_below_one_percent_keeps_two_decimals() {
    for (typed, stored) in [
        (0, 0),
        (1, 10),
        (4, 10),
        (5, 10),
        (14, 10),
        (15, 20),
        (240, 240),
        (244, 240),
        (245, 250),
        (994, 990),
        (995, 1_000),
        (999, 1_000),
        (1_000, 1_000),
        (1_040, 1_000),
        (1_049, 1_000),
        (1_050, 1_100),
        (2_240, 2_200),
        (64_949, 64_900),
    ] {
        assert_eq!(
            flour::step_line(pct(typed)).thousandths(),
            stored,
            "{typed}"
        );
        assert_eq!(flour::step_for(other(typed)), flour::step_line(pct(typed)));
        if typed > 0 {
            let after = flour::apply(&wheat_rye(), &set(2, typed)).unwrap();
            assert_eq!(after[2].thousandths(), stored, "typed {typed}");
            let add = Edit::Add {
                flour: false,
                amount: Amount::Pct(pct(typed)),
            };
            let after = flour::apply(&wheat_rye(), &add).unwrap();
            assert_eq!(after[3].thousandths(), stored, "added {typed}");
        }
    }
}

#[test]
fn a_flour_line_stays_in_tenths_below_one_percent() {
    for (typed, stored) in [
        (4, 100),
        (240, 200),
        (250, 300),
        (994, 1_000),
        (1_040, 1_000),
    ] {
        assert_eq!(flour::step(pct(typed)).thousandths(), stored, "{typed}");
        assert_eq!(flour::step_for(flour(typed)), flour::step(pct(typed)));
    }
    let after = flour::apply(&wheat_rye(), &set(1, 240)).unwrap();
    assert_eq!(thousandths(&after), vec![99_800, 200, 70_000]);
    let add = Edit::Add {
        flour: true,
        amount: Amount::Pct(pct(240)),
    };
    let after = flour::apply(&wheat_rye(), &add).unwrap();
    assert_eq!(thousandths(&after), vec![79_800, 20_000, 70_000, 200]);
    // A little yeast swapped for a flour takes a share in tenths.
    let lines = vec![flour(100_000), other(240)];
    let after = flour::apply(&lines, &swap(1, true)).unwrap();
    assert_eq!(thousandths(&after), vec![99_800, 200]);
    let lines = vec![flour(89_178), flour(10_822), other(240), other(4), other(0)];
    assert_eq!(
        thousandths(&flour::round_steps(&lines)),
        vec![89_200, 10_800, 240, 10, 0]
    );
}

#[test]
fn a_little_yeast_in_a_large_batch_keeps_its_grams() {
    // 5 kg of flour, 3.4 kg of water, 100 g of salt: 8500 g. 12 g of yeast is 0.24%.
    let lines = vec![flour(100_000), other(68_000), other(2_000)];
    let add = Edit::Add {
        flour: false,
        amount: grams(12, 8_500),
    };
    let after = flour::apply(&lines, &add).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 68_000, 2_000, 240]);
    let dough = dough_after(&lines, 8_500, &add, &after);
    assert_eq!(dough, 8_512);
    let mut next = lines.clone();
    next.push(other(0));
    let grams_after: Vec<u64> = formula(&shares_of(&next, &after))
        .scale(dough)
        .unwrap()
        .iter()
        .map(|s| s.grams)
        .collect();
    assert_eq!(grams_after, vec![5_000, 3_400, 100, 12]);

    let set_grams = Edit::Set {
        index: 2,
        amount: grams(12, 8_500),
    };
    let after = flour::apply(&lines, &set_grams).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 68_000, 240]);

    // 1 g at 100 kg of dough is 0.0017%: at least 0.01%.
    let pinch = Edit::Add {
        flour: false,
        amount: grams(1, 100_000),
    };
    let after = flour::apply(&lines, &pinch).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 68_000, 2_000, 10]);
}

#[test]
fn the_only_flour_line_is_always_a_hundred_percent() {
    let lines = vec![flour(100_000), other(65_000)];
    assert!(matches!(
        flour::apply(&lines, &set(0, 90_000)),
        Err(Error::FlourOnly)
    ));
    let off = vec![flour(113_333), other(65_000)];
    let after = flour::apply(&off, &set(0, 100_000)).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 65_000]);
    let edit = Edit::Set {
        index: 0,
        amount: grams(1200, 1650),
    };
    let after = flour::apply(&lines, &edit).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 65_000]);
    assert_eq!(dough_after(&lines, 1650, &edit, &after), 1980);
}

#[test]
fn other_lines_keep_their_percentage() {
    let after = flour::apply(&wheat_rye(), &set(2, 75_000)).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 75_000]);
    let off = vec![flour(90_000), other(70_000)];
    let after = flour::apply(&off, &set(1, 75_000)).unwrap();
    assert_eq!(thousandths(&after), vec![90_000, 75_000]);
    let by_grams = Edit::Set {
        index: 2,
        amount: grams(750, 1700),
    };
    let after = flour::apply(&wheat_rye(), &by_grams).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 75_000]);
    assert_eq!(dough_after(&wheat_rye(), 1700, &by_grams, &after), 1750);
}

fn swap(index: usize, flour: bool) -> Edit {
    Edit::Swap { index, flour }
}

#[test]
fn a_swap_within_a_role_keeps_every_percentage() {
    let after = flour::apply(&wheat_rye(), &swap(1, true)).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 70_000]);
    assert_eq!(
        dough_after(&wheat_rye(), 1700, &swap(1, true), &after),
        1700
    );
    let after = flour::apply(&wheat_rye(), &swap(2, false)).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 70_000]);
}

#[test]
fn a_flour_line_swapped_for_another_role_gives_its_share_back() {
    let after = flour::apply(&wheat_rye(), &swap(1, false)).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 20_000, 70_000]);
    assert_eq!(
        dough_after(&wheat_rye(), 1700, &swap(1, false), &after),
        1900
    );
    let only = vec![flour(100_000), other(65_000)];
    let after = flour::apply(&only, &swap(0, false)).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 65_000]);
}

#[test]
fn a_line_swapped_for_flour_takes_its_share_from_the_other_flour() {
    let lines = vec![flour(100_000), other(20_000), other(70_000)];
    let after = flour::apply(&lines, &swap(1, true)).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 20_000, 70_000]);
    let none = vec![other(20_000), other(70_000)];
    let after = flour::apply(&none, &swap(0, true)).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 70_000]);
    let big = vec![flour(100_000), other(150_000)];
    assert!(matches!(
        flour::apply(&big, &swap(1, true)),
        Err(Error::FlourTooHigh(max)) if max == pct(99_900)
    ));
    assert!(matches!(
        flour::apply(&big, &swap(5, true)),
        Err(Error::Invalid("line"))
    ));
}

#[test]
fn an_added_flour_line_takes_its_share_from_the_others() {
    let lines = vec![flour(100_000), other(70_000)];
    let add = Edit::Add {
        flour: true,
        amount: Amount::Pct(pct(20_000)),
    };
    let after = flour::apply(&lines, &add).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 70_000, 20_000]);
    assert_eq!(dough_after(&lines, 1700, &add, &after), 1700);

    let too_much = Edit::Add {
        flour: true,
        amount: Amount::Pct(pct(100_000)),
    };
    assert!(matches!(
        flour::apply(&lines, &too_much),
        Err(Error::FlourTooHigh(max)) if max == pct(99_900)
    ));

    let by_grams = Edit::Add {
        flour: true,
        amount: grams(250, 1700),
    };
    let after = flour::apply(&lines, &by_grams).unwrap();
    assert_eq!(thousandths(&after), vec![80_000, 70_000, 20_000]);
    assert_eq!(dough_after(&lines, 1700, &by_grams, &after), 2125);

    let salt = Edit::Add {
        flour: false,
        amount: Amount::Pct(pct(2_000)),
    };
    let after = flour::apply(&lines, &salt).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 70_000, 2_000]);
    assert_eq!(dough_after(&lines, 1700, &salt, &after), 1720);
}

#[test]
fn the_first_flour_line_is_a_hundred_percent() {
    let levain_only = vec![other(40_000), other(60_000)];
    for amount in [Amount::Pct(pct(20_000)), grams(300, 1000)] {
        let add = Edit::Add {
            flour: true,
            amount,
        };
        let after = flour::apply(&levain_only, &add).unwrap();
        assert_eq!(thousandths(&after), vec![40_000, 60_000, 100_000]);
    }
    let add = Edit::Add {
        flour: true,
        amount: grams(300, 1000),
    };
    let after = flour::apply(&levain_only, &add).unwrap();
    assert_eq!(dough_after(&levain_only, 1000, &add, &after), 600);
    let after = flour::apply(&[], &add).unwrap();
    assert_eq!(thousandths(&after), vec![100_000]);
    assert_eq!(dough_after(&[], 1000, &add, &after), 300);
}

#[test]
fn a_removed_flour_line_gives_its_share_back() {
    let after = flour::apply(&wheat_rye(), &Edit::Remove { index: 0 }).unwrap();
    assert_eq!(thousandths(&after), vec![100_000, 70_000]);
    let three = vec![flour(50_000), flour(30_000), flour(20_000), other(2_000)];
    let after = flour::apply(&three, &Edit::Remove { index: 0 }).unwrap();
    assert_eq!(thousandths(&after), vec![60_000, 40_000, 2_000]);
    let after = flour::apply(&three, &Edit::Remove { index: 3 }).unwrap();
    assert_eq!(thousandths(&after), vec![50_000, 30_000, 20_000]);
    let alone = vec![flour(100_000), other(65_000)];
    let after = flour::apply(&alone, &Edit::Remove { index: 0 }).unwrap();
    assert_eq!(thousandths(&after), vec![65_000]);
}

#[test]
fn grams_on_a_flour_line_set_the_flour_shares() {
    // 1700 g: wheat 800 g, rye 200 g, water 700 g. Wheat to 900 g: 1100 g flour.
    let edit = Edit::Set {
        index: 0,
        amount: grams(900, 1700),
    };
    let after = flour::apply(&wheat_rye(), &edit).unwrap();
    assert_eq!(thousandths(&after), vec![81_800, 18_200, 70_000]);
    let dough = dough_after(&wheat_rye(), 1700, &edit, &after);
    assert_eq!(dough, 1870);
    let scaled = formula(&shares_of(&wheat_rye(), &after))
        .scale(dough)
        .unwrap()
        .iter()
        .map(|s| s.grams)
        .collect::<Vec<_>>();
    assert_eq!(scaled, vec![900, 200, 770]);
}

#[test]
fn bad_amounts_are_refused() {
    let cases = [
        (set(0, 0), "pct"),
        (set(2, 0), "pct"),
        (set(2, 1_000_001), "pct"),
        (set(0, 1_000_001), "pct"),
        (
            Edit::Set {
                index: 0,
                amount: grams(0, 1700),
            },
            "grams",
        ),
        (
            Edit::Set {
                index: 0,
                amount: grams(10, 0),
            },
            "grams",
        ),
        (
            Edit::Set {
                index: 2,
                amount: grams(10, 0),
            },
            "grams",
        ),
        (
            Edit::Set {
                index: 2,
                amount: grams(0, 1700),
            },
            "grams",
        ),
        (set(3, 1000), "line"),
        (Edit::Remove { index: 3 }, "line"),
    ];
    for (edit, field) in cases {
        let refused = flour::apply(&wheat_rye(), &edit);
        assert!(
            matches!(refused, Err(Error::Invalid(f)) if f == field),
            "{edit:?}: {refused:?}"
        );
    }
    let empty = Edit::Add {
        flour: false,
        amount: grams(10, 1000),
    };
    assert!(matches!(
        flour::apply(&[], &empty),
        Err(Error::Invalid("grams"))
    ));
}

#[test]
fn rebalancing_scales_the_flour_back_to_a_hundred() {
    // The owner's Landbrood v1, typed 80/15/5 and multiplied by 1.13333 by the migration.
    let migrated = vec![
        flour(90_667),
        flour(17_000),
        flour(5_667),
        other(22_667),
        other(79_333),
    ];
    assert!(!is_hundred(&migrated));
    let after = to_hundred(&migrated);
    assert_eq!(
        thousandths(&after),
        vec![80_000, 15_000, 5_000, 22_667, 79_333]
    );
    assert!(is_hundred(&shares_of(&migrated, &after)));
    assert!(is_hundred(&[other(50_000)]));
    assert!(is_hundred(&[]));
    assert_eq!(thousandths(&to_hundred(&[other(5)])), vec![5]);
}

fn shares_of(before: &[Share], pcts: &[Pct]) -> Vec<Share> {
    before
        .iter()
        .zip(pcts)
        .map(|(share, pct)| Share {
            pct: *pct,
            ..*share
        })
        .collect()
}

fn formula(shares: &[Share]) -> Formula {
    Formula {
        lines: shares
            .iter()
            .enumerate()
            .map(|(i, share)| Line {
                pct: share.pct,
                part: Part::Ingredient(IngredientRef {
                    id: IngredientId::new(i64::try_from(i).unwrap() + 1),
                    name: format!("Regel {i}"),
                    role: if share.flour {
                        IngredientRole::Flour
                    } else {
                        IngredientRole::Other
                    },
                    hydration: None,
                }),
            })
            .collect(),
    }
}

fn flour_sum(shares: &[Share]) -> u32 {
    shares
        .iter()
        .filter(|s| s.flour)
        .map(|s| s.pct.thousandths())
        .sum()
}

/// Lines with their flour at exactly 100%: one to six flour lines and up to five others.
fn balanced() -> impl Strategy<Value = Vec<Share>> {
    (
        prop::collection::vec(1u32..=100_000, 1..=6),
        prop::collection::vec(1u32..=300_000, 0..=5),
    )
        .prop_map(|(flours, others)| {
            let raw: Vec<Share> = flours
                .into_iter()
                .map(flour)
                .chain(others.into_iter().map(other))
                .collect();
            shares_of(&raw, &to_hundred(&raw))
        })
}

#[derive(Debug, Clone)]
enum Op {
    SetPct(usize, u32),
    SetGrams(usize, u64, u64),
    AddFlour(u32),
    AddFlourGrams(u64, u64),
    AddOther(u32),
    Remove(usize),
    Swap(usize, bool),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0usize..20, 1u32..=100_000).prop_map(|(i, p)| Op::SetPct(i, p)),
        (0usize..20, 1u64..=50_000, 100u64..=100_000).prop_map(|(i, g, d)| Op::SetGrams(i, g, d)),
        (1u32..=100_000).prop_map(Op::AddFlour),
        (1u64..=50_000, 100u64..=100_000).prop_map(|(g, d)| Op::AddFlourGrams(g, d)),
        (1u32..=300_000).prop_map(Op::AddOther),
        (0usize..20).prop_map(Op::Remove),
        (0usize..20, any::<bool>()).prop_map(|(i, f)| Op::Swap(i, f)),
    ]
}

proptest! {
    /// After any sequence of edits the flour lines add up to exactly 100.000%, each at
    /// least 0.001%, and an edit to a flour line leaves every other line's percentage. An
    /// edit that moves the flour leaves every flour line a multiple of 0.1%. A set or
    /// added line is a multiple of 0.1%, or of 0.01% when it is not flour and below 1%
    /// (ADR 0053, "Rounding").
    #[test]
    fn flour_stays_at_exactly_a_hundred(start in balanced(), ops in prop::collection::vec(op(), 1..12)) {
        let mut lines = start;
        for op in ops {
            let len = lines.len().max(1);
            let (edit, added) = match op {
                Op::SetPct(i, p) => (set(i % len, p), None),
                Op::SetGrams(i, g, d) => (Edit::Set { index: i % len, amount: grams(g, d) }, None),
                Op::AddFlour(p) => (Edit::Add { flour: true, amount: Amount::Pct(pct(p)) }, Some(true)),
                Op::AddFlourGrams(g, d) => (Edit::Add { flour: true, amount: grams(g, d) }, Some(true)),
                Op::AddOther(p) => (Edit::Add { flour: false, amount: Amount::Pct(pct(p)) }, Some(false)),
                Op::Remove(i) => (Edit::Remove { index: i % len }, None),
                Op::Swap(i, f) => (Edit::Swap { index: i % len, flour: f }, None),
            };
            let Ok(after) = flour::apply(&lines, &edit) else { continue };
            let mut before = lines.clone();
            if let Some(flour) = added {
                before.push(Share { pct: Pct::default(), flour });
            }
            let edited = match edit {
                Edit::Set { index, .. } => Some(index),
                Edit::Add { .. } => Some(before.len() - 1),
                Edit::Swap { index, flour } => {
                    if before[index].flour == flour {
                        prop_assert_eq!(&after, &lines.iter().map(|s| s.pct).collect::<Vec<_>>());
                    }
                    before[index].flour = flour;
                    Some(index)
                }
                Edit::Remove { index } => {
                    before.remove(index);
                    None
                }
            };
            let next = shares_of(&before, &after);
            prop_assert_eq!(next.len(), after.len());
            if next.iter().any(|s| s.flour) {
                prop_assert_eq!(flour_sum(&next), 100_000);
            }
            let old_flour: Vec<Pct> = lines.iter().filter(|s| s.flour).map(|s| s.pct).collect();
            let new_flour: Vec<Pct> = next.iter().filter(|s| s.flour).map(|s| s.pct).collect();
            if old_flour != new_flour {
                prop_assert!(new_flour.iter().all(|p| p.thousandths() % 100 == 0), "{:?}", new_flour);
            }
            if let (Edit::Set { .. } | Edit::Add { .. }, Some(i)) = (edit, edited) {
                let (step, least) = match (next[i].flour, after[i].thousandths() < 1_000) {
                    (false, true) => (10, 10),
                    _ => (100, 100),
                };
                prop_assert_eq!(after[i].thousandths() % step, 0);
                prop_assert!(after[i].thousandths() >= least);
            }
            for (i, (old, new)) in before.iter().zip(&next).enumerate() {
                prop_assert!(new.pct.thousandths() >= 1 || Some(i) == edited);
                if !old.flour && Some(i) != edited {
                    prop_assert_eq!(old.pct, new.pct);
                }
            }
            lines = next;
        }
    }

    /// The step of a line that is not flour: a multiple of 0.01% within half of that below
    /// 1%, the 0.1% step from 1% on; never 0 above 0, never lower for a higher percentage,
    /// and the same when rounded again.
    #[test]
    fn the_small_step_is_close_ordered_and_stable(t in 0u32..=1_000_000) {
        let stepped = flour::step_line(pct(t)).thousandths();
        prop_assert_eq!(flour::step_line(pct(stepped)).thousandths(), stepped);
        prop_assert!(stepped <= flour::step_line(pct(t + 1)).thousandths());
        prop_assert_eq!(stepped == 0, t == 0);
        if t < 1_000 {
            prop_assert_eq!(stepped % 10, 0);
            prop_assert!(stepped <= 1_000);
            if t >= 5 {
                let diff = i64::from(stepped) - i64::from(t);
                prop_assert!((-4..=5).contains(&diff), "{} -> {}", t, stepped);
            } else if t > 0 {
                prop_assert_eq!(stepped, 10);
            }
        } else {
            prop_assert_eq!(stepped, flour::step(pct(t)).thousandths());
            prop_assert_eq!(stepped % 100, 0);
        }
        let shown = if (1..5).contains(&t) { 0 } else { stepped };
        prop_assert_eq!(pct(t).round_small().thousandths(), shown);
    }

    /// Grams typed on a line that is not flour and comes out below 1%, scaled back at the
    /// dough weight that follows, are what was typed within the grams of 0.006% (half a
    /// step of 0.01%, and the 0.001% the grams are first worked out in) plus 2 g (whole
    /// grams and the dough weight's rounding).
    #[test]
    fn small_line_grams_round_trip_within_the_rounding_bound(
        lines in balanced(),
        dough in 1_000u64..=1_000_000,
        want in 5u64..1_000,
    ) {
        let old_sum: u64 = lines.iter().map(|s| u64::from(s.pct.thousandths())).sum();
        let typed = (want * dough / old_sum).max(1);
        let exact = pct_for_grams(typed, dough, old_sum).unwrap();
        prop_assume!((5..1_000).contains(&exact.thousandths()));
        let edit = Edit::Add { flour: false, amount: grams(typed, dough) };
        let after = flour::apply(&lines, &edit).unwrap();
        let added = after[lines.len()];
        prop_assert_eq!(added, flour::step_line(exact));
        prop_assert_eq!(added.thousandths() % 10, 0);
        let new_dough = dough_after(&lines, dough, &edit, &after);
        let mut next = lines.clone();
        next.push(other(0));
        let next = shares_of(&next, &after);
        prop_assert_eq!(flour_sum(&next), 100_000);
        let new_sum: u64 = after.iter().map(|p| u64::from(p.thousandths())).sum();
        let formula_after = formula(&next);
        let scaled = formula_after.scale(new_dough).unwrap();
        let got = scaled[lines.len()].grams;
        // |got − typed| ≤ new_dough · 6 / new_sum + 2, in integers.
        prop_assert!(
            (got * new_sum).abs_diff(typed * new_sum) <= new_dough * 6 + 2 * new_sum,
            "{} vs {}", got, typed
        );
    }

    /// A flour percentage, rounded to 0.1%, moves the other flour lines in proportion: each
    /// is within 0.1% per flour line of its exact share of what is left.
    #[test]
    fn other_flour_lines_move_in_proportion(lines in balanced(), index in 0usize..6, p in 1u32..=100_000) {
        let flours: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].flour).collect();
        prop_assume!(flours.len() >= 2);
        let index = flours[index % flours.len()];
        let typed = p;
        let p = ((p + 50) / 100 * 100).max(100);
        let Ok(after) = flour::apply(&lines, &set(index, typed)) else {
            prop_assert!(p > 100_000 - 100 * u32::try_from(flours.len() - 1).unwrap());
            return Ok(());
        };
        prop_assert_eq!(after[index], flour::step(pct(typed)));
        prop_assert_eq!(after[index].thousandths(), p);
        let rest: u64 = flours.iter().filter(|&&i| i != index).map(|&i| u64::from(lines[i].pct.thousandths())).sum();
        let n = u64::try_from(flours.len()).unwrap();
        for &i in flours.iter().filter(|&&i| i != index) {
            let exact = u64::from(lines[i].pct.thousandths()) * u64::from(100_000 - p);
            let got = u64::from(after[i].thousandths()) * rest;
            prop_assert!(got.abs_diff(exact) <= 100 * n * rest, "{} vs {}", got, exact);
        }
    }

    /// Grams typed on a flour line, scaled back at the dough weight that follows, are what
    /// was typed within the grams of 0.1% per flour line and one more, plus 2 g (whole
    /// grams and the dough weight's rounding); the other flour lines keep their grams the same way.
    #[test]
    fn flour_grams_round_trip_within_the_rounding_bound(
        lines in balanced(),
        index in 0usize..6,
        dough in 100u64..=100_000,
        typed in 1u64..=50_000,
    ) {
        let flours: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].flour).collect();
        let index = flours[index % flours.len()];
        let edit = Edit::Set { index, amount: grams(typed, dough) };
        let after = flour::apply(&lines, &edit).unwrap();
        let next = shares_of(&lines, &after);
        prop_assert_eq!(flour_sum(&next), 100_000);
        let new_dough = dough_after(&lines, dough, &edit, &after);
        prop_assume!(new_dough > 0);
        let new_sum: u64 = after.iter().map(|p| u64::from(p.thousandths())).sum();
        let old_sum: u64 = lines.iter().map(|s| u64::from(s.pct.thousandths())).sum();
        let n = u64::try_from(flours.len()).unwrap();
        let formula_after = formula(&next);
        let scaled = formula_after.scale(new_dough).unwrap();
        // |grams − typed| ≤ new_dough · 100 · (n + 1) / new_sum + 2, in integers: 0.1% is
        // 100 thousandths.
        let bound = |got: u64, want_num: u128, want_den: u128| {
            let got = u128::from(got) * want_den * u128::from(new_sum);
            let want = want_num * u128::from(new_sum);
            let slack = (u128::from(new_dough) * 100 * u128::from(n + 1) + 2 * u128::from(new_sum)) * want_den;
            got.abs_diff(want) <= slack
        };
        prop_assert!(bound(scaled[index].grams, u128::from(typed), 1), "{} vs {}", scaled[index].grams, typed);
        for &i in flours.iter().filter(|&&i| i != index) {
            // Its grams before: dough · pct / old_sum.
            let num = u128::from(dough) * u128::from(lines[i].pct.thousandths());
            prop_assert!(bound(scaled[i].grams, num, u128::from(old_sum)), "line {}: {}", i, scaled[i].grams);
        }
    }
}
