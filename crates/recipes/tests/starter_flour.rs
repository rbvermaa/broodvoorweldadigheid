#![forbid(unsafe_code)]
//! A starter ingredient fed with a flour (F15, F16, ADR 0071): on the shopping list it
//! counts as that flour and water, and it is priced from that flour.

use std::collections::HashMap;

use domain::RecipeVersionId;
use domain::{DoughLoss, IngredientId, Money};
use proptest::prelude::*;
use recipes::cost::{DoughCost, Fallbacks, PriceSource, Prices, UnitPrice};
use recipes::history::{CostChange, CostTimeline, VersionUse};
use recipes::needs::{StarterFlours, buying_list};
use recipes::prices::Price;
use recipes::{DoughGrams, Formula, IngredientRef, IngredientRole, Line, Part, Pct, shopping_list};

const FLOUR: i64 = 1;
const WATER: i64 = 2;
const SALT: i64 = 3;
const STARTER: i64 = 4;
const RYE: i64 = 5;

fn ingredient(id: i64, name: &str, role: IngredientRole, hydration: Option<u32>) -> IngredientRef {
    IngredientRef {
        id: IngredientId::new(id),
        name: name.to_owned(),
        role,
        hydration: hydration.map(|h| Pct::from_thousandths(h * 1000)),
    }
}

fn flour() -> IngredientRef {
    ingredient(FLOUR, "Tarwebloem", IngredientRole::Flour, None)
}

fn starter(hydration: u32) -> IngredientRef {
    ingredient(STARTER, "Desem", IngredientRole::Starter, Some(hydration))
}

fn line(part: IngredientRef, percent: u32) -> Line {
    Line {
        pct: Pct::from_thousandths(percent * 1000),
        part: Part::Ingredient(part),
    }
}

/// Flour 100, water 72, salt 2, starter 20.
fn bread(hydration: u32) -> Formula {
    Formula {
        lines: vec![
            line(flour(), 100),
            line(ingredient(WATER, "Water", IngredientRole::Water, None), 72),
            line(ingredient(SALT, "Zeezout", IngredientRole::Other, None), 2),
            line(starter(hydration), 20),
        ],
    }
}

fn fed_with_flour() -> StarterFlours {
    HashMap::from([(IngredientId::new(STARTER), flour())])
}

fn grams(list: &[recipes::Need], id: i64, water: bool) -> Option<u64> {
    list.iter()
        .find(|n| n.ingredient.id == IngredientId::new(id) && n.starter_water == water)
        .map(|n| n.grams)
}

#[test]
fn twenty_loaves_of_900_g_buy_the_flour_inside_the_starter() {
    let dough = DoughGrams::from_formula(&bread(100), 20 * 900).unwrap();
    let today = shopping_list([&dough]);
    assert_eq!(grams(&today, FLOUR, false), Some(9_278));
    assert_eq!(grams(&today, STARTER, false), Some(1_856));

    let list = buying_list([&dough], &fed_with_flour());
    assert_eq!(grams(&list, FLOUR, false), Some(9_278 + 928));
    assert_eq!(grams(&list, WATER, false), grams(&today, WATER, false));
    assert_eq!(
        grams(&list, STARTER, false),
        None,
        "the starter is bought as flour and water"
    );
    assert_eq!(grams(&list, STARTER, true), Some(928));
    let flour_line = list
        .iter()
        .find(|n| n.ingredient.id == IngredientId::new(FLOUR))
        .unwrap();
    assert_eq!(flour_line.starters, vec![(starter(100), 1_856, 928)]);
    assert_eq!(flour_line.parts, vec![(0, 9_278 + 928)]);
    assert_eq!(
        list.iter().map(|n| n.grams).sum::<u64>(),
        20 * 900,
        "the list still adds up to the dough"
    );
}

#[test]
fn a_stiff_starter_brings_more_flour() {
    let dough = DoughGrams::from_formula(&bread(50), 20 * 900).unwrap();
    let list = buying_list([&dough], &fed_with_flour());
    assert_eq!(grams(&list, FLOUR, false), Some(9_278 + 1_237));
    assert_eq!(grams(&list, STARTER, true), Some(619));
}

#[test]
fn dough_loss_scales_the_starter_and_its_flour() {
    let loss = DoughLoss::from_thousandths(1_500).unwrap();
    let dough = DoughGrams::from_formula(&bread(100), loss.with_loss(20 * 900)).unwrap();
    assert_eq!(dough.total(), 18_270);
    let today = shopping_list([&dough]);
    assert_eq!(grams(&today, FLOUR, false), Some(9_418));
    assert_eq!(grams(&today, STARTER, false), Some(1_883));

    let list = buying_list([&dough], &fed_with_flour());
    assert_eq!(grams(&list, FLOUR, false), Some(9_418 + 942));
    assert_eq!(grams(&list, STARTER, true), Some(941));
}

#[test]
fn a_flour_only_the_starter_uses_gets_its_own_line() {
    let rye = ingredient(RYE, "Roggemeel", IngredientRole::Flour, None);
    let dough = DoughGrams::from_formula(&bread(100), 20 * 900).unwrap();
    let flours = HashMap::from([(IngredientId::new(STARTER), rye)]);
    let list = buying_list([&dough, &dough], &flours);
    assert_eq!(grams(&list, RYE, false), Some(2 * 928));
    assert_eq!(grams(&list, FLOUR, false), Some(2 * 9_278));
    let rye_line = list
        .iter()
        .find(|n| n.ingredient.id == IngredientId::new(RYE))
        .unwrap();
    assert_eq!(rye_line.parts, vec![(0, 928), (1, 928)]);
    assert_eq!(rye_line.starters, vec![(starter(100), 2 * 1_856, 2 * 928)]);
    let names: Vec<&str> = list.iter().map(|n| n.ingredient.name.as_str()).collect();
    assert_eq!(
        names,
        ["Roggemeel", "Tarwebloem", "Water", "Zeezout", "Desem"]
    );
}

#[test]
fn without_a_flour_every_number_is_as_today() {
    for hydration in [0, 50, 100, 250] {
        let dough = DoughGrams::from_formula(&bread(hydration), 20 * 900).unwrap();
        assert_eq!(
            buying_list([&dough], &StarterFlours::new()),
            shopping_list([&dough])
        );
        let other = HashMap::from([(IngredientId::new(99), flour())]);
        assert_eq!(buying_list([&dough], &other), shopping_list([&dough]));
    }
}

proptest! {
    #[test]
    fn flour_and_water_of_the_split_add_up_to_the_starter(
        hydration in 0u32..=500_000,
        pieces in 1u64..200,
        dough_g in 1u64..2_000,
        starter_pct in 1u32..60,
    ) {
        let mut formula = bread(0);
        formula.lines[3] = Line {
            pct: Pct::from_thousandths(starter_pct * 1000),
            part: Part::Ingredient(IngredientRef {
                hydration: Some(Pct::from_thousandths(hydration)),
                ..starter(0)
            }),
        };
        let dough = DoughGrams::from_formula(&formula, pieces * dough_g).unwrap();
        let today = shopping_list([&dough]);
        let list = buying_list([&dough], &fed_with_flour());
        let starter_g = grams(&today, STARTER, false).unwrap();
        let added = grams(&list, FLOUR, false).unwrap() - grams(&today, FLOUR, false).unwrap();
        let water = grams(&list, STARTER, true).unwrap_or(0);
        prop_assert_eq!(added + water, starter_g);
        let flour_line = list.iter().find(|n| n.ingredient.id == IngredientId::new(FLOUR)).unwrap();
        prop_assert_eq!(&flour_line.starters, &vec![(formula_starter(&formula), starter_g, added)]);
        prop_assert_eq!(list.iter().map(|n| n.grams).sum::<u64>(), pieces * dough_g);
        for need in &list {
            prop_assert_eq!(need.parts.iter().map(|(_, g)| g).sum::<u64>(), need.grams);
        }
    }
}

fn formula_starter(formula: &Formula) -> IngredientRef {
    match &formula.lines[3].part {
        Part::Ingredient(i) => i.clone(),
        Part::Sub(_) => unreachable!(),
    }
}

fn per_kg(cents: i64) -> UnitPrice {
    UnitPrice::per_kg(Money::from_cents(cents))
}

fn fallbacks(hydration: u32) -> Fallbacks {
    let mut fallbacks = Fallbacks::default();
    fallbacks.water.insert(IngredientId::new(WATER));
    fallbacks.starters.insert(
        IngredientId::new(STARTER),
        (
            IngredientId::new(FLOUR),
            Pct::from_thousandths(hydration * 1000),
        ),
    );
    fallbacks
}

fn priced(entered: &[(i64, UnitPrice)], fallbacks: &Fallbacks) -> Prices {
    let mut prices: Prices = entered
        .iter()
        .map(|&(id, price)| (IngredientId::new(id), price))
        .collect();
    fallbacks.fill(&mut prices);
    prices
}

#[test]
fn a_starter_fed_with_a_flour_is_priced_from_it() {
    let dough = DoughGrams::from_formula(&bread(100), 20 * 900).unwrap();
    // €1.00 per kg of flour: 928 g of flour in 1,856 g of starter is 92.8 cents.
    let prices = priced(&[(FLOUR, per_kg(100)), (SALT, per_kg(50))], &fallbacks(100));
    let starter_price = prices[&IngredientId::new(STARTER)];
    assert_eq!(
        starter_price.source(),
        PriceSource::Flour(IngredientId::new(FLOUR))
    );
    assert_eq!(starter_price.per_kg_cents(), Money::from_cents(50));
    assert_eq!(starter_price.cost(1_856).get(), 92_800);
    assert_eq!(prices[&IngredientId::new(WATER)], UnitPrice::water());
    let cost = DoughCost::new(&dough, &prices);
    assert_eq!(cost.missing().count(), 0);
    // Flour 9,278 g at €1.00 + salt 186 g at €0.50 + starter as 928 g flour.
    assert_eq!(cost.total().unwrap().get(), 927_800 + 9_300 + 92_800);

    let stiff = priced(&[(FLOUR, per_kg(100))], &fallbacks(50));
    // 1,856 g at 50%: two thirds flour, 1,237.33 g.
    assert_eq!(
        stiff[&IngredientId::new(STARTER)].cost(1_856).get(),
        123_733
    );
}

#[test]
fn a_starter_whose_flour_has_no_price_stays_unknown() {
    let dough = DoughGrams::from_formula(&bread(100), 20 * 900).unwrap();
    let prices = priced(&[(SALT, per_kg(50))], &fallbacks(100));
    let cost = DoughCost::new(&dough, &prices);
    let missing: Vec<i64> = cost.missing().map(|i| i.id.get()).collect();
    assert_eq!(missing, [FLOUR, STARTER]);
    assert_eq!(cost.total(), None);
}

#[test]
fn water_costs_nothing_unless_it_has_a_price_and_nothing_else_is_hidden() {
    let dough = DoughGrams::from_formula(&bread(100), 20 * 900).unwrap();
    let prices = priced(&[(FLOUR, per_kg(100))], &fallbacks(100));
    assert_eq!(
        prices[&IngredientId::new(WATER)].source(),
        PriceSource::Water
    );
    let cost = DoughCost::new(&dough, &prices);
    let missing: Vec<i64> = cost.missing().map(|i| i.id.get()).collect();
    assert_eq!(
        missing,
        [SALT],
        "salt without a price still makes the cost unknown"
    );

    let own = priced(&[(WATER, per_kg(1))], &fallbacks(100));
    assert_eq!(own[&IngredientId::new(WATER)], per_kg(1));
}

#[test]
fn an_entered_price_always_wins_so_known_costs_never_change() {
    let dough = DoughGrams::from_formula(&bread(100), 20 * 900).unwrap();
    let entered = [
        (FLOUR, per_kg(100)),
        (WATER, per_kg(1)),
        (SALT, per_kg(50)),
        (STARTER, per_kg(300)),
    ];
    let before = DoughCost::new(&dough, &priced(&entered, &Fallbacks::default()));
    let after = DoughCost::new(&dough, &priced(&entered, &fallbacks(100)));
    assert_eq!(before, after);
    assert!(before.total().is_some());
}

proptest! {
    #[test]
    fn a_starter_costs_its_flour_share_to_the_millicent(
        hydration in 0u32..=5_000,
        cents in 0i64..100_000,
        weight in 1u32..1_000_000,
        grams in 0u64..100_000,
    ) {
        let flour_price = UnitPrice::new(Money::from_cents(cents), weight).unwrap();
        let h = Pct::from_thousandths(hydration * 100);
        let Some(price) = flour_price.for_starter(IngredientId::new(FLOUR), h) else {
            return Ok(());
        };
        let exact = i128::from(grams) * i128::from(cents) * 1000 * 100_000;
        let denominator = i128::from(weight) * (100_000 + i128::from(h.thousandths()));
        let expected = (2 * exact + denominator).div_euclid(2 * denominator);
        prop_assert_eq!(price.cost(grams).get(), expected);
    }
}

#[test]
fn a_starter_without_water_has_no_water_line() {
    let dough = DoughGrams::from_formula(&bread(0), 20 * 900).unwrap();
    let list = buying_list([&dough], &fed_with_flour());
    assert_eq!(grams(&list, STARTER, true), None);
    assert_eq!(grams(&list, FLOUR, false), Some(9_278 + 1_856));
    assert_eq!(list.iter().map(|n| n.grams).sum::<u64>(), 20 * 900);
}

fn price_row(id: i64, ingredient: i64, cents: i64, valid_from: jiff::civil::Date) -> Price {
    Price {
        id,
        ingredient_id: IngredientId::new(ingredient),
        price: per_kg(cents),
        valid_from,
        created_at: jiff::Timestamp::UNIX_EPOCH,
    }
}

#[test]
fn a_flour_price_change_moves_the_cost_history_of_a_fed_starter() {
    use jiff::civil::date;

    let version = RecipeVersionId::new(1);
    let formula = Formula {
        lines: vec![
            line(
                ingredient(SALT, "Zeezout", IngredientRole::Other, None),
                100,
            ),
            line(starter(100), 100),
        ],
    };
    let mut prices = HashMap::from([
        (
            IngredientId::new(SALT),
            vec![price_row(1, SALT, 100, date(2026, 1, 1))],
        ),
        (
            IngredientId::new(FLOUR),
            vec![
                price_row(3, FLOUR, 200, date(2026, 6, 1)),
                price_row(2, FLOUR, 100, date(2026, 1, 1)),
            ],
        ),
    ]);
    let timeline = |prices: HashMap<IngredientId, Vec<Price>>| CostTimeline {
        dough_g_per_piece: 1000,
        uses: vec![VersionUse {
            version_id: version,
            version: 1,
            from: None,
            approximate: false,
        }],
        formulas: HashMap::from([(version, formula.clone())]),
        prices,
        fallbacks: fallbacks(100),
    };
    // 500 g salt at €1,00 and 500 g starter: 250 g flour at €1,00, then at €2,00.
    let fed = timeline(prices.clone());
    assert_eq!(fed.cost_on(date(2026, 5, 31)), Some(Money::from_cents(75)));
    assert_eq!(fed.cost_on(date(2026, 6, 1)), Some(Money::from_cents(100)));
    let events = fed.events(date(2026, 2, 1), date(2026, 12, 31));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].date, date(2026, 6, 1));
    match &events[0].changes[..] {
        [
            CostChange::Price {
                ingredient,
                old,
                new,
            },
        ] => {
            assert_eq!(ingredient.id, IngredientId::new(STARTER));
            assert_eq!(
                old.map(UnitPrice::per_kg_cents),
                Some(Money::from_cents(50))
            );
            assert_eq!(new.per_kg_cents(), Money::from_cents(100));
            assert_eq!(new.source(), PriceSource::Flour(IngredientId::new(FLOUR)));
        }
        other => panic!("{other:?}"),
    }

    prices.insert(
        IngredientId::new(STARTER),
        vec![price_row(4, STARTER, 300, date(2026, 1, 1))],
    );
    let own = timeline(prices);
    assert_eq!(own.cost_on(date(2026, 6, 1)), Some(Money::from_cents(200)));
    assert!(own.events(date(2026, 2, 1), date(2026, 12, 31)).is_empty());
}

#[test]
fn an_odd_hydration_still_prices_a_starter() {
    // 83.333% on €20 per 25 kg: 8,000 cents per 183,333 g of starter.
    let sack = UnitPrice::new(Money::from_cents(2_000), 25_000).unwrap();
    let price = sack
        .for_starter(IngredientId::new(FLOUR), Pct::from_thousandths(83_333))
        .unwrap();
    assert_eq!(
        (price.price(), price.weight_g()),
        (Money::from_cents(8_000), 183_333)
    );
    let free = UnitPrice::new(Money::from_cents(0), 25_000).unwrap();
    assert_eq!(
        free.for_starter(IngredientId::new(FLOUR), Pct::from_thousandths(83_333))
            .unwrap()
            .cost(1_000),
        recipes::cost::MilliCents::ZERO
    );
}
