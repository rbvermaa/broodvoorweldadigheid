#![forbid(unsafe_code)]

use std::collections::HashMap;

use domain::{DoughLoss, IngredientId, RecipeId, RecipeVersionId};
use proptest::prelude::*;
use recipes::{
    Build, BuildExtra, DoughGrams, Formula, IngredientRef, IngredientRole, Line, Part, Pct,
    RecipeKind, ScaleError, SubRecipe,
    build::{builds, uses},
    shopping_list,
};

fn pct(percent: u32) -> Pct {
    Pct::from_thousandths(percent * 1000)
}

fn ingredient(id: i64, name: &str, role: IngredientRole) -> IngredientRef {
    IngredientRef {
        id: IngredientId::new(id),
        name: name.to_owned(),
        role,
        hydration: None,
    }
}

fn leaf(id: i64, name: &str, role: IngredientRole, percent: u32) -> Line {
    Line {
        pct: pct(percent),
        part: Part::Ingredient(ingredient(id, name, role)),
    }
}

fn flour(percent: u32) -> Line {
    leaf(1, "Tarwebloem", IngredientRole::Flour, percent)
}

fn water(percent: u32) -> Line {
    leaf(2, "Water", IngredientRole::Water, percent)
}

fn salt(percent: u32) -> Line {
    leaf(3, "zeezout", IngredientRole::Other, percent)
}

fn rye(percent: u32) -> Line {
    leaf(4, "Roggemeel", IngredientRole::Flour, percent)
}

fn levain(percent: u32) -> Line {
    Line {
        pct: pct(percent),
        part: Part::Sub(SubRecipe {
            version_id: RecipeVersionId::new(10),
            recipe_id: RecipeId::new(10),
            name: "Levain".to_owned(),
            version: 2,
            kind: RecipeKind::Preferment,
            formula: Formula {
                lines: vec![rye(100), water(100)],
            },
        }),
    }
}

fn names_and_grams(list: &[recipes::Need]) -> Vec<(String, u64)> {
    list.iter()
        .map(|need| (need.ingredient.name.clone(), need.grams))
        .collect()
}

#[test]
fn sub_recipes_resolve_down_to_their_ingredients() {
    let dough = Formula {
        lines: vec![flour(90), water(65), salt(2), levain(20)],
    };
    let grams = DoughGrams::from_formula(&dough, 17_700).unwrap();
    assert_eq!(grams.total(), 17_700);
    let list = shopping_list([&grams]);
    assert_eq!(
        names_and_grams(&list),
        vec![
            ("Roggemeel".to_owned(), 1000),
            ("Tarwebloem".to_owned(), 9000),
            ("Water".to_owned(), 7500),
            ("zeezout".to_owned(), 200),
        ]
    );
}

#[test]
fn doughs_add_up_per_ingredient_and_keep_their_parts() {
    let desem = Formula {
        lines: vec![flour(90), water(65), salt(2), levain(20)],
    };
    let rogge = Formula {
        lines: vec![rye(100), water(80), salt(2)],
    };
    let first = DoughGrams::from_formula(&desem, 1770).unwrap();
    let second = DoughGrams::from_formula(&rogge, 1820).unwrap();
    let list = shopping_list([&first, &second]);
    let water = list.iter().find(|n| n.ingredient.name == "Water").unwrap();
    assert_eq!(water.parts, vec![(0, 750), (1, 800)]);
    assert_eq!(water.grams, 1550);
    let rye = list
        .iter()
        .find(|n| n.ingredient.name == "Roggemeel")
        .unwrap();
    assert_eq!(rye.parts, vec![(0, 100), (1, 1000)]);
    let total: u64 = list.iter().map(|n| n.grams).sum();
    assert_eq!(total, 1770 + 1820);
}

#[test]
fn an_empty_recipe_cannot_give_grams() {
    let empty = Formula { lines: vec![] };
    assert_eq!(
        DoughGrams::from_formula(&empty, 900),
        Err(ScaleError::Empty(None))
    );
    assert_eq!(shopping_list(std::iter::empty::<&DoughGrams>()), vec![]);
}

#[test]
fn the_list_is_by_name_whatever_the_case() {
    let grams = DoughGrams {
        ingredients: vec![
            (ingredient(7, "boter", IngredientRole::Other), 5),
            (ingredient(8, "Appel", IngredientRole::Other), 3),
            (ingredient(6, "boter", IngredientRole::Other), 2),
        ],
    };
    let ids: Vec<i64> = shopping_list([&grams])
        .iter()
        .map(|n| n.ingredient.id.get())
        .collect();
    assert_eq!(ids, vec![8, 6, 7]);
}

fn any_leaf() -> impl Strategy<Value = Line> {
    (1u32..=200_000, 0usize..3, 1i64..8).prop_map(|(thousandths, role, id)| Line {
        pct: Pct::from_thousandths(thousandths),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(id),
            name: format!("Ingrediënt {id}"),
            role: IngredientRole::ALL[role],
            hydration: None,
        }),
    })
}

fn any_formula() -> impl Strategy<Value = Formula> {
    let line = any_leaf().prop_recursive(3, 40, 5, |inner| {
        (1u32..=200_000, prop::collection::vec(inner, 1..5)).prop_map(|(thousandths, lines)| Line {
            pct: Pct::from_thousandths(thousandths),
            part: Part::Sub(SubRecipe {
                version_id: RecipeVersionId::new(99),
                recipe_id: RecipeId::new(99),
                name: "Sub".to_owned(),
                version: 1,
                kind: RecipeKind::Preferment,
                formula: Formula { lines },
            }),
        })
    });
    prop::collection::vec(line, 1..6).prop_map(|lines| Formula { lines })
}

proptest! {
    #[test]
    fn every_gram_of_every_dough_is_on_the_list_once(
        doughs in prop::collection::vec((any_formula(), 0u64..=500_000), 0..6),
    ) {
        let grams: Vec<DoughGrams> = doughs
            .iter()
            .map(|(formula, grams)| DoughGrams::from_formula(formula, *grams).unwrap())
            .collect();
        let list = shopping_list(&grams);
        let target: u64 = doughs.iter().map(|(_, grams)| grams).sum();
        prop_assert_eq!(list.iter().map(|n| n.grams).sum::<u64>(), target);
        for need in &list {
            prop_assert_eq!(need.parts.iter().map(|(_, g)| g).sum::<u64>(), need.grams);
        }
        for (index, dough) in grams.iter().enumerate() {
            let on_list: u64 = list
                .iter()
                .flat_map(|n| &n.parts)
                .filter(|(i, _)| *i == index)
                .map(|(_, g)| g)
                .sum();
            prop_assert_eq!(on_list, dough.total());
        }
    }
}

fn extras(extra: BuildExtra) -> HashMap<RecipeId, BuildExtra> {
    HashMap::from([(RecipeId::new(10), extra)])
}

fn preferments(formula: &Formula, grams: u64) -> Vec<(SubRecipe, u64)> {
    uses(&formula.scale(grams).unwrap())
}

#[test]
fn a_levain_with_100_g_extra_shows_build_use_and_keep() {
    let dough = Formula {
        lines: vec![flour(100), water(72), salt(2), levain(20)],
    };
    let target = 20 * 900;
    let grams = DoughGrams::from_formula(&dough, target).unwrap();
    let used = preferments(&dough, target);
    let builds = builds([used.as_slice()], &extras(BuildExtra::Grams(100)));

    assert_eq!(builds.len(), 1);
    let levain = &builds[0];
    assert_eq!((levain.name.as_str(), levain.version), ("Levain", 2));
    assert_eq!(levain.use_g, 1856);
    assert_eq!(levain.keep_g(), 100);
    assert_eq!(levain.build_g(), 1956);
    assert_eq!(levain.parts, vec![(0, 1856)]);
    assert_eq!(
        levain.keep.ingredients,
        vec![
            (ingredient(4, "Roggemeel", IngredientRole::Flour), 50),
            (ingredient(2, "Water", IngredientRole::Water), 50),
        ]
    );

    assert_eq!(grams.total(), target);
    assert_eq!(
        names_and_grams(&shopping_list([&grams])),
        vec![
            ("Roggemeel".to_owned(), 928),
            ("Tarwebloem".to_owned(), 9278),
            ("Water".to_owned(), 6680 + 928),
            ("zeezout".to_owned(), 186),
        ]
    );
    let list = shopping_list([&grams, &levain.keep]);
    assert_eq!(
        names_and_grams(&list),
        vec![
            ("Roggemeel".to_owned(), 978),
            ("Tarwebloem".to_owned(), 9278),
            ("Water".to_owned(), 7658),
            ("zeezout".to_owned(), 186),
        ]
    );
    assert_eq!(list.iter().map(|n| n.grams).sum::<u64>(), target + 100);
    let water = list.iter().find(|n| n.ingredient.name == "Water").unwrap();
    assert_eq!(water.parts, vec![(0, 7608), (1, 50)]);
}

#[test]
fn a_percentage_extra_is_taken_of_what_all_doughs_use_together() {
    let first = Formula {
        lines: vec![flour(100), water(72), salt(2), levain(20)],
    };
    let second = Formula {
        lines: vec![rye(100), water(80), levain(30)],
    };
    let used = [preferments(&first, 18_000), preferments(&second, 2_104)];
    assert_eq!(used[1][0].1, 301);
    let ten = BuildExtra::pct(10_000).unwrap();
    let builds = builds(used.iter().map(Vec::as_slice), &extras(ten));
    assert_eq!(builds.len(), 1);
    assert_eq!(builds[0].parts, vec![(0, 1856), (1, 301)]);
    assert_eq!(builds[0].use_g, 2157);
    assert_eq!(builds[0].keep_g(), 216);
    assert_eq!(builds[0].build_g(), 2373);
}

#[test]
fn a_fixed_extra_counts_once_for_the_day() {
    let dough = Formula {
        lines: vec![flour(100), water(72), salt(2), levain(20)],
    };
    let used = [preferments(&dough, 18_000), preferments(&dough, 9_000)];
    let builds = builds(
        used.iter().map(Vec::as_slice),
        &extras(BuildExtra::Grams(100)),
    );
    assert_eq!(builds.len(), 1);
    assert_eq!(builds[0].use_g, 1856 + 928);
    assert_eq!(builds[0].keep_g(), 100);
}

#[test]
fn no_extra_no_use_or_another_kind_builds_nothing() {
    let dough = Formula {
        lines: vec![flour(100), water(72), salt(2), levain(20)],
    };
    let used = preferments(&dough, 18_000);
    assert_eq!(builds([used.as_slice()], &HashMap::new()), vec![]);
    assert_eq!(
        builds(
            [used.as_slice()],
            &HashMap::from([(RecipeId::new(11), BuildExtra::Grams(100))])
        ),
        vec![]
    );
    let unused = [(used[0].0.clone(), 0)];
    assert_eq!(
        builds([unused.as_slice()], &extras(BuildExtra::Grams(100))),
        vec![]
    );
    let tiny = [(used[0].0.clone(), 4)];
    assert_eq!(
        builds([tiny.as_slice()], &extras(BuildExtra::pct(10_000).unwrap())),
        vec![]
    );

    let mut soaker = levain(20);
    if let Part::Sub(sub) = &mut soaker.part {
        sub.kind = RecipeKind::Soaker;
    }
    let with_soaker = Formula {
        lines: vec![flour(100), water(72), soaker],
    };
    assert_eq!(preferments(&with_soaker, 18_000), vec![]);
}

#[test]
fn a_preferment_inside_a_sub_recipe_counts_and_a_version_shows_once() {
    let inner = levain(50);
    let outer = Line {
        pct: pct(40),
        part: Part::Sub(SubRecipe {
            version_id: RecipeVersionId::new(20),
            recipe_id: RecipeId::new(20),
            name: "Voordeeg".to_owned(),
            version: 1,
            kind: RecipeKind::Dough,
            formula: Formula {
                lines: vec![flour(100), inner],
            },
        }),
    };
    let dough = Formula {
        lines: vec![flour(100), levain(20), outer],
    };
    let scaled = dough.scale(1600).unwrap();
    let used = uses(&scaled);
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].0.version_id, RecipeVersionId::new(10));
    assert_eq!(used[0].1, scaled[1].grams + scaled[2].lines[1].grams);
    assert_eq!(used[0].1, 200 + 133);
}

#[test]
fn builds_are_by_name_then_version() {
    let named = |version: i64, recipe: i64, name: &str| {
        let mut line = levain(20);
        if let Part::Sub(sub) = &mut line.part {
            sub.version_id = RecipeVersionId::new(version);
            sub.recipe_id = RecipeId::new(recipe);
            name.clone_into(&mut sub.name);
        }
        line
    };
    let dough = Formula {
        lines: vec![
            flour(100),
            named(32, 3, "rogge"),
            named(31, 3, "rogge"),
            named(40, 4, "Desem"),
        ],
    };
    let used = preferments(&dough, 1600);
    let extras = HashMap::from([
        (RecipeId::new(3), BuildExtra::Grams(10)),
        (RecipeId::new(4), BuildExtra::Grams(20)),
    ]);
    let order: Vec<i64> = builds([used.as_slice()], &extras)
        .iter()
        .map(|b| b.version_id.get())
        .collect();
    assert_eq!(order, vec![40, 31, 32]);
}

fn any_extra() -> impl Strategy<Value = BuildExtra> {
    prop_oneof![
        (1i64..=100_000).prop_map(|g| BuildExtra::grams(g).unwrap()),
        (1i64..=1000).prop_map(|t| BuildExtra::pct(t * 100).unwrap()),
    ]
}

proptest! {
    #[test]
    fn an_extra_never_changes_the_dough_and_its_grams_are_all_on_the_list(
        doughs in prop::collection::vec((any_formula(), 0u64..=500_000), 1..5),
        extra in any_extra(),
    ) {
        let grams: Vec<DoughGrams> = doughs
            .iter()
            .map(|(formula, grams)| DoughGrams::from_formula(formula, *grams).unwrap())
            .collect();
        let used: Vec<Vec<(SubRecipe, u64)>> = doughs
            .iter()
            .map(|(formula, grams)| preferments(formula, *grams))
            .collect();
        let extras = HashMap::from([(RecipeId::new(99), extra)]);
        let builds = builds(used.iter().map(Vec::as_slice), &extras);

        for ((formula, target), dough) in doughs.iter().zip(&grams) {
            prop_assert_eq!(dough, &DoughGrams::from_formula(formula, *target).unwrap());
            prop_assert_eq!(dough.total(), *target);
        }
        let target: u64 = doughs.iter().map(|(_, grams)| grams).sum();
        let keep: u64 = builds.iter().map(Build::keep_g).sum();
        for build in &builds {
            prop_assert_eq!(build.parts.iter().map(|(_, g)| g).sum::<u64>(), build.use_g);
            prop_assert_eq!(build.keep_g(), extra.of(build.use_g));
            prop_assert!(build.keep_g() > 0);
            prop_assert_eq!(build.build_g(), build.use_g + build.keep_g());
        }
        let without = shopping_list(&grams);
        let with = shopping_list(grams.iter().chain(builds.iter().map(|b| &b.keep)));
        prop_assert_eq!(without.iter().map(|n| n.grams).sum::<u64>(), target);
        prop_assert_eq!(with.iter().map(|n| n.grams).sum::<u64>(), target + keep);
        for need in &with {
            let dough_part: u64 = need
                .parts
                .iter()
                .filter(|(i, _)| *i < grams.len())
                .map(|(_, g)| g)
                .sum();
            let before = without
                .iter()
                .find(|n| n.ingredient.id == need.ingredient.id)
                .map_or(0, |n| n.grams);
            prop_assert_eq!(dough_part, before);
        }
    }

    #[test]
    fn a_dough_with_loss_still_adds_up_to_its_weight(
        formula in any_formula(),
        net in 0u64..=500_000,
        tenths in 0i64..=100,
    ) {
        let loss = DoughLoss::from_thousandths(tenths * 100).unwrap();
        let target = loss.with_loss(net);
        let dough = DoughGrams::from_formula(&formula, target).unwrap();
        prop_assert_eq!(dough.total(), target);
        prop_assert_eq!(target, net + loss.grams(net));
        if tenths == 0 {
            prop_assert_eq!(dough, DoughGrams::from_formula(&formula, net).unwrap());
        }
    }
}
