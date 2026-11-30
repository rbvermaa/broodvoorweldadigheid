#![forbid(unsafe_code)]
//! Margin per product and cost by ingredient group (F16a, ADR 0059).

use std::collections::BTreeSet;

use catalog::company::{self, MarginThreshold};
use catalog::products;
use domain::{IngredientId, Money, ProductId, VatRate};
use jiff::civil::date;
use proptest::prelude::*;
use recipes::cost::{PieceCost, Prices, UnitPrice};
use recipes::margin::{self, Health, Margin};
use recipes::prices::{self, NewPrice};
use recipes::{
    DraftInput, Formula, IngredientInput, IngredientRef, IngredientRole, Line, LineInput, LinePart,
    Part, Pct, RecipeInput, RecipeKind, ingredients, recipes as store,
};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::FakeClock;

fn cents(c: i64) -> Money {
    Money::from_cents(c)
}

fn threshold(pct: i64) -> MarginThreshold {
    MarginThreshold::new(pct).unwrap()
}

fn rate() -> impl Strategy<Value = VatRate> {
    prop_oneof![Just(VatRate::Nine), Just(VatRate::TwentyOne)]
}

#[test]
fn health_boundaries_at_the_threshold() {
    for rate in VatRate::ALL {
        // €1,00 excluding BTW.
        let price = cents(100 + rate.percent());
        let health = |cost: Option<i64>| Margin::new(price, rate, cost.map(cents), threshold(40));
        assert_eq!(health(Some(60)).price_excl, cents(100));
        assert_eq!(health(Some(60)).health(), Health::Healthy, "exactly 40%");
        assert_eq!(health(Some(60)).tenths_pct(), Some(400));
        assert_eq!(health(Some(61)).health(), Health::Thin);
        assert_eq!(health(Some(100)).health(), Health::Thin, "exactly 0");
        assert_eq!(health(Some(100)).amount(), Some(Money::ZERO));
        assert_eq!(health(Some(101)).health(), Health::Negative);
        assert_eq!(health(Some(101)).tenths_pct(), Some(-10));
        assert_eq!(health(None).health(), Health::Unknown);
        assert_eq!(health(None).amount(), None);
        assert_eq!(health(None).tenths_pct(), None);
    }
    let free = |cost| Margin::new(Money::ZERO, VatRate::Nine, Some(cents(cost)), threshold(0));
    assert_eq!(
        free(0).health(),
        Health::Thin,
        "nothing earned on a free product"
    );
    assert_eq!(free(0).tenths_pct(), None);
    assert_eq!(free(1).health(), Health::Negative);
    let all = Margin::new(cents(109), VatRate::Nine, Some(Money::ZERO), threshold(100));
    assert_eq!(all.health(), Health::Healthy, "100% needs a cost of 0");
}

#[test]
fn the_percentage_rounds_half_up_to_a_tenth() {
    // €6,50 at 9% is €5,96 excluding BTW; (5,96 − 3,21) ÷ 5,96 = 46,14…%.
    let m = Margin::new(cents(650), VatRate::Nine, Some(cents(321)), threshold(40));
    assert_eq!(m.price_excl, cents(596));
    assert_eq!(m.amount(), Some(cents(275)));
    assert_eq!(m.tenths_pct(), Some(461));
    // 1 ÷ 8 = 12,5% exactly: 125 tenths; 1 ÷ 16 = 6,25% rounds up to 6,3%.
    let eighth = Margin::new(cents(9), VatRate::Nine, Some(cents(7)), threshold(40));
    assert_eq!(eighth.price_excl, cents(8));
    assert_eq!(eighth.tenths_pct(), Some(125));
    let sixteenth = Margin::new(cents(17), VatRate::Nine, Some(cents(15)), threshold(40));
    assert_eq!(sixteenth.price_excl, cents(16));
    assert_eq!(sixteenth.tenths_pct(), Some(63));
}

proptest! {
    #[test]
    fn margin_maths_for_every_rate(
        rate in rate(),
        price in 0_i64..10_000_000,
        cost in prop::option::of(0_i64..10_000_000),
        pct in 0_i64..=100,
    ) {
        let m = Margin::new(cents(price), rate, cost.map(cents), threshold(pct));
        let excl = rate.net_part(cents(price)).cents();
        prop_assert_eq!(m.price_excl.cents(), excl);
        prop_assert_eq!(m.amount(), cost.map(|c| cents(excl - c)));
        let Some(c) = cost else {
            prop_assert_eq!(m.health(), Health::Unknown);
            return Ok(());
        };
        let margin = excl - c;
        let expected = if margin < 0 {
            Health::Negative
        } else if excl > 0 && i128::from(margin) * 100 >= i128::from(pct) * i128::from(excl) {
            Health::Healthy
        } else {
            Health::Thin
        };
        prop_assert_eq!(m.health(), expected);
        if let Some(tenths) = m.tenths_pct() {
            // Within half a tenth of a percent of margin ÷ price.
            let exact = i128::from(margin) * 1000;
            let shown = i128::from(tenths) * i128::from(excl);
            prop_assert!(2 * (shown - exact) <= i128::from(excl));
            prop_assert!(2 * (exact - shown) < i128::from(excl));
        } else {
            prop_assert_eq!(excl, 0);
        }
    }
}

fn leaf(id: i64, thousandths: u32, role: IngredientRole) -> Line {
    Line {
        pct: Pct::from_thousandths(thousandths),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(id),
            name: format!("ingredient {id}"),
            role,
            hydration: None,
        }),
    }
}

fn roles() -> impl Strategy<Value = IngredientRole> {
    prop_oneof![
        Just(IngredientRole::Flour),
        Just(IngredientRole::Water),
        Just(IngredientRole::Starter),
        Just(IngredientRole::Other),
    ]
}

proptest! {
    #[test]
    fn the_groups_add_up_to_the_cost_per_piece(
        lines in prop::collection::vec((1_u32..200_000, roles(), 0_i64..3_000), 1..8),
        dough_g in 1_u32..2_000,
    ) {
        let formula = Formula {
            lines: lines
                .iter()
                .enumerate()
                .map(|(i, &(p, role, _))| leaf(i64::try_from(i).unwrap() + 1, p, role))
                .collect(),
        };
        let prices: Prices = lines
            .iter()
            .enumerate()
            .map(|(i, &(_, _, c))| {
                (IngredientId::new(i64::try_from(i).unwrap() + 1), UnitPrice::per_kg(cents(c)))
            })
            .collect();
        let cost = PieceCost::new(&formula, dough_g, &prices).unwrap();
        let groups = margin::breakdown(&cost).unwrap();
        let per_piece: i64 = groups.iter().map(|g| g.per_piece.cents()).sum();
        prop_assert_eq!(cents(per_piece), cost.per_piece().unwrap());
        let exact: i128 = groups.iter().map(|g| g.cost.get()).sum();
        prop_assert_eq!(exact, cost.dough.total().unwrap().get());
        let order: Vec<_> = groups.iter().map(|g| g.role).collect();
        let expected: Vec<_> = IngredientRole::ALL
            .into_iter()
            .filter(|r| lines.iter().any(|(_, role, _)| role == r))
            .collect();
        prop_assert_eq!(order, expected);
    }
}

#[test]
fn a_breakdown_needs_every_price() {
    let formula = Formula {
        lines: vec![
            leaf(1, 100_000, IngredientRole::Flour),
            leaf(2, 70_000, IngredientRole::Water),
        ],
    };
    let prices: Prices = [(IngredientId::new(1), UnitPrice::per_kg(cents(95)))].into();
    let cost = PieceCost::new(&formula, 900, &prices).unwrap();
    assert_eq!(margin::breakdown(&cost), None);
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

async fn product(conn: &mut PgConnection, name: &str, price: i64, vat: i16) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece)
        VALUES ($1, $2, $3, 800, 900) RETURNING id",
    )
    .bind(name)
    .bind(price)
    .bind(vat)
    .fetch_one(conn)
    .await
    .unwrap();
    ProductId::new(id)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn margins_use_the_standard_cost_and_the_company_threshold(
    mut conn: PoolConnection<Postgres>,
) {
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(&mut conn, "Water", IngredientRole::Water).await;
    let salt = ingredient(&mut conn, "Zeezout", IngredientRole::Other).await;
    let (recipe, v1) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Wit".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    store::save_draft(
        &mut conn,
        v1.id,
        &DraftInput {
            lines: [(flour, 100), (water, 70), (salt, 2)]
                .into_iter()
                .map(|(id, pct)| LineInput {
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
    let bread = product(&mut conn, "Wit", 650, 9).await;
    let cheap = product(&mut conn, "Goedkoop", 50, 21).await;
    let loose = product(&mut conn, "Zonder recept", 400, 9).await;
    for id in [bread, cheap] {
        store::link_product(&mut conn, recipe.id, id).await.unwrap();
    }
    let clock = FakeClock::new("2026-11-30T10:00:00Z".parse().unwrap());
    for (id, c) in [(flour, 95), (water, 0)] {
        prices::add(
            &mut conn,
            &clock,
            &NewPrice {
                ingredient_id: id,
                price: UnitPrice::per_kg(cents(c)),
                valid_from: date(2026, 1, 1),
                by: None,
            },
        )
        .await
        .unwrap();
    }
    let list = [
        products::get(&mut conn, bread).await.unwrap(),
        products::get(&mut conn, cheap).await.unwrap(),
        products::get(&mut conn, loose).await.unwrap(),
    ];
    let limit = company::margin_threshold(&mut conn).await.unwrap();
    let today = date(2026, 11, 30);
    let unknown = margin::margins(&mut conn, &list, today, limit)
        .await
        .unwrap();
    assert!(
        unknown.iter().all(|m| m.margin.health() == Health::Unknown),
        "no salt price"
    );

    prices::add(
        &mut conn,
        &clock,
        &NewPrice {
            ingredient_id: salt,
            price: UnitPrice::per_kg(cents(120)),
            valid_from: date(2026, 1, 1),
            by: None,
        },
    )
    .await
    .unwrap();
    let found = margin::margins(&mut conn, &list, today, limit)
        .await
        .unwrap();
    assert_eq!(found.len(), 3);
    let order: Vec<_> = found
        .iter()
        .map(|m| m.standard.product.product_id)
        .collect();
    assert_eq!(order, [bread, cheap, loose]);
    // 900 g of 172 parts: 523,3 g flour at €0,95 and 10,5 g salt at €1,20, about €0,51.
    let cost = found[0].standard.per_piece().unwrap();
    assert_eq!(cost, cents(51));
    assert_eq!(found[0].margin.price_excl, cents(596));
    assert_eq!(found[0].margin.amount(), Some(cents(596 - 51)));
    assert_eq!(found[0].margin.health(), Health::Healthy);
    assert_eq!(found[1].margin.price_excl, cents(41));
    assert_eq!(found[1].margin.health(), Health::Negative);
    assert_eq!(found[2].margin.health(), Health::Unknown, "no recipe");

    company::set_margin_threshold(&mut conn, threshold(95))
        .await
        .unwrap();
    let limit = company::margin_threshold(&mut conn).await.unwrap();
    let strict = margin::margins(&mut conn, &list[..1], today, limit)
        .await
        .unwrap();
    assert_eq!(strict[0].margin.health(), Health::Thin);

    let cost = found[0].standard.cost.as_ref().unwrap();
    let groups = margin::breakdown(cost).unwrap();
    let roles: Vec<_> = groups.iter().map(|g| g.role).collect();
    assert_eq!(
        roles,
        [
            IngredientRole::Flour,
            IngredientRole::Water,
            IngredientRole::Other
        ]
    );
    assert_eq!(groups[1].per_piece, Money::ZERO);
    assert_eq!(
        groups.iter().map(|g| g.per_piece.cents()).sum::<i64>(),
        cost.per_piece().unwrap().cents()
    );
}
