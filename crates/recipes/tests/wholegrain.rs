#![forbid(unsafe_code)]

use domain::{IngredientId, RecipeId, RecipeVersionId};
use proptest::prelude::*;
use recipes::wholegrain::{Wholegrain, is_wholegrain, share};
use recipes::{Formula, IngredientRef, IngredientRole, Line, Part, Pct, RecipeKind, SubRecipe};

#[test]
fn wholegrain_words_count() {
    for name in [
        "Volkoren tarwe",
        "Tarwe integraal",
        "Wholemeal flour",
        "Wholegrain rye",
        "Whole wheat flour",
        "Wholewheat",
        "Tarwemeel",
        "Roggemeel",
        "Speltmeel",
        "Volkorenmeel",
        "Meel",
        "Emmermeel",
        "Einkornmeel",
    ] {
        assert!(is_wholegrain(name), "{name}");
        assert!(is_wholegrain(&name.to_uppercase()), "{name} upper");
        assert!(is_wholegrain(&name.to_lowercase()), "{name} lower");
    }
}

#[test]
fn sifted_and_other_flours_do_not_count() {
    for name in [
        "Tarwebloem",
        "Roggebloem",
        "Speltbloem",
        "Patentbloem",
        "Zelfrijzend bakmeel",
        "Bloem",
        "Water",
        "",
    ] {
        assert!(!is_wholegrain(name), "{name}");
        assert!(!is_wholegrain(&name.to_uppercase()), "{name} upper");
    }
}

#[test]
fn meals_that_are_not_grain_flour_do_not_count() {
    for name in [
        "Maismeel",
        "Rijstmeel",
        "Amandelmeel",
        "Griesmeel",
        "Durum griesmeel",
        "Aardappelmeel",
        "Volkoren rijstmeel",
    ] {
        assert!(!is_wholegrain(name), "{name}");
    }
}

#[test]
fn extra_words_and_accents_do_not_matter() {
    assert!(is_wholegrain("Tarwemeel fijn (biologisch)"));
    assert!(is_wholegrain("TARWEMEEL, grof"));
    assert!(is_wholegrain("Épeautre intégraal"));
    assert!(!is_wholegrain("Tarwebloem fijn (biologisch)"));
}

proptest! {
    #[test]
    fn never_panics(name in any::<String>()) {
        let _ = is_wholegrain(&name);
    }
}

fn pct(percent: u32) -> Pct {
    Pct::from_thousandths(percent * 1000)
}

fn ingredient(id: i64, name: &str, role: IngredientRole, percent: u32) -> Line {
    Line {
        pct: pct(percent),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(id),
            name: name.to_owned(),
            role,
            hydration: None,
        }),
    }
}

fn white(percent: u32) -> Line {
    ingredient(1, "Tarwebloem", IngredientRole::Flour, percent)
}

fn wholemeal(percent: u32) -> Line {
    ingredient(2, "Volkoren tarwemeel", IngredientRole::Flour, percent)
}

fn water(percent: u32) -> Line {
    ingredient(3, "Water", IngredientRole::Water, percent)
}

fn salt(percent: u32) -> Line {
    ingredient(4, "Zout", IngredientRole::Other, percent)
}

fn starter(hydration: Option<u32>, percent: u32) -> Line {
    named_starter("Stiff starter", hydration, percent)
}

fn named_starter(name: &str, hydration: Option<u32>, percent: u32) -> Line {
    Line {
        pct: pct(percent),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(5),
            name: name.to_owned(),
            role: IngredientRole::Starter,
            hydration: hydration.map(pct),
        }),
    }
}

fn levain(percent: u32, lines: Vec<Line>) -> Line {
    Line {
        pct: pct(percent),
        part: Part::Sub(SubRecipe {
            version_id: RecipeVersionId::new(10),
            recipe_id: RecipeId::new(10),
            name: "Desem".to_owned(),
            version: 1,
            kind: RecipeKind::Preferment,
            formula: Formula { lines },
        }),
    }
}

fn of(lines: Vec<Line>) -> Option<Wholegrain> {
    share(&Formula { lines })
}

fn known(percent: u32) -> Option<Wholegrain> {
    Some(Wholegrain {
        percent,
        excludes_starter: false,
    })
}

#[test]
fn only_white_flour_is_zero() {
    assert_eq!(of(vec![white(100), water(70), salt(2)]), known(0));
}

#[test]
fn only_wholegrain_flour_is_hundred() {
    assert_eq!(of(vec![wholemeal(100), water(80), salt(2)]), known(100));
}

#[test]
fn mixed_flour_rounds_to_a_whole_percent() {
    assert_eq!(of(vec![white(62), wholemeal(38), water(75)]), known(38));
    // 1/3 = 33.3% and 2/3 = 66.7%: half up to whole percents.
    assert_eq!(of(vec![white(200), wholemeal(100)]), known(33));
    assert_eq!(of(vec![white(100), wholemeal(200)]), known(67));
    assert_eq!(of(vec![white(199), wholemeal(1)]), known(1));
}

#[test]
fn a_starter_sub_recipe_counts_its_flour_by_name() {
    // Main dough 80 white + 20 wholemeal; a 1:1 levain at 20% brings 10 rye meal.
    let rye = ingredient(6, "Roggemeel", IngredientRole::Flour, 100);
    let lines = vec![
        white(80),
        wholemeal(20),
        water(70),
        levain(20, vec![rye, water(100)]),
    ];
    // (20 + 10) / (100 + 10) = 27.3%
    assert_eq!(of(lines), known(27));
}

#[test]
fn a_starter_ingredient_leaves_its_flour_out() {
    // 50 white + 50 wholemeal; the starter's 10 g flour is unknown and not counted.
    let lines = vec![white(50), wholemeal(50), water(70), starter(Some(100), 20)];
    assert_eq!(
        of(lines),
        Some(Wholegrain {
            percent: 50,
            excludes_starter: true,
        })
    );
}

#[test]
fn a_starter_without_hydration_has_no_flour_to_leave_out() {
    assert_eq!(
        of(vec![white(80), wholemeal(20), starter(None, 20)]),
        known(20)
    );
}

#[test]
fn no_known_flour_shows_nothing() {
    assert_eq!(of(vec![water(100), salt(10)]), None);
    assert_eq!(of(vec![starter(Some(100), 100), water(50)]), None);
    assert_eq!(of(Vec::new()), None);
}

#[test]
fn the_owners_flour_names() {
    assert!(is_wholegrain("Whole wheat flour"));
    assert!(is_wholegrain("Rye wholemeal flour"));
    assert!(!is_wholegrain("Wheat flour"));
    assert!(!is_wholegrain("Stiff starter"));
    assert!(is_wholegrain("Whole wheat stiff starter"));
}

#[test]
fn a_starter_named_wholegrain_counts_as_wholegrain_flour() {
    // 100 white flour; a 50% starter at 30% brings 20 g flour.
    for name in ["Whole wheat stiff starter", "Volkoren desem"] {
        let lines = vec![white(100), water(65), named_starter(name, Some(50), 30)];
        // 20 / 120 = 16.7%
        assert_eq!(of(lines), known(17), "{name}");
    }
}

#[test]
fn a_starter_with_another_name_stays_unknown() {
    let lines = vec![
        ingredient(1, "Wheat flour", IngredientRole::Flour, 70),
        ingredient(2, "Whole wheat flour", IngredientRole::Flour, 20),
        ingredient(3, "Rye wholemeal flour", IngredientRole::Flour, 10),
        water(70),
        named_starter("Stiff starter", Some(50), 30),
    ];
    assert_eq!(
        of(lines),
        Some(Wholegrain {
            percent: 30,
            excludes_starter: true,
        })
    );
}

#[test]
fn an_exact_half_rounds_up_whatever_the_other_lines() {
    for water_pct in [70_000, 75_000, 65_432] {
        let lines = vec![
            Line {
                pct: Pct::from_thousandths(62_500),
                ..white(0)
            },
            Line {
                pct: Pct::from_thousandths(37_500),
                ..wholemeal(0)
            },
            Line {
                pct: Pct::from_thousandths(water_pct),
                ..water(0)
            },
        ];
        assert_eq!(of(lines), known(38), "water {water_pct}");
    }
    // A 1:1 levain at 20% brings exactly 10 rye meal: 10 / 200 = 5%.
    let rye = ingredient(6, "Roggemeel", IngredientRole::Flour, 100);
    let lines = vec![white(190), water(140), levain(20, vec![rye, water(100)])];
    assert_eq!(of(lines), known(5));
}

#[test]
fn hyphens_and_two_word_spellings_count() {
    assert!(is_wholegrain("Whole-wheat flour"));
    assert!(is_wholegrain("Whole grain spelt"));
    assert!(is_wholegrain("Havermeel"));
    assert!(is_wholegrain("Boekweitmeel"));
}

#[test]
fn a_wholegrain_starter_inside_a_sub_recipe_counts() {
    let inner = named_starter("Volkoren desem", Some(100), 100);
    let lines = vec![white(90), water(70), levain(20, vec![inner])];
    // The levain is all starter: 20 g of which 10 g wholegrain flour; 10 / 100.
    assert_eq!(of(lines), known(10));
}

#[test]
fn a_sub_recipe_without_lines_shows_nothing() {
    assert_eq!(of(vec![white(100), levain(20, Vec::new())]), None);
}

#[test]
fn deep_sub_recipes_with_awkward_sums_still_show_a_share() {
    let at = |line: Line, thousandths: u32| Line {
        pct: Pct::from_thousandths(thousandths),
        ..line
    };
    let mut inner = vec![wholemeal(100), at(water(0), 100_029)];
    for rest in [80_009, 80_003] {
        inner = vec![wholemeal(100), levain(20, inner), at(water(0), rest)];
    }
    assert_eq!(of(vec![wholemeal(100), levain(20, inner)]), known(100));
}
