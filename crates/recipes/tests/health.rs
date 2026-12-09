//! Formula health of a dough and weights in tenths of a gram for small lines (F14, F14a).
#![forbid(unsafe_code)]

use domain::{IngredientId, RecipeId, RecipeVersionId};
use proptest::prelude::*;
use recipes::fine::{self, Weight};
use recipes::health::{self, is_salt};
use recipes::{Formula, IngredientRef, IngredientRole, Line, Part, Pct, RecipeKind, SubRecipe};

fn pct(percent: u32) -> Pct {
    Pct::from_thousandths(percent * 1000)
}

fn line(id: i64, name: &str, role: IngredientRole, thousandths: u32) -> Line {
    Line {
        pct: Pct::from_thousandths(thousandths),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(id),
            name: name.to_owned(),
            role,
            hydration: (role == IngredientRole::Starter).then(|| pct(100)),
        }),
    }
}

fn wheat(percent: u32) -> Line {
    line(1, "Tarwebloem", IngredientRole::Flour, percent * 1000)
}

fn water(percent: u32) -> Line {
    line(2, "Water", IngredientRole::Water, percent * 1000)
}

fn salt(percent: u32) -> Line {
    line(3, "Zeezout", IngredientRole::Other, percent * 1000)
}

fn rye(percent: u32) -> Line {
    line(4, "Roggemeel", IngredientRole::Flour, percent * 1000)
}

fn yeast(thousandths: u32) -> Line {
    line(5, "Gist", IngredientRole::Other, thousandths)
}

fn starter(percent: u32) -> Line {
    line(6, "Desem", IngredientRole::Starter, percent * 1000)
}

fn levain(percent: u32) -> Line {
    Line {
        pct: pct(percent),
        part: Part::Sub(SubRecipe {
            version_id: RecipeVersionId::new(10),
            recipe_id: RecipeId::new(10),
            name: "Levain".to_owned(),
            version: 1,
            kind: RecipeKind::Preferment,
            formula: Formula {
                lines: vec![wheat(100), water(100)],
            },
        }),
    }
}

#[test]
fn the_recipe_as_written_is_healthy() {
    let dough = Formula {
        lines: vec![wheat(100), water(75), salt(2)],
    };
    let health = health::of(&dough).unwrap();
    assert_eq!(health.analysis.main_flour, pct(100));
    assert_eq!(health.analysis.hydration, Some(pct(75)));
    assert_eq!(health.salt_of_main, Some(pct(2)));
    assert_eq!(health.salt_of_all, Some(pct(2)));
}

#[test]
fn rye_added_on_top_dilutes_water_and_salt() {
    let dough = Formula {
        lines: vec![wheat(100), water(75), salt(2), rye(20)],
    };
    let health = health::of(&dough).unwrap();
    assert_eq!(health.analysis.main_flour, pct(120));
    assert_eq!(
        health.analysis.hydration,
        Some(Pct::from_thousandths(62_500))
    );
    assert_eq!(health.salt_of_main, Some(Pct::from_thousandths(1_667)));

    let taken = Formula {
        lines: vec![wheat(80), water(75), salt(2), rye(20)],
    };
    let health = health::of(&taken).unwrap();
    assert_eq!(health.analysis.main_flour, pct(100));
    assert_eq!(health.analysis.hydration, Some(pct(75)));
    assert_eq!(health.salt_of_main, Some(pct(2)));
}

#[test]
fn a_starter_brings_flour_and_water_to_the_whole_dough() {
    // 100% own flour, 20% of a 1:1 starter: 110% flour, 75 + 10 = 85% water.
    let dough = Formula {
        lines: vec![wheat(100), water(75), salt(2), starter(20)],
    };
    let health = health::of(&dough).unwrap();
    assert_eq!(health.analysis.main_flour, pct(100));
    assert_eq!(health.analysis.total_flour, pct(110));
    assert_eq!(
        health.analysis.hydration,
        Some(Pct::from_thousandths(77_273))
    );
    assert_eq!(health.salt_of_main, Some(pct(2)));
    assert_eq!(health.salt_of_all, Some(Pct::from_thousandths(1_818)));

    let with_levain = Formula {
        lines: vec![wheat(100), water(75), salt(2), levain(20)],
    };
    let same = health::of(&with_levain).unwrap();
    assert_eq!(same.analysis.hydration, health.analysis.hydration);
    assert_eq!(same.salt_of_all, health.salt_of_all);
}

#[test]
fn without_salt_there_is_no_salt_figure() {
    let dough = Formula {
        lines: vec![wheat(100), water(70)],
    };
    let health = health::of(&dough).unwrap();
    assert_eq!(health.salt_of_main, None);
    assert_eq!(health.salt_of_all, None);
}

#[test]
fn salt_is_recognised_by_its_name() {
    for name in [
        "Zout",
        "Zeezout",
        "keukenzout",
        "Sea salt",
        "Salt",
        "Fleur de sel",
    ] {
        assert!(is_salt(name), "{name}");
    }
    for name in [
        "Gezouten boter",
        "Salted butter",
        "Zoutloze crackers",
        "Selderij",
        "Water",
    ] {
        assert!(!is_salt(name), "{name}");
    }
}

#[test]
fn a_test_loaf_shows_its_yeast_in_tenths_of_a_gram() {
    // 900 g dough of flour 100, water 75, salt 2, yeast 0.1: the yeast is 0.508 g.
    let dough = Formula {
        lines: vec![wheat(100), water(75), salt(2), yeast(100)],
    };
    let scaled = dough.scale(900).unwrap();
    let exact = fine::exact(&dough, 900).unwrap();
    let shown: Vec<Weight> = scaled
        .iter()
        .zip(&exact)
        .map(|(s, e)| fine::weight(s.grams, e.micrograms))
        .collect();
    assert_eq!(
        shown,
        vec![
            Weight::Grams(508),
            Weight::Grams(381),
            Weight::Tenths(102),
            Weight::Tenths(5),
        ]
    );
    let grams: Vec<u64> = scaled.iter().map(|s| s.grams).collect();
    assert_eq!(grams, vec![508, 381, 10, 1]);
    assert_eq!(grams.iter().sum::<u64>(), 900);
}

#[test]
fn twenty_grams_is_where_whole_grams_start() {
    // 1000 g of flour 100 and two small lines: 19.9 g and 20.1 g.
    let dough = Formula {
        lines: vec![
            wheat(100),
            line(7, "Honing", IngredientRole::Other, 1_990),
            line(8, "Olie", IngredientRole::Other, 2_010),
        ],
    };
    let scaled = dough.scale(1040).unwrap();
    let exact = fine::exact(&dough, 1040).unwrap();
    let shown: Vec<Weight> = scaled
        .iter()
        .zip(&exact)
        .map(|(s, e)| fine::weight(s.grams, e.micrograms))
        .collect();
    assert_eq!(
        shown,
        vec![Weight::Grams(1000), Weight::Tenths(199), Weight::Grams(20)]
    );
}

#[test]
fn a_line_above_zero_never_shows_as_zero() {
    let dough = Formula {
        lines: vec![wheat(100), yeast(10)],
    };
    let exact = fine::exact(&dough, 100).unwrap();
    assert_eq!(fine::weight(0, exact[1].micrograms), Weight::UnderTenth);
    assert_eq!(fine::weight(0, 0), Weight::Grams(0));
}

#[test]
fn sub_recipe_lines_and_totals_have_their_exact_share() {
    let dough = Formula {
        lines: vec![wheat(90), water(65), salt(2), levain(20)],
    };
    let exact = fine::exact(&dough, 177).unwrap();
    assert_eq!(exact[3].micrograms, 20_000_000);
    let inner: Vec<u64> = exact[3].lines.iter().map(|e| e.micrograms).collect();
    assert_eq!(inner, vec![10_000_000, 10_000_000]);
    let totals: Vec<(i64, u64)> = fine::totals(&dough, &exact)
        .into_iter()
        .map(|(ingredient, micrograms)| (ingredient.id.get(), micrograms))
        .collect();
    assert_eq!(
        totals,
        vec![(1, 100_000_000), (2, 75_000_000), (3, 2_000_000)]
    );
}

fn leaf() -> impl Strategy<Value = Line> {
    (1u32..=200_000, 0usize..3).prop_map(|(thousandths, role)| {
        let role = [
            IngredientRole::Flour,
            IngredientRole::Water,
            IngredientRole::Other,
        ][role];
        line(i64::from(thousandths % 7) + 1, "Regel", role, thousandths)
    })
}

proptest! {
    #[test]
    fn tenths_stay_within_a_gram_of_the_whole_grams(
        lines in prop::collection::vec(leaf(), 1..8),
        dough in 1u64..50_000,
    ) {
        let formula = Formula { lines };
        let scaled = formula.scale(dough).unwrap();
        let exact = fine::exact(&formula, dough).unwrap();
        let mut sum = 0u64;
        for (s, e) in scaled.iter().zip(&exact) {
            sum += e.micrograms;
            prop_assert!(s.grams * 1_000_000 + 1_000_000 > e.micrograms);
            prop_assert!(e.micrograms + 1_000_000 > s.grams * 1_000_000);
            match fine::weight(s.grams, e.micrograms) {
                Weight::Tenths(t) => {
                    prop_assert!(e.micrograms < 20_000_000);
                    prop_assert!(t > 0);
                    prop_assert!(t * 100_000 + 50_000 > e.micrograms);
                    prop_assert!(e.micrograms + 50_000 >= t * 100_000);
                }
                Weight::UnderTenth => prop_assert!(e.micrograms > 0 && e.micrograms < 50_000),
                Weight::Grams(g) => {
                    prop_assert_eq!(g, s.grams);
                    prop_assert!(e.micrograms == 0 || e.micrograms >= 20_000_000);
                }
            }
        }
        let n = u64::try_from(exact.len()).unwrap();
        prop_assert!(sum + n >= dough * 1_000_000 && sum <= dough * 1_000_000 + n);
    }
}
