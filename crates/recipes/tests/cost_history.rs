#![forbid(unsafe_code)]
//! Cost history per product (F16a, ADR 0059).

use std::collections::{BTreeSet, HashMap};

use domain::{IngredientId, Money, ProductId, RecipeId, RecipeVersionId};
use jiff::civil::{Date, date};
use jiff::{Timestamp, tz::TimeZone};
use proptest::prelude::*;
use recipes::cost::{PieceCost, Prices, UnitPrice};
use recipes::history::{self, CostChange, CostTimeline, VersionUse};
use recipes::prices::{self, NewPrice, Price};
use recipes::{
    DraftInput, Formula, IngredientInput, IngredientRef, IngredientRole, Line, LineInput, LinePart,
    Part, Pct, RecipeInput, RecipeKind, SubRecipe, ingredients, recipes as store,
};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::FakeClock;

fn cents(c: i64) -> Money {
    Money::from_cents(c)
}

fn day(offset: i64) -> Date {
    date(2026, 1, 1)
        .checked_add(jiff::Span::new().days(offset))
        .unwrap()
}

/// Noon in Amsterdam on `d`.
fn noon(d: Date) -> Timestamp {
    d.at(12, 0, 0, 0)
        .to_zoned(TimeZone::get("Europe/Amsterdam").unwrap())
        .unwrap()
        .timestamp()
}

fn leaf(id: i64, thousandths: u32) -> Line {
    Line {
        pct: Pct::from_thousandths(thousandths),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(id),
            name: format!("ingredient {id}"),
            role: IngredientRole::Other,
            hydration: None,
        }),
    }
}

fn formula_strategy() -> impl Strategy<Value = Formula> {
    (
        prop::collection::vec((1_i64..6, 1_u32..200_000), 1..5),
        prop::option::of((
            prop::collection::vec((1_i64..7, 1_u32..100_000), 1..3),
            1_u32..50_000,
        )),
    )
        .prop_map(|(lines, sub)| {
            let mut lines: Vec<Line> = lines.into_iter().map(|(id, p)| leaf(id, p)).collect();
            if let Some((sub_lines, p)) = sub {
                lines.push(Line {
                    pct: Pct::from_thousandths(p),
                    part: Part::Sub(SubRecipe {
                        version_id: RecipeVersionId::new(10),
                        recipe_id: RecipeId::new(10),
                        name: "Levain".to_owned(),
                        version: 1,
                        kind: RecipeKind::Preferment,
                        formula: Formula {
                            lines: sub_lines.into_iter().map(|(id, p)| leaf(id, p)).collect(),
                        },
                    }),
                });
            }
            Formula { lines }
        })
}

/// The day version 2 is put in use, and the day version 1 is put back.
type Switches = (Option<i64>, Option<i64>);

fn switches_strategy() -> impl Strategy<Value = Switches> {
    (prop::option::of(0_i64..40), prop::option::of(1_i64..20))
        .prop_map(|(to_v2, gap)| (to_v2, to_v2.zip(gap).map(|(d, g)| d + g)))
}

/// (ingredient, cents per kg, day) in the order entered.
fn rows_strategy() -> impl Strategy<Value = Vec<(i64, i64, i64)>> {
    prop::collection::vec((1_i64..7, 0_i64..3_000, 0_i64..40), 0..25)
}

fn timeline(
    v1: Formula,
    v2: Formula,
    (switch, back): Switches,
    rows: &[(i64, i64, i64)],
    dough_g: u32,
) -> CostTimeline {
    let mut uses = vec![VersionUse {
        version_id: RecipeVersionId::new(1),
        version: 1,
        from: None,
    }];
    for (offset, id) in [(switch, 2), (back, 1)] {
        if let Some(offset) = offset {
            uses.push(VersionUse {
                version_id: RecipeVersionId::new(id),
                version: i32::try_from(id).unwrap(),
                from: Some(noon(day(offset))),
            });
        }
    }
    let mut prices: HashMap<IngredientId, Vec<Price>> = HashMap::new();
    for (index, &(ingredient, c, offset)) in rows.iter().enumerate() {
        prices
            .entry(IngredientId::new(ingredient))
            .or_default()
            .push(Price {
                id: i64::try_from(index).unwrap(),
                ingredient_id: IngredientId::new(ingredient),
                price: UnitPrice::per_kg(cents(c)),
                valid_from: day(offset),
                created_at: Timestamp::UNIX_EPOCH,
            });
    }
    for history in prices.values_mut() {
        history.sort_by(|a, b| b.valid_from.cmp(&a.valid_from).then(b.id.cmp(&a.id)));
    }
    CostTimeline {
        dough_g_per_piece: dough_g,
        uses,
        formulas: HashMap::from([(RecipeVersionId::new(1), v1), (RecipeVersionId::new(2), v2)]),
        prices,
    }
}

/// The prices on `d` worked out without the timeline: per ingredient the latest row on or
/// before it, of several on one day the one entered last.
fn reference_prices(rows: &[(i64, i64, i64)], d: Date) -> Prices {
    let mut best: HashMap<i64, (Date, usize, i64)> = HashMap::new();
    for (index, &(ingredient, c, offset)) in rows.iter().enumerate() {
        let from = day(offset);
        if from <= d
            && best
                .get(&ingredient)
                .is_none_or(|&(f, i, _)| (from, index) > (f, i))
        {
            best.insert(ingredient, (from, index, c));
        }
    }
    best.into_iter()
        .map(|(id, (_, _, c))| (IngredientId::new(id), UnitPrice::per_kg(cents(c))))
        .collect()
}

fn reference_version((switch, back): Switches, d: Date) -> i64 {
    let since = |offset: Option<i64>| offset.is_some_and(|o| day(o) <= d);
    if since(switch) && !since(back) { 2 } else { 1 }
}

fn leaf_ids(formula: &Formula, out: &mut BTreeSet<IngredientId>) {
    for line in &formula.lines {
        match &line.part {
            Part::Ingredient(ingredient) => {
                out.insert(ingredient.id);
            }
            Part::Sub(sub) => leaf_ids(&sub.formula, out),
        }
    }
}

proptest! {
    #[test]
    fn events_are_exactly_the_days_the_standard_cost_changes(
        v1 in formula_strategy(),
        v2 in formula_strategy(),
        switches in switches_strategy(),
        rows in rows_strategy(),
        dough_g in 1_u32..2_000,
        from in 0_i64..20,
        to in 20_i64..45,
    ) {
        let t = timeline(v1.clone(), v2.clone(), switches, &rows, dough_g);
        let events = t.events(day(from), day(to));
        let formula = |d| if reference_version(switches, d) == 2 { &v2 } else { &v1 };
        let cost = |d| {
            PieceCost::new(formula(d), dough_g, &reference_prices(&rows, d)).ok()?.per_piece()
        };
        for event in &events {
            let before = event.date.yesterday().unwrap();
            prop_assert_eq!(event.before, cost(before));
            prop_assert_eq!(event.after, cost(event.date));
            prop_assert_eq!(t.cost_on(event.date), cost(event.date));
            prop_assert_ne!(event.before, event.after);
            prop_assert_eq!(
                event.difference(),
                event.before.zip(event.after).map(|(b, a)| cents(a.cents() - b.cents()))
            );

            let (old, new) = (reference_prices(&rows, before), reference_prices(&rows, event.date));
            let mut used = BTreeSet::new();
            leaf_ids(formula(before), &mut used);
            leaf_ids(formula(event.date), &mut used);
            let expected: BTreeSet<IngredientId> = used
                .into_iter()
                .filter(|id| new.contains_key(id) && old.get(id) != new.get(id))
                .collect();
            let mut listed = BTreeSet::new();
            let mut versions = Vec::new();
            for change in &event.changes {
                match change {
                    CostChange::Price { ingredient, old: was, new: now } => {
                        prop_assert_eq!(*was, old.get(&ingredient.id).copied());
                        prop_assert_eq!(Some(now), new.get(&ingredient.id));
                        prop_assert!(listed.insert(ingredient.id), "each ingredient once");
                    }
                    CostChange::Version { version, .. } => versions.push(i64::from(*version)),
                }
            }
            prop_assert_eq!(listed, expected);
            let switched = reference_version(switches, before) != reference_version(switches, event.date);
            let expected_versions = if switched {
                vec![reference_version(switches, event.date)]
            } else {
                Vec::new()
            };
            prop_assert_eq!(versions, expected_versions);
        }
        let days: Vec<Date> = events.iter().map(|e| e.date).collect();
        let mut expected = Vec::new();
        for offset in from..=to {
            let d = day(offset);
            if cost(d.yesterday().unwrap()) != cost(d) {
                expected.push(d);
            }
        }
        prop_assert_eq!(days, expected);
    }
}

#[test]
fn a_change_lists_the_old_and_new_price_and_the_version() {
    let v1 = Formula {
        lines: vec![leaf(1, 100_000), leaf(2, 2_000)],
    };
    let v2 = Formula {
        lines: vec![leaf(1, 100_000), leaf(2, 3_000)],
    };
    let rows = [
        (1, 85, 0),
        (2, 120, 0),
        (1, 92, 5),
        (2, 120, 5),
        (3, 999, 5),
    ];
    let t = timeline(v1, v2, (Some(5), None), &rows, 900);
    let events = t.events(day(0), day(10));
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].before, None);
    assert_eq!(events[0].difference(), None);
    assert_eq!(events[1].date, day(5));
    let [
        CostChange::Version { version: 2, .. },
        CostChange::Price {
            ingredient,
            old,
            new,
        },
    ] = events[1].changes.as_slice()
    else {
        panic!("{:?}", events[1].changes);
    };
    assert_eq!(ingredient.id, IngredientId::new(1));
    assert_eq!(*old, Some(UnitPrice::per_kg(cents(85))));
    assert_eq!(*new, UnitPrice::per_kg(cents(92)));
    assert!(events[1].difference().unwrap() > Money::ZERO);
}

#[test]
fn a_change_on_the_first_day_compares_with_the_day_before() {
    let f = Formula {
        lines: vec![leaf(1, 100_000)],
    };
    let t = timeline(
        f.clone(),
        f,
        (None, None),
        &[(1, 100, 0), (1, 200, 3)],
        1000,
    );
    let events = t.events(day(3), day(3));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].before, Some(cents(100)));
    assert_eq!(events[0].after, Some(cents(200)));
    assert!(t.events(day(4), day(2)).is_empty(), "an empty period");
}

fn clock(at: &str) -> FakeClock {
    FakeClock::new(at.parse().unwrap())
}

async fn ingredient(conn: &mut PgConnection, name: &str, role: IngredientRole) -> IngredientId {
    ingredients::create(
        conn,
        &IngredientInput {
            name: name.to_owned(),
            label_name: String::new(),
            role,
            hydration: None,
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        },
    )
    .await
    .unwrap()
    .id
}

async fn price(conn: &mut PgConnection, id: IngredientId, c: i64, from: Date) {
    prices::add(
        conn,
        &clock("2026-11-30T10:00:00Z"),
        &NewPrice {
            ingredient_id: id,
            price: UnitPrice::per_kg(cents(c)),
            valid_from: from,
            by: None,
        },
    )
    .await
    .unwrap();
}

async fn product(conn: &mut PgConnection, name: &str, dough_g: i32) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece)
        VALUES ($1, 650, 9, 800, $2) RETURNING id",
    )
    .bind(name)
    .bind(dough_g)
    .fetch_one(conn)
    .await
    .unwrap();
    ProductId::new(id)
}

async fn save(conn: &mut PgConnection, version: RecipeVersionId, lines: &[(IngredientId, u32)]) {
    store::save_draft(
        conn,
        version,
        &DraftInput {
            lines: lines
                .iter()
                .map(|&(id, pct)| LineInput {
                    pct: Pct::from_thousandths(pct * 1000),
                    part: LinePart::Ingredient(id),
                })
                .collect(),
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
}

struct Kitchen {
    flour: IngredientId,
    water: IngredientId,
    salt: IngredientId,
    recipe: RecipeId,
    v1: RecipeVersionId,
    bread: ProductId,
}

async fn kitchen(conn: &mut PgConnection) -> Kitchen {
    let flour = ingredient(conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(conn, "Water", IngredientRole::Water).await;
    let salt = ingredient(conn, "Zeezout", IngredientRole::Other).await;
    let (recipe, v1) = store::create(
        conn,
        &RecipeInput {
            name: "Wit".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    save(conn, v1.id, &[(flour, 100), (water, 70), (salt, 2)]).await;
    let bread = product(conn, "Wit", 900).await;
    store::link_product(conn, recipe.id, bread).await.unwrap();
    Kitchen {
        flour,
        water,
        salt,
        recipe: recipe.id,
        v1: v1.id,
        bread,
    }
}

async fn standard(conn: &mut PgConnection, version: RecipeVersionId, on: Date) -> Option<Money> {
    let formula = store::formula(conn, version).await.unwrap();
    let prices = prices::prices_on(conn, on).await.unwrap();
    PieceCost::new(&formula, 900, &prices).unwrap().per_piece()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn price_changes_and_a_version_switch_give_events_in_order(
    mut conn: PoolConnection<Postgres>,
) {
    let k = kitchen(&mut conn).await;
    let seeds = ingredient(&mut conn, "Zonnebloempitten", IngredientRole::Other).await;
    price(&mut conn, k.flour, 95, date(2026, 1, 1)).await;
    price(&mut conn, k.water, 0, date(2026, 1, 1)).await;
    price(&mut conn, k.salt, 120, date(2026, 1, 1)).await;
    price(&mut conn, k.flour, 110, date(2026, 3, 3)).await;
    // The same price again, and a price of an ingredient the bread does not use.
    price(&mut conn, k.water, 0, date(2026, 4, 1)).await;
    price(&mut conn, seeds, 800, date(2026, 5, 1)).await;
    store::freeze(&mut conn, k.recipe, k.v1, &clock("2026-02-01T10:00:00Z"))
        .await
        .unwrap();
    let v2 = store::new_version(&mut conn, k.recipe).await.unwrap().id;
    save(
        &mut conn,
        v2,
        &[(k.flour, 100), (k.water, 70), (k.salt, 2), (seeds, 10)],
    )
    .await;
    // 23:30 UTC on 9 June is 01:30 on 10 June in Amsterdam.
    store::set_current(&mut conn, k.recipe, v2, &clock("2026-06-09T23:30:00Z"))
        .await
        .unwrap();
    store::set_current(&mut conn, k.recipe, v2, &clock("2026-07-01T10:00:00Z"))
        .await
        .unwrap();

    let events = history::cost_history(&mut conn, k.bread, date(2025, 11, 30), date(2026, 11, 30))
        .await
        .unwrap();
    let days: Vec<Date> = events.iter().map(|e| e.date).collect();
    assert_eq!(
        days,
        [date(2026, 1, 1), date(2026, 3, 3), date(2026, 6, 10)]
    );

    assert_eq!(events[0].before, None);
    assert_eq!(events[0].changes.len(), 3);
    for event in &events[..2] {
        let before = event.date.yesterday().unwrap();
        assert_eq!(event.before, standard(&mut conn, k.v1, before).await);
        assert_eq!(event.after, standard(&mut conn, k.v1, event.date).await);
    }
    assert_eq!(
        events[1].changes,
        [CostChange::Price {
            ingredient: IngredientRef {
                id: k.flour,
                name: "Tarwebloem".to_owned(),
                role: IngredientRole::Flour,
                hydration: None,
            },
            old: Some(UnitPrice::per_kg(cents(95))),
            new: UnitPrice::per_kg(cents(110)),
        }]
    );
    let switch = &events[2];
    assert_eq!(
        switch.changes,
        [CostChange::Version {
            version_id: v2,
            version: 2,
        }]
    );
    assert_eq!(
        switch.before,
        standard(&mut conn, k.v1, date(2026, 6, 9)).await
    );
    let today = prices::standard_costs(&mut conn, &[k.bread], date(2026, 6, 10))
        .await
        .unwrap();
    assert_eq!(switch.after, today[0].per_piece(), "the version in use now");
    assert!(switch.difference().unwrap() > Money::ZERO);

    let uses = history::version_uses(&mut conn, k.recipe).await.unwrap();
    assert_eq!(
        uses.len(),
        2,
        "taking the version in use again records nothing"
    );
    assert_eq!(uses[0].from, None, "in use since the recipe was made");
    assert_eq!(uses[1].from_date(), Some(date(2026, 6, 10)));

    let later = history::cost_history(&mut conn, k.bread, date(2026, 6, 11), date(2026, 11, 30))
        .await
        .unwrap();
    assert!(later.is_empty(), "the period bounds the events");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_ingredient_without_a_price_keeps_the_cost_unknown(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    price(&mut conn, k.flour, 95, date(2026, 1, 1)).await;
    price(&mut conn, k.water, 0, date(2026, 2, 1)).await;
    let period = (date(2026, 1, 1), date(2026, 11, 30));
    assert!(
        history::cost_history(&mut conn, k.bread, period.0, period.1)
            .await
            .unwrap()
            .is_empty(),
        "unknown before and after is no change"
    );
    price(&mut conn, k.salt, 120, date(2026, 3, 1)).await;
    let events = history::cost_history(&mut conn, k.bread, period.0, period.1)
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].date, date(2026, 3, 1));
    assert_eq!(events[0].before, None);
    assert_eq!(
        events[0].after,
        standard(&mut conn, k.v1, date(2026, 3, 1)).await
    );
    assert_eq!(events[0].difference(), None);

    let loaf = product(&mut conn, "Zonder recept", 500).await;
    assert!(
        history::cost_history(&mut conn, loaf, period.0, period.1)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn version_use_is_history(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let only = history::version_uses(&mut conn, k.recipe).await.unwrap();
    assert_eq!(
        only.len(),
        1,
        "before a switch: the current version, from the start"
    );
    assert_eq!((only[0].version_id, only[0].from), (k.v1, None));
    let other = store::create(
        &mut conn,
        &RecipeInput {
            name: "Rogge".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap()
    .1;
    let wrong = store::set_current(
        &mut conn,
        k.recipe,
        other.id,
        &clock("2026-06-01T10:00:00Z"),
    )
    .await;
    assert!(matches!(wrong, Err(recipes::Error::NotFound)), "{wrong:?}");
    assert_eq!(
        history::version_uses(&mut conn, k.recipe).await.unwrap(),
        only
    );

    store::freeze(&mut conn, k.recipe, k.v1, &clock("2026-06-01T10:00:00Z"))
        .await
        .unwrap();
    let v2 = store::new_version(&mut conn, k.recipe).await.unwrap().id;
    for (version, at) in [(v2, "2026-06-02T10:00:00Z"), (k.v1, "2026-06-03T10:00:00Z")] {
        store::set_current(&mut conn, k.recipe, version, &clock(at))
            .await
            .unwrap();
    }
    let uses = history::version_uses(&mut conn, k.recipe).await.unwrap();
    let seen: Vec<_> = uses.iter().map(|u| (u.version, u.from_date())).collect();
    assert_eq!(
        seen,
        [
            (1, None),
            (2, Some(date(2026, 6, 2))),
            (1, Some(date(2026, 6, 3))),
        ],
        "a switch back is kept"
    );
    let refused = sqlx::query("UPDATE recipe_version_use SET in_use_from = now()")
        .execute(&mut *conn)
        .await;
    assert!(refused.is_err());
}
