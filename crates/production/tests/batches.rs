//! Batches against the database (F14a): manual batches, copy and freeze, adjustments, lock, actuals.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use bakedays::{BakeDayProduct, ExtraInput, NewBakeDay, Purpose, days, extras, range};
use domain::{BakeDayId, IngredientId, PickupLocationId, ProductId, RecipeId, StaffUserId};
use orders::Orders;
use orders::audit::{self, Actor};
use production::Error;
use production::batches::{self, Actual, Adjustment, FlourFrom, LineRef, Status};
use recipes::method;
use recipes::recipes::{self as store};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Method, MethodKind, Pct,
    RecipeInput, RecipeKind, ingredient_totals, ingredients,
};
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;

const DE_PROEF: PickupLocationId = PickupLocationId::new(1);
const BAKER: Actor = Actor::Staff(StaffUserId::new(3));

fn clock() -> FakeClock {
    FakeClock::new("2026-12-01T10:00:00Z".parse().unwrap())
}

fn pct(percent: u32) -> Pct {
    Pct::from_thousandths(percent * 1000)
}

struct Kitchen {
    day: BakeDayId,
    bread: ProductId,
    recipe: RecipeId,
    version: domain::RecipeVersionId,
    flour: IngredientId,
    water: IngredientId,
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

async fn product(conn: &mut PgConnection, name: &str, dough_g: i32) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ($1, 450, 9, 800, $2, true) RETURNING id",
    )
    .bind(name)
    .bind(dough_g)
    .fetch_one(conn)
    .await
    .unwrap();
    ProductId::new(id)
}

/// Saturday 5 December 2026 with a bread (900 g dough) from a 100/75/2 recipe.
async fn kitchen(conn: &mut PgConnection) -> Kitchen {
    let day = days::create(
        conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, 5),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap()
    .id;
    let flour = ingredient(conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(conn, "Water", IngredientRole::Water).await;
    let salt = ingredient(conn, "Zeezout", IngredientRole::Other).await;
    let (recipe, version) = store::create(
        conn,
        &RecipeInput {
            name: "Desembrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    store::save_draft(
        conn,
        version.id,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: pct(100),
                    part: LinePart::Ingredient(flour),
                },
                LineInput {
                    pct: pct(75),
                    part: LinePart::Ingredient(water),
                },
                LineInput {
                    pct: pct(2),
                    part: LinePart::Ingredient(salt),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let bread = product(conn, "Desem wit", 900).await;
    store::link_product(conn, recipe.id, bread).await.unwrap();
    Kitchen {
        day,
        bread,
        recipe: recipe.id,
        version: version.id,
        flour,
        water,
    }
}

async fn extra(conn: &mut PgConnection, day: BakeDayId, product: ProductId, qty: u32) {
    range::set_product(
        conn,
        day,
        &BakeDayProduct {
            product_id: product,
            max_qty: None,
        },
    )
    .await
    .unwrap();
    extras::add(
        conn,
        day,
        product,
        &ExtraInput {
            qty,
            purpose: Purpose::Freezer,
            note: None,
        },
        &Orders::new(&clock()),
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_manual_batch_takes_any_quantity(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 40, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.dough_g(), 36_000);
    assert_eq!(batch.code.to_string(), "261205-1");
}

async fn two_sizes(conn: &mut PgConnection, k: &Kitchen) -> (ProductId, ProductId) {
    let small = product(conn, "Desem 700 g", 700).await;
    let large = product(conn, "Desem 1 kg", 1_000).await;
    for (id, pieces) in [(small, 3), (large, 2)] {
        store::link_product(conn, k.recipe, id).await.unwrap();
        extra(conn, k.day, id, pieces).await;
    }
    (small, large)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_f15_two_sizes_share_one_mix_and_leave_the_rest_to_plan(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (small, large) = two_sizes(&mut conn, &k).await;
    store::set_dough_loss(&mut conn, k.recipe, Some(loss(1_500)))
        .await
        .unwrap();
    let groups = batches::mix_groups(&mut conn, k.day).await.unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].version_id, k.version);
    assert_eq!(groups[0].recipe, "Desembrood");
    let sizes = |group: &batches::MixGroup| {
        group
            .products
            .iter()
            .map(|p| (p.product_id, p.pieces, p.dough_g_per_piece))
            .collect::<Vec<_>>()
    };
    assert_eq!(sizes(&groups[0]), [(large, 2, 1_000), (small, 3, 700)]);
    let id = batches::start_mix(
        &mut conn,
        k.day,
        &groups[0],
        &[(small, 2), (large, 1)],
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.code.to_string(), "261205-1");
    assert_eq!(batch.lines.len(), 3);
    assert_eq!(batch.outputs.len(), 2);
    assert_eq!(batch.net_dough_g(), 2_400);
    assert_eq!(batch.dough_g(), 2_436);
    assert!(
        store::version(&mut conn, k.recipe, k.version)
            .await
            .unwrap()
            .is_frozen()
    );

    let rest = batches::mix_groups(&mut conn, k.day).await.unwrap();
    assert_eq!(sizes(&rest[0]), [(large, 1, 1_000), (small, 1, 700)]);
    let late = FakeClock::new("2026-12-05T05:00:00Z".parse().unwrap());
    let needs = production::ingredient_needs(&mut conn, k.day, &late)
        .await
        .unwrap();
    assert_eq!(needs.doughs.len(), 2);
    assert_eq!(needs.doughs[0].batch, Some(batch.code));
    assert_eq!(needs.doughs[0].products.len(), 2);
    assert_eq!(needs.doughs[0].grams.total(), 2_436);
    assert_eq!(needs.doughs[1].batch, None);
    assert_eq!(needs.doughs[1].grams.total(), 1_726);
    assert_eq!(
        needs.ingredients.iter().map(|n| n.grams).sum::<u64>(),
        4_162
    );

    let second = batches::start_mix(
        &mut conn,
        k.day,
        &rest[0],
        &[(small, 0), (large, 1)],
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let batch = batches::get(&mut conn, second).await.unwrap();
    assert_eq!(batch.outputs.len(), 1);
    assert_eq!(batch.outputs[0].product_id, large);
    assert!(
        batches::mix_groups(&mut conn, k.day)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        batches::unbatched(&mut conn, k.day).await.unwrap(),
        [(small, "Desem 700 g".to_owned(), 1)]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_only_current_eligible_sizes_on_the_same_drop_can_share_a_batch(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (small, large) = two_sizes(&mut conn, &k).await;
    let other = days::create(
        &mut conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, 12),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap();
    extra(&mut conn, other.id, k.bread, 10).await;
    assert!(
        batches::mix_groups(&mut conn, other.id)
            .await
            .unwrap()
            .is_empty()
    );
    let no_weight = product(&mut conn, "Geen gewicht", 0).await;
    store::link_product(&mut conn, k.recipe, no_weight)
        .await
        .unwrap();
    extra(&mut conn, k.day, no_weight, 4).await;
    let unrelated = product(&mut conn, "Granola", 500).await;
    extra(&mut conn, k.day, unrelated, 5).await;
    let groups = batches::mix_groups(&mut conn, k.day).await.unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].products.len(), 2);
    for pieces in [
        vec![],
        vec![(small, 0), (large, 0)],
        vec![(small, 1), (small, 1)],
        vec![(small, batches::MAX_PIECES + 1), (large, 0)],
    ] {
        let refused =
            batches::start_mix(&mut conn, k.day, &groups[0], &pieces, BAKER, &clock()).await;
        assert!(
            matches!(refused, Err(Error::Invalid("pieces"))),
            "{refused:?}"
        );
    }
    for bad in [k.bread, no_weight, unrelated, ProductId::new(999_999)] {
        let refused = batches::start_mix(
            &mut conn,
            k.day,
            &groups[0],
            &[(small, 1), (bad, 1)],
            BAKER,
            &clock(),
        )
        .await;
        assert!(
            matches!(refused, Err(Error::Invalid("stale"))),
            "{refused:?}"
        );
    }
    let refused = batches::start_mix(
        &mut conn,
        k.day,
        &groups[0],
        &[(small, 1), (large, 3)],
        BAKER,
        &clock(),
    )
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("stale"))),
        "{refused:?}"
    );
    assert!(
        !store::version(&mut conn, k.recipe, k.version)
            .await
            .unwrap()
            .is_frozen()
    );
    store::freeze(&mut conn, k.recipe, k.version, &clock())
        .await
        .unwrap();
    let next = store::new_version(&mut conn, k.recipe).await.unwrap();
    store::set_current(&mut conn, &clock(), k.recipe, next.id, StaffUserId::new(1))
        .await
        .unwrap();
    let refused = batches::start_mix(
        &mut conn,
        k.day,
        &groups[0],
        &[(small, 1), (large, 1)],
        BAKER,
        &clock(),
    )
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("stale"))),
        "{refused:?}"
    );
    assert!(batches::list(&mut conn, k.day).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_mix_rechecks_remaining_pieces_after_a_concurrent_manual_batch(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (small, large) = two_sizes(&mut conn, &k).await;
    let groups = batches::mix_groups(&mut conn, k.day).await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    batches::start_manual(&mut tx, k.day, small, 1, BAKER, &clock())
        .await
        .unwrap();
    let attempt = tokio::spawn(async move {
        let mut other = pool.acquire().await.unwrap();
        batches::start_mix(
            &mut other,
            k.day,
            &groups[0],
            &[(small, 1), (large, 1)],
            BAKER,
            &clock(),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!attempt.is_finished());
    tx.commit().await.unwrap();
    let refused = attempt.await.unwrap();
    assert!(
        matches!(refused, Err(Error::Invalid("stale"))),
        "{refused:?}"
    );
    assert_eq!(batches::list(&mut conn, k.day).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_partial_mix_cannot_be_submitted_twice_or_with_an_old_weight(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (small, large) = two_sizes(&mut conn, &k).await;
    let groups = batches::mix_groups(&mut conn, k.day).await.unwrap();
    let pieces = [(small, 1), (large, 1)];
    batches::start_mix(&mut conn, k.day, &groups[0], &pieces, BAKER, &clock())
        .await
        .unwrap();
    let duplicate =
        batches::start_mix(&mut conn, k.day, &groups[0], &pieces, BAKER, &clock()).await;
    assert!(
        matches!(duplicate, Err(Error::Invalid("stale"))),
        "{duplicate:?}"
    );
    let current = batches::mix_groups(&mut conn, k.day).await.unwrap();
    sqlx::query("UPDATE product SET dough_g_per_piece = 750 WHERE id = $1")
        .bind(small.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let stale = batches::start_mix(&mut conn, k.day, &current[0], &pieces, BAKER, &clock()).await;
    assert!(matches!(stale, Err(Error::Invalid("stale"))), "{stale:?}");
    assert_eq!(batches::list(&mut conn, k.day).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f16_mix_allocates_cost_by_good_weight_after_waste_per_size(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (small, large) = two_sizes(&mut conn, &k).await;
    let groups = batches::mix_groups(&mut conn, k.day).await.unwrap();
    let id = batches::start_mix(
        &mut conn,
        k.day,
        &groups[0],
        &[(small, 2), (large, 2)],
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let cents = domain::Money::from_cents;
    for line in batch.lines {
        let LineRef::Ingredient(ingredient) = line.part else {
            unreachable!()
        };
        recipes::prices::add(
            &mut conn,
            &clock(),
            &recipes::prices::NewPrice {
                ingredient_id: ingredient.id,
                price: recipes::cost::UnitPrice::per_kg(cents(100)),
                valid_from: batch.code.date,
                by: None,
            },
        )
        .await
        .unwrap();
    }
    batches::mark_mixed(&mut conn, id, BAKER, &clock())
        .await
        .unwrap();
    let mut actuals = [
        Actual {
            product_id: small,
            pieces: 2,
            waste: 1,
        },
        Actual {
            product_id: large,
            pieces: 2,
            waste: 0,
        },
    ];
    batches::record_actuals(&mut conn, id, &actuals, BAKER, &clock())
        .await
        .unwrap();
    let cost = production::costing::batch_cost(&mut conn, id, batch.code.date)
        .await
        .unwrap();
    assert_eq!(cost.actual(), Some(cents(340)));
    assert_eq!(cost.good_g, Some(2_700));
    assert_eq!(
        cost.per_piece,
        [(large, Some(cents(126))), (small, Some(cents(88)))]
    );
    let costs = production::costing::unit_costs(&mut conn, k.day, &[small, large])
        .await
        .unwrap();
    assert_eq!(costs[&small].cost, Some(cents(88)));
    assert_eq!(costs[&large].cost, Some(cents(126)));

    actuals[0].waste = 2;
    batches::record_actuals(&mut conn, id, &actuals, BAKER, &clock())
        .await
        .unwrap();
    let cost = production::costing::batch_cost(&mut conn, id, batch.code.date)
        .await
        .unwrap();
    assert_eq!(cost.actual(), Some(cents(340)));
    assert_eq!(cost.good_g, Some(2_000));
    assert_eq!(cost.per_piece, [(large, Some(cents(170))), (small, None)]);
    let costs = production::costing::unit_costs(&mut conn, k.day, &[small, large])
        .await
        .unwrap();
    assert_eq!(costs[&small].basis, production::costing::Basis::Standard);
    assert_eq!(costs[&large].cost, Some(cents(170)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_batch_copies_the_version_and_freezes_it(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    for pieces in [9, 8, 8] {
        batches::start_manual(&mut conn, k.day, k.bread, pieces, BAKER, &clock())
            .await
            .unwrap();
    }

    let version = store::version(&mut conn, k.recipe, k.version)
        .await
        .unwrap();
    assert!(version.is_frozen(), "the first batch freezes the version");

    let list = batches::list(&mut conn, k.day).await.unwrap();
    let codes: Vec<String> = list.iter().map(|b| b.code.to_string()).collect();
    assert_eq!(codes, ["261205-1", "261205-2", "261205-3"]);
    let pieces: Vec<u32> = list.iter().map(|b| b.outputs[0].planned_pieces).collect();
    assert_eq!(pieces, [9, 8, 8]);
    for batch in &list {
        assert_eq!(batch.status, Status::Planned);
        assert_eq!(batch.recipe_version_id, k.version);
        let pcts: Vec<(Option<Pct>, Pct)> = batch
            .lines
            .iter()
            .map(|l| (l.base_pct, l.actual_pct))
            .collect();
        assert_eq!(
            pcts,
            [
                (Some(pct(100)), pct(100)),
                (Some(pct(75)), pct(75)),
                (Some(pct(2)), pct(2))
            ]
        );
        assert!(batch.lines.iter().all(|l| !l.is_changed()));
    }

    let formulas = batches::formulas_for_day(&mut conn, k.day).await.unwrap();
    assert_eq!(formulas.len(), 3);
    assert!(
        formulas
            .iter()
            .all(|f| f.recipe_name == "Desembrood" && f.outputs[0].product_id == k.bread)
    );
    let total: u64 = formulas
        .iter()
        .map(|f| {
            let scaled = f.formula.scale(f.dough_g).unwrap();
            ingredient_totals(&scaled)
                .iter()
                .map(|(_, g)| g)
                .sum::<u64>()
        })
        .sum();
    assert_eq!(total, 25 * 900, "batch lines add up to the dough to make");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn adjustments_are_audited_with_their_reason(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let water = batch.lines[1].id;
    let flour = batch.lines[0].id;
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(flour, pct(100)), (water, pct(72))],
            pieces: vec![(k.bread, 12)],
            reason: Some(" bloem neemt minder op ".to_owned()),
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.status, Status::Adjusted);
    assert_eq!(batch.lines[1].actual_pct, pct(72));
    assert_eq!(batch.lines[1].base_pct, Some(pct(75)));
    assert!(batch.lines[1].is_changed());
    assert_eq!(
        batch.lines[1].reason.as_deref(),
        Some("bloem neemt minder op")
    );
    assert!(!batch.lines[0].is_changed());
    assert_eq!(
        batch.lines[0].reason, None,
        "an unchanged line keeps no reason"
    );
    assert_eq!(batch.dough_g(), 12 * 900);

    let history = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    let actions: Vec<&str> = history.iter().map(|h| h.action.as_str()).collect();
    assert_eq!(actions, ["create", "line", "pieces"]);
    let line = &history[1];
    assert_eq!(line.actor, "staff:3");
    assert_eq!(line.before.as_ref().unwrap()["pct_x1000"], 75_000);
    assert_eq!(line.after.as_ref().unwrap()["pct_x1000"], 72_000);
    assert_eq!(
        line.after.as_ref().unwrap()["reason"],
        "bloem neemt minder op"
    );

    batches::add_line(&mut conn, id, k.flour, pct(5), None, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let added = batch.lines.last().unwrap();
    assert_eq!(added.base_pct, None);
    assert!(added.is_changed());
    assert!(matches!(&added.part, LineRef::Ingredient(i) if i.id == k.flour));
    let refused = batches::add_line(&mut conn, id, k.water, pct(0), None, BAKER, &clock()).await;
    assert!(matches!(refused, Err(Error::Invalid("pct"))), "{refused:?}");
    let refused = batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            pieces: vec![(ProductId::new(999), 1)],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("product"))),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_mixed_batch_refuses_every_edit(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    batches::mark_mixed(&mut conn, id, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.status, Status::Mixed);
    assert!(batch.mixed_at.is_some());
    let line = batch.lines[1].id;

    let refused = batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(line, pct(70))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");
    let refused = batches::add_line(&mut conn, id, k.flour, pct(5), None, BAKER, &clock()).await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");
    let refused = batches::mark_mixed(&mut conn, id, BAKER, &clock()).await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");

    for statement in [
        "UPDATE batch_line SET actual_pct_x1000 = 1 WHERE batch_id = $1",
        "DELETE FROM batch_line WHERE batch_id = $1",
        "INSERT INTO batch_line (batch_id, position, ingredient_id, actual_pct_x1000)
            SELECT $1, 99, ingredient_id, 1 FROM batch_line WHERE batch_id = $1 LIMIT 1",
        "UPDATE batch_output SET planned_pieces = 1 WHERE batch_id = $1",
        "UPDATE batch SET status = 'planned', mixed_at = NULL WHERE id = $1",
        "UPDATE batch SET recipe_version_id = recipe_version_id + 0, mix_no = 9 WHERE id = $1",
        "DELETE FROM batch WHERE id = $1",
    ] {
        let result = sqlx::query(statement)
            .bind(id.get())
            .execute(&mut *conn)
            .await;
        assert!(result.is_err(), "{statement}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn actual_pieces_and_waste_come_after_mixing(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let actual = |pieces, waste| {
        [Actual {
            product_id: k.bread,
            pieces,
            waste,
        }]
    };
    let refused = batches::record_actuals(&mut conn, id, &actual(10, 0), BAKER, &clock()).await;
    assert!(matches!(refused, Err(Error::NotMixed)), "{refused:?}");
    let early = sqlx::query(
        "UPDATE batch_output SET actual_pieces = 1, waste_pieces = 0 WHERE batch_id = $1",
    )
    .bind(id.get())
    .execute(&mut *conn)
    .await;
    assert!(early.is_err(), "the database refuses actuals before mixing");

    batches::mark_mixed(&mut conn, id, BAKER, &clock())
        .await
        .unwrap();
    let refused = batches::record_actuals(&mut conn, id, &actual(9, 10), BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("waste"))),
        "{refused:?}"
    );
    let refused = batches::record_actuals(&mut conn, id, &[], BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("product"))),
        "{refused:?}"
    );

    batches::record_actuals(&mut conn, id, &actual(10, 1), BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.status, Status::Baked);
    let baked_at = batch.baked_at.expect("baked");
    assert_eq!(batch.outputs[0].actual_pieces, Some(10));
    assert_eq!(batch.outputs[0].waste_pieces, Some(1));

    let later = FakeClock::new("2026-12-05T12:00:00Z".parse().unwrap());
    batches::record_actuals(&mut conn, id, &actual(9, 2), BAKER, &later)
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.outputs[0].actual_pieces, Some(9));
    assert_eq!(batch.baked_at, Some(baked_at), "baked keeps its first time");
    let history = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    let actions: Vec<&str> = history.iter().map(|h| h.action.as_str()).collect();
    assert_eq!(actions, ["create", "mixed", "actuals", "actuals"]);
    assert_eq!(history[3].before.as_ref().unwrap()[0]["pieces"], 10);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn manual_batches_need_a_recipe_and_pieces(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let granola = product(&mut conn, "Granola", 500).await;
    let refused = batches::start_manual(&mut conn, k.day, granola, 5, BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("recipe"))),
        "{refused:?}"
    );
    let refused = batches::start_manual(&mut conn, k.day, k.bread, 0, BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("pieces"))),
        "{refused:?}"
    );
    let refused =
        batches::start_manual(&mut conn, k.day, ProductId::new(999), 5, BAKER, &clock()).await;
    assert!(matches!(refused, Err(Error::NotFound)), "{refused:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unbatched_pieces_count_paid_orders_and_not_pending_ones(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let clock = clock();
    let day = days::get(&mut conn, k.day).await.unwrap();
    days::update_schedule(
        &mut conn,
        k.day,
        &bakedays::Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some("2026-11-20T00:00:00Z".parse().unwrap()),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role)
            VALUES ('test-baker', 'Testbakker', 'baker') RETURNING id),
        kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
            may_contain_approved_at = '2026-11-01T10:00:00Z')
        UPDATE product SET allergens_approved_by = (SELECT id FROM baker),
            allergens_approved_at = '2026-11-01T10:00:00Z' WHERE id = $1",
    )
    .bind(k.bread.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    extra(&mut conn, k.day, k.bread, 1).await;
    days::open(&mut conn, &clock, k.day, Actor::System("test"))
        .await
        .unwrap();
    let slot = days::list_slots(&mut conn, k.day).await.unwrap()[0].id;
    let mut placed = Vec::new();
    for (name, qty) in [("Sanne", 3), ("Joris", 5)] {
        let mut cart = orders::Cart::new(k.day);
        cart.set(k.bread, qty, None).unwrap();
        let customer = orders::CustomerInput {
            email: format!("{}@example.org", name.to_lowercase()),
            name: name.to_owned(),
            phone: None,
            marketing_opt_in: false,
        };
        placed.push(
            orders::checkout(
                &mut conn,
                &clock,
                &cart,
                &customer,
                slot,
                orders::OrderedBy::Guest,
            )
            .await
            .unwrap(),
        );
    }
    let paid = &placed[0];
    orders::mark_paid(
        &mut conn,
        &clock,
        paid.id,
        &orders::PaymentReceived {
            reference: "tr_1".to_owned(),
            amount: paid.total,
        },
    )
    .await
    .unwrap();
    let left = batches::unbatched(&mut conn, k.day).await.unwrap();
    assert_eq!(
        left,
        [(k.bread, "Desem wit".to_owned(), 4)],
        "3 paid plus 1 extra"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_version_in_use_does_not_plan_the_same_pieces_again(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    extra(&mut conn, k.day, k.bread, 10).await;
    batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let next = store::new_version(&mut conn, k.recipe).await.unwrap();
    store::set_current(&mut conn, &clock(), k.recipe, next.id, StaffUserId::new(1))
        .await
        .unwrap();
    assert!(
        batches::unbatched(&mut conn, k.day)
            .await
            .unwrap()
            .is_empty()
    );
    extra(&mut conn, k.day, k.bread, 3).await;
    let left = batches::unbatched(&mut conn, k.day).await.unwrap();
    assert_eq!(left, [(k.bread, "Desem wit".to_owned(), 3)]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_batch_with_every_line_at_zero_is_refused(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let zero = Adjustment {
        lines: batch.lines.iter().map(|l| (l.id, Pct::default())).collect(),
        ..Adjustment::default()
    };
    let refused = batches::adjust(&mut conn, id, &zero, BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("empty"))),
        "{refused:?}"
    );
    assert_eq!(
        batches::get(&mut conn, id).await.unwrap(),
        batch,
        "nothing saved"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_inactive_product_with_pieces_to_bake_can_still_get_a_batch(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    extra(&mut conn, k.day, k.bread, 4).await;
    sqlx::query("UPDATE product SET active = false WHERE id = $1")
        .bind(k.bread.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let startable = batches::startable_products(&mut conn, k.day).await.unwrap();
    assert_eq!(startable, [(k.bread, "Desem wit".to_owned())]);
    let other = days::create(
        &mut conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, 12),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap()
    .id;
    assert!(
        batches::startable_products(&mut conn, other)
            .await
            .unwrap()
            .is_empty()
    );
}

fn dutch() -> i18n::Translator {
    i18n::Translator::dutch().unwrap()
}

fn grams_by_ingredient(formula: &recipes::Formula, dough_g: u64) -> Vec<(IngredientId, u64)> {
    let scaled = formula.scale(dough_g).unwrap();
    let mut totals: Vec<(IngredientId, u64)> = ingredient_totals(&scaled)
        .into_iter()
        .filter(|(_, g)| *g > 0)
        .map(|(i, g)| (i.id, g))
        .collect();
    totals.sort_unstable();
    totals
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn promoting_saves_the_batch_formula_as_the_next_draft(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let (water, salt) = (batch.lines[1].id, batch.lines[2].id);
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(water, pct(72))],
            reason: Some("bloem neemt minder op".to_owned()),
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    batches::add_line(
        &mut conn,
        id,
        k.flour,
        pct(5),
        Some("te slap"),
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(salt, Pct::from_thousandths(0))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    batches::mark_mixed(&mut conn, id, BAKER, &clock())
        .await
        .unwrap();

    let version = batches::promote(&mut conn, id, &dutch(), BAKER, &clock())
        .await
        .unwrap();
    assert_eq!(version.version, 2);
    assert!(!version.is_frozen(), "a promoted version is a draft");
    assert_eq!(version.promoted_from_batch_id, Some(id));
    assert_eq!(version.recipe_id, k.recipe);
    assert!(version.notes.contains("261205-1"), "{}", version.notes);
    assert!(version.notes.contains("versie 1"), "{}", version.notes);
    assert!(
        version.notes.contains("bloem neemt minder op"),
        "{}",
        version.notes
    );
    assert!(version.notes.contains("te slap"), "{}", version.notes);

    let lines = store::lines(&mut conn, version.id).await.unwrap();
    assert_eq!(
        lines,
        [
            LineInput {
                pct: pct(100),
                part: LinePart::Ingredient(k.flour)
            },
            LineInput {
                pct: pct(72),
                part: LinePart::Ingredient(k.water)
            },
            LineInput {
                pct: pct(5),
                part: LinePart::Ingredient(k.flour)
            },
        ],
        "lines at 0% are left out"
    );
    let recipe = store::get(&mut conn, k.recipe).await.unwrap();
    assert_eq!(
        recipe.current_version_id,
        Some(k.version),
        "the baker takes the new version into use"
    );
    let base = store::version(&mut conn, k.recipe, k.version)
        .await
        .unwrap();
    assert!(base.is_frozen());
    assert_eq!(store::lines(&mut conn, k.version).await.unwrap().len(), 3);

    let batch = batches::get(&mut conn, id).await.unwrap();
    let promoted = store::formula(&mut conn, version.id).await.unwrap();
    let made = batches::formula(&mut conn, &batch).await.unwrap();
    assert_eq!(
        grams_by_ingredient(&promoted, batch.dough_g()),
        grams_by_ingredient(&made, batch.dough_g()),
        "the new version weighs out the batch's grams"
    );

    let history = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    let last = history.last().unwrap();
    assert_eq!(last.action, "promote");
    assert_eq!(
        last.after.as_ref().unwrap()["recipe_version_id"],
        version.id.get()
    );

    store::save_draft(
        &mut conn,
        version.id,
        &DraftInput {
            lines: lines.clone(),
            lead_time_hours: Some(12),
            notes: version.notes.clone(),
        },
    )
    .await
    .unwrap();
    store::set_current(
        &mut conn,
        &clock(),
        k.recipe,
        version.id,
        StaffUserId::new(1),
    )
    .await
    .unwrap();
    batches::start_manual(&mut conn, k.day, k.bread, 2, BAKER, &clock())
        .await
        .unwrap();
    let used = store::version(&mut conn, k.recipe, version.id)
        .await
        .unwrap();
    assert!(
        used.is_frozen(),
        "the promoted version freezes like any other"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn promoting_a_batch_twice_gives_one_version(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let water = batches::get(&mut conn, id).await.unwrap().lines[1].id;
    let set_water = |p: u32| Adjustment {
        lines: vec![(water, pct(p))],
        ..Adjustment::default()
    };
    batches::adjust(&mut conn, id, &set_water(70), BAKER, &clock())
        .await
        .unwrap();
    assert_eq!(
        batches::promoted_version(&mut conn, id).await.unwrap(),
        None
    );
    let first = batches::promote(&mut conn, id, &dutch(), BAKER, &clock())
        .await
        .unwrap();
    batches::adjust(&mut conn, id, &set_water(68), BAKER, &clock())
        .await
        .unwrap();
    let again = batches::promote(&mut conn, id, &dutch(), BAKER, &clock())
        .await
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(
        batches::promoted_version(&mut conn, id).await.unwrap(),
        Some(first.clone())
    );
    assert_eq!(store::versions(&mut conn, k.recipe).await.unwrap().len(), 2);
    let history = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    assert_eq!(history.iter().filter(|h| h.action == "promote").count(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn promoting_is_refused_while_the_recipe_has_a_draft(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let water = batches::get(&mut conn, id).await.unwrap().lines[1].id;
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(water, pct(70))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let draft = store::new_version(&mut conn, k.recipe).await.unwrap();
    let refused = batches::promote(&mut conn, id, &dutch(), BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Recipes(recipes::Error::DraftExists(d))) if d == draft.id),
        "{refused:?}"
    );
    assert_eq!(
        batches::promoted_version(&mut conn, id).await.unwrap(),
        None
    );
    assert_eq!(store::versions(&mut conn, k.recipe).await.unwrap().len(), 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unchanged_batch_has_nothing_to_promote(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            pieces: vec![(k.bread, 12)],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let refused = batches::promote(&mut conn, id, &dutch(), BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("unchanged"))),
        "{refused:?}"
    );
    assert_eq!(store::versions(&mut conn, k.recipe).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_promoted_sub_recipe_line_keeps_its_frozen_version(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (levain, levain_v1) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Desem".to_owned(),
            kind: RecipeKind::Preferment,
        },
    )
    .await
    .unwrap();
    store::save_draft(
        &mut conn,
        levain_v1.id,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: pct(100),
                    part: LinePart::Ingredient(k.flour),
                },
                LineInput {
                    pct: pct(100),
                    part: LinePart::Ingredient(k.water),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    store::save_draft(
        &mut conn,
        k.version,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: pct(90),
                    part: LinePart::Ingredient(k.flour),
                },
                LineInput {
                    pct: pct(65),
                    part: LinePart::Ingredient(k.water),
                },
                LineInput {
                    pct: pct(20),
                    part: LinePart::Sub(levain_v1.id),
                },
            ],
            lead_time_hours: Some(16),
            notes: "Basis".to_owned(),
        },
    )
    .await
    .unwrap();
    let id = batches::start_manual(&mut conn, k.day, k.bread, 7, BAKER, &clock())
        .await
        .unwrap();
    let sub = batches::get(&mut conn, id).await.unwrap().lines[2].id;
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(sub, Pct::from_thousandths(25_500))],
            reason: Some("warme keuken".to_owned()),
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    store::new_version(&mut conn, levain.id).await.unwrap();

    let version = batches::promote(&mut conn, id, &dutch(), BAKER, &clock())
        .await
        .unwrap();
    assert_eq!(version.lead_time_hours, Some(16), "lead time of the base");
    assert!(
        version.notes.starts_with("Basis\n\n"),
        "base notes come first: {}",
        version.notes
    );
    let lines = store::lines(&mut conn, version.id).await.unwrap();
    assert_eq!(
        lines[2],
        LineInput {
            pct: Pct::from_thousandths(25_500),
            part: LinePart::Sub(levain_v1.id),
        },
        "the sub-recipe line keeps the frozen version, not the levain's draft"
    );
    let batch = batches::get(&mut conn, id).await.unwrap();
    let promoted = store::formula(&mut conn, version.id).await.unwrap();
    let made = batches::formula(&mut conn, &batch).await.unwrap();
    assert_eq!(
        grams_by_ingredient(&promoted, batch.dough_g()),
        grams_by_ingredient(&made, batch.dough_g()),
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_promoted_version_keeps_the_instructions(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let seen = method::stamp(&method::method(&mut conn, k.version).await.unwrap());
    method::set_kind(&mut conn, k.version, &seen, MethodKind::Text)
        .await
        .unwrap();
    method::save_text(&mut conn, k.version, "Vouwen om het half uur.")
        .await
        .unwrap();
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    let water = batches::get(&mut conn, id).await.unwrap().lines[1].id;
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(water, pct(70))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let version = batches::promote(&mut conn, id, &dutch(), BAKER, &clock())
        .await
        .unwrap();
    assert_eq!(
        method::method(&mut conn, version.id).await.unwrap(),
        Method::Text("Vouwen om het half uur.".to_owned())
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_in_a_batch_keeps_its_hydration(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let starter = IngredientInput {
        hydration: Some(pct(100)),
        ..IngredientInput {
            name: "Desem".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: None,
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        }
    };
    let desem = ingredients::create(&mut conn, &starter).await.unwrap();
    let id = batches::start_manual(&mut conn, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    batches::add_line(&mut conn, id, desem.id, pct(20), None, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert!(matches!(
        &batch.lines.last().unwrap().part,
        LineRef::Ingredient(i) if i.hydration == Some(pct(100))
    ));

    let wetter = ingredients::update(
        &mut conn,
        desem.id,
        &IngredientInput {
            hydration: Some(pct(120)),
            ..starter.clone()
        },
    )
    .await;
    assert!(
        matches!(wetter, Err(recipes::Error::InUse)),
        "a batch counts on it: {wetter:?}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_hydration_change_waits_for_a_starter_being_added_to_a_batch(pool: PgPool) {
    let mut setup = pool.acquire().await.unwrap();
    let k = kitchen(&mut setup).await;
    let starter = IngredientInput {
        name: "Desem".to_owned(),
        label_name: String::new(),
        role: IngredientRole::Starter,
        hydration: Some(pct(100)),
        supplier_name: String::new(),
        allergens: BTreeSet::new(),
    };
    let desem = ingredients::create(&mut setup, &starter).await.unwrap();
    let id = batches::start_manual(&mut setup, k.day, k.bread, 10, BAKER, &clock())
        .await
        .unwrap();
    drop(setup);

    let mut adder = pool.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *adder).await.unwrap();
    batches::add_line(&mut tx, id, desem.id, pct(20), None, BAKER, &clock())
        .await
        .unwrap();

    let other = pool.clone();
    let wetter = IngredientInput {
        hydration: Some(pct(120)),
        ..starter
    };
    let change = tokio::spawn(async move {
        let mut conn = other.acquire().await.unwrap();
        ingredients::update(&mut conn, desem.id, &wetter).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!change.is_finished(), "the change waits for the batch line");
    tx.commit().await.unwrap();

    let result = change.await.unwrap();
    assert!(matches!(result, Err(recipes::Error::InUse)), "{result:?}");
}

fn loss(thousandths: i64) -> domain::DoughLoss {
    domain::DoughLoss::from_thousandths(thousandths).unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_batch_keeps_the_dough_loss_it_was_made_with(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let start = async |conn: &mut PgConnection| {
        batches::start_manual(conn, k.day, k.bread, 12, BAKER, &clock())
            .await
            .unwrap()
    };

    let before = start(&mut conn).await;
    assert_eq!(
        batches::get(&mut conn, before).await.unwrap().dough_g(),
        10_800
    );

    catalog::company::set_dough_loss(&mut conn, loss(1_500))
        .await
        .unwrap();
    let old = batches::get(&mut conn, before).await.unwrap();
    assert_eq!(old.dough_loss, domain::DoughLoss::NONE);
    assert_eq!(old.dough_g(), 10_800, "an existing batch does not change");

    let with_loss = start(&mut conn).await;
    let batch = batches::get(&mut conn, with_loss).await.unwrap();
    assert_eq!(batch.dough_loss, loss(1_500));
    assert_eq!(batch.net_dough_g(), 10_800);
    assert_eq!(batch.dough_g(), 10_962);
    assert_eq!(batch.outputs[0].dough_g_per_piece, 900);
    let created = &audit::history(&mut conn, "batch", with_loss.get())
        .await
        .unwrap()[0];
    assert_eq!(
        created.after.as_ref().unwrap()["dough_loss_pct_x1000"],
        1_500
    );

    store::set_dough_loss(&mut conn, k.recipe, Some(loss(3_000)))
        .await
        .unwrap();
    let own = start(&mut conn).await;
    assert_eq!(
        batches::get(&mut conn, own).await.unwrap().dough_g(),
        10_800 + 324,
        "the recipe's own loss beats the bakery's"
    );
    store::set_dough_loss(&mut conn, k.recipe, Some(domain::DoughLoss::NONE))
        .await
        .unwrap();
    let none = start(&mut conn).await;
    assert_eq!(
        batches::get(&mut conn, none).await.unwrap().dough_g(),
        10_800
    );
    store::set_dough_loss(&mut conn, k.recipe, None)
        .await
        .unwrap();
    catalog::company::set_dough_loss(&mut conn, loss(5_000))
        .await
        .unwrap();

    let made = batches::formulas_for_day(&mut conn, k.day).await.unwrap();
    let weights: Vec<(u64, u64)> = made.iter().map(|f| (f.net_g, f.dough_g)).collect();
    assert_eq!(
        weights,
        [
            (10_800, 10_800),
            (10_800, 10_962),
            (10_800, 11_124),
            (10_800, 10_800)
        ],
        "no batch follows the setting after it was made"
    );
    assert_eq!(made[1].loss, loss(1_500));
    let scaled = made[1].formula.scale(made[1].dough_g).unwrap();
    assert_eq!(
        ingredient_totals(&scaled)
            .iter()
            .map(|(_, g)| g)
            .sum::<u64>(),
        10_962
    );

    batches::adjust(
        &mut conn,
        with_loss,
        &Adjustment {
            lines: Vec::new(),
            pieces: vec![(k.bread, 20)],
            reason: None,
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    assert_eq!(
        batches::get(&mut conn, with_loss).await.unwrap().dough_g(),
        18_270,
        "more pieces take the batch's own loss along"
    );

    let refused = sqlx::query("UPDATE batch SET dough_loss_pct_x1000 = 0 WHERE id = $1")
        .bind(with_loss.get())
        .execute(&mut *conn)
        .await;
    assert!(refused.is_err(), "also for a writer outside the crate");
    sqlx::query("UPDATE batch SET notes = 'koud deeg' WHERE id = $1")
        .bind(with_loss.get())
        .execute(&mut *conn)
        .await
        .unwrap();
}

/// A dough of flour 100, water 72, salt 2 and a 1:1 levain at 20%, on a product of 900 g
/// with `pieces` extra pieces on the kitchen's day.
async fn levain_bread(conn: &mut PgConnection, k: &Kitchen, pieces: u32) -> (ProductId, RecipeId) {
    let salt = ingredient(conn, "Zout", IngredientRole::Other).await;
    let line = |percent: u32, part| LineInput {
        pct: pct(percent),
        part,
    };
    let (levain, levain_version) = store::create(
        conn,
        &RecipeInput {
            name: "Levain".to_owned(),
            kind: RecipeKind::Preferment,
        },
    )
    .await
    .unwrap();
    store::save_draft(
        conn,
        levain_version.id,
        &DraftInput {
            lines: vec![
                line(100, LinePart::Ingredient(k.flour)),
                line(100, LinePart::Ingredient(k.water)),
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let (recipe, version) = store::create(
        conn,
        &RecipeInput {
            name: "Landbrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    store::save_draft(
        conn,
        version.id,
        &DraftInput {
            lines: vec![
                line(100, LinePart::Ingredient(k.flour)),
                line(72, LinePart::Ingredient(k.water)),
                line(2, LinePart::Ingredient(salt)),
                line(20, LinePart::Sub(levain_version.id)),
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let bread = product(conn, "Landbrood", 900).await;
    store::link_product(conn, recipe.id, bread).await.unwrap();
    extra(conn, k.day, bread, pieces).await;
    (bread, levain.id)
}

fn grams_of(needs: &production::IngredientNeeds, name: &str) -> u64 {
    needs
        .ingredients
        .iter()
        .find(|n| n.ingredient.name == name)
        .map_or(0, |n| n.grams)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn needs_add_the_loss_to_the_dough_and_show_what_a_levain_keeps(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (bread, levain) = levain_bread(&mut conn, &k, 20).await;
    let clock = clock();

    let plain = production::ingredient_needs(&mut conn, k.day, &clock)
        .await
        .unwrap();
    assert_eq!(plain.doughs.len(), 1);
    assert_eq!(plain.doughs[0].loss, domain::DoughLoss::NONE);
    assert_eq!(plain.doughs[0].grams.total(), 18_000);
    assert_eq!(plain.builds, vec![]);
    assert_eq!(
        (grams_of(&plain, "Tarwebloem"), grams_of(&plain, "Water")),
        (9_278 + 928, 6_680 + 928)
    );

    store::set_build_extra(&mut conn, levain, Some(recipes::BuildExtra::Grams(100)))
        .await
        .unwrap();
    let kept = production::ingredient_needs(&mut conn, k.day, &clock)
        .await
        .unwrap();
    assert_eq!(
        kept.doughs, plain.doughs,
        "the extra never changes the dough"
    );
    assert_eq!(kept.builds.len(), 1);
    let build = &kept.builds[0];
    assert_eq!((build.name.as_str(), build.version), ("Levain", 1));
    assert_eq!(
        (build.build_g(), build.use_g, build.keep_g()),
        (1_956, 1_856, 100)
    );
    assert_eq!(
        (grams_of(&kept, "Tarwebloem"), grams_of(&kept, "Water")),
        (9_278 + 928 + 50, 6_680 + 928 + 50)
    );
    assert_eq!(
        kept.ingredients.iter().map(|n| n.grams).sum::<u64>(),
        18_100
    );

    catalog::company::set_dough_loss(&mut conn, loss(1_500))
        .await
        .unwrap();
    let lossy = production::ingredient_needs(&mut conn, k.day, &clock)
        .await
        .unwrap();
    assert_eq!(lossy.doughs[0].net_g, 18_000);
    assert_eq!(lossy.doughs[0].loss, loss(1_500));
    assert_eq!(lossy.doughs[0].grams.total(), 18_270);
    assert_eq!(lossy.doughs[0].products[0].dough_g_per_piece, 900);
    assert_eq!(lossy.builds[0].use_g, 1_883);
    assert_eq!(
        lossy.ingredients.iter().map(|n| n.grams).sum::<u64>(),
        18_370
    );

    extras::add(
        &mut conn,
        k.day,
        bread,
        &ExtraInput {
            qty: 1,
            purpose: Purpose::Spare,
            note: None,
        },
        &Orders::new(&clock),
    )
    .await
    .unwrap();
    let spare = production::ingredient_needs(&mut conn, k.day, &clock)
        .await
        .unwrap();
    assert_eq!(spare.doughs[0].pieces(), 21);
    assert_eq!(spare.doughs[0].net_g, 21 * 900);
    assert_eq!(spare.doughs[0].grams.total(), 18_900 + 284);
    let list = production::production_list(&mut conn, k.day).await.unwrap();
    assert_eq!(list.products[0].extras.spare, 1);
    assert_eq!(list.products[0].to_bake(), 21);
    assert_eq!(
        batches::unbatched(&mut conn, k.day).await.unwrap(),
        [(bread, "Landbrood".to_owned(), 21)]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_the_deadline_needs_take_each_batchs_own_loss(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let (bread, levain) = levain_bread(&mut conn, &k, 20).await;
    store::set_build_extra(
        &mut conn,
        levain,
        Some(recipes::BuildExtra::pct(10_000).unwrap()),
    )
    .await
    .unwrap();
    catalog::company::set_dough_loss(&mut conn, loss(1_500))
        .await
        .unwrap();
    batches::start_manual(&mut conn, k.day, bread, 12, BAKER, &clock())
        .await
        .unwrap();
    catalog::company::set_dough_loss(&mut conn, loss(4_000))
        .await
        .unwrap();

    let late = FakeClock::new("2026-12-05T05:00:00Z".parse().unwrap());
    let needs = production::ingredient_needs(&mut conn, k.day, &late)
        .await
        .unwrap();
    let doughs: Vec<(bool, u64, domain::DoughLoss, u64)> = needs
        .doughs
        .iter()
        .map(|d| (d.batch.is_some(), d.net_g, d.loss, d.grams.total()))
        .collect();
    assert_eq!(
        doughs,
        [
            (true, 10_800, loss(1_500), 10_962),
            (false, 7_200, loss(4_000), 7_488),
        ],
        "the batch keeps its loss, the pieces in no batch follow the setting"
    );
    assert_eq!(needs.builds.len(), 1);
    let build = &needs.builds[0];
    assert_eq!(build.parts.len(), 2);
    assert_eq!(build.use_g, build.parts.iter().map(|(_, g)| g).sum::<u64>());
    assert_eq!(build.keep_g(), (build.use_g + 5) / 10);
    assert_eq!(
        needs.ingredients.iter().map(|n| n.grams).sum::<u64>(),
        10_962 + 7_488 + build.keep_g()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_keeps_its_dough_loss_and_build_extra(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let fresh = store::get(&mut conn, k.recipe).await.unwrap();
    assert_eq!((fresh.dough_loss, fresh.build_extra), (None, None));

    let set = store::set_dough_loss(&mut conn, k.recipe, Some(loss(2_500)))
        .await
        .unwrap();
    assert_eq!(set.dough_loss, Some(loss(2_500)));
    for extra in [
        recipes::BuildExtra::Grams(100),
        recipes::BuildExtra::pct(12_500).unwrap(),
    ] {
        let set = store::set_build_extra(&mut conn, k.recipe, Some(extra))
            .await
            .unwrap();
        assert_eq!(set.build_extra, Some(extra));
        assert_eq!(
            store::build_extras(&mut conn, &[k.recipe, RecipeId::new(999_999)])
                .await
                .unwrap(),
            std::collections::HashMap::from([(k.recipe, extra)])
        );
    }
    let stored = store::get(&mut conn, k.recipe).await.unwrap();
    assert_eq!(stored.dough_loss, Some(loss(2_500)));
    assert_eq!(stored.current_version_id, fresh.current_version_id);
    let listed = store::list(&mut conn).await.unwrap();
    assert_eq!(listed[0].recipe, stored);

    let cleared = store::set_build_extra(&mut conn, k.recipe, None)
        .await
        .unwrap();
    assert_eq!(cleared.build_extra, None);
    assert_eq!(
        store::build_extras(&mut conn, &[k.recipe]).await.unwrap(),
        std::collections::HashMap::new()
    );
    assert_eq!(
        store::set_dough_loss(&mut conn, k.recipe, None)
            .await
            .unwrap()
            .dough_loss,
        None
    );
    assert!(matches!(
        store::set_dough_loss(&mut conn, RecipeId::new(999_999), None).await,
        Err(recipes::Error::NotFound)
    ));
    assert!(matches!(
        store::set_build_extra(&mut conn, RecipeId::new(999_999), None).await,
        Err(recipes::Error::NotFound)
    ));
    for refused in [
        "UPDATE recipe SET build_extra_g = 10, build_extra_pct_x1000 = 1000",
        "UPDATE recipe SET build_extra_g = 0",
        "UPDATE recipe SET build_extra_pct_x1000 = 150",
        "UPDATE recipe SET dough_loss_pct_x1000 = 10100",
    ] {
        assert!(
            sqlx::query(refused).execute(&mut *conn).await.is_err(),
            "{refused}"
        );
    }
}

fn health_of(formula: &recipes::Formula) -> (Pct, Option<Pct>, Option<Pct>) {
    let health = recipes::health::of(formula).unwrap();
    (
        health.analysis.main_flour,
        health.analysis.hydration,
        health.salt_of_main,
    )
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn rye_on_top_dilutes_the_dough_until_the_wheat_gives_way(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let rye = ingredient(&mut conn, "Roggemeel", IngredientRole::Flour).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 12, BAKER, &clock())
        .await
        .unwrap();
    batches::add_line(&mut conn, id, rye, pct(20), None, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let formula = batches::formula(&mut conn, &batch).await.unwrap();
    assert_eq!(
        health_of(&formula),
        (
            pct(120),
            Some(Pct::from_thousandths(62_500)),
            Some(Pct::from_thousandths(1_667))
        )
    );
    assert_eq!(
        health_of(&batches::base_formula(&batch, &formula)),
        (pct(100), Some(pct(75)), Some(pct(2)))
    );

    let wheat = batch.lines[0].id;
    batches::flour_to_hundred(&mut conn, id, wheat, Some("rogge erbij"), BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.lines[0].actual_pct, pct(80));
    assert_eq!(batch.lines[0].reason.as_deref(), Some("rogge erbij"));
    let formula = batches::formula(&mut conn, &batch).await.unwrap();
    assert_eq!(health_of(&formula), (pct(100), Some(pct(75)), Some(pct(2))));
    batches::flour_to_hundred(&mut conn, id, wheat, None, BAKER, &clock())
        .await
        .unwrap();
    let history = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    let actions: Vec<&str> = history.iter().map(|h| h.action.as_str()).collect();
    assert_eq!(
        actions,
        ["create", "add_line", "line"],
        "already 100%: no change"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_flour_added_can_take_its_share_from_another_flour(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let rye = ingredient(&mut conn, "Roggemeel", IngredientRole::Flour).await;
    let seeds = ingredient(&mut conn, "Zonnebloempitten", IngredientRole::Other).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 12, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let (wheat, water) = (batch.lines[0].id, batch.lines[1].id);

    let refused = batches::add_line_from(
        &mut conn,
        id,
        FlourFrom {
            ingredient: rye,
            pct: pct(120),
            from: wheat,
        },
        None,
        BAKER,
        &clock(),
    )
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("short"))),
        "{refused:?}"
    );
    let refused = batches::add_line_from(
        &mut conn,
        id,
        FlourFrom {
            ingredient: rye,
            pct: pct(20),
            from: water,
        },
        None,
        BAKER,
        &clock(),
    )
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("take_from"))),
        "{refused:?}"
    );
    let refused = batches::add_line_from(
        &mut conn,
        id,
        FlourFrom {
            ingredient: seeds,
            pct: pct(5),
            from: wheat,
        },
        None,
        BAKER,
        &clock(),
    )
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("take_from"))),
        "{refused:?}"
    );
    assert_eq!(batches::get(&mut conn, id).await.unwrap().lines.len(), 3);

    batches::add_line_from(
        &mut conn,
        id,
        FlourFrom {
            ingredient: rye,
            pct: pct(20),
            from: wheat,
        },
        Some("rogge"),
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let pcts: Vec<Pct> = batch.lines.iter().map(|l| l.actual_pct).collect();
    assert_eq!(pcts, [pct(80), pct(75), pct(2), pct(20)]);
    assert_eq!(batch.status, Status::Adjusted);
    let formula = batches::formula(&mut conn, &batch).await.unwrap();
    assert_eq!(health_of(&formula), (pct(100), Some(pct(75)), Some(pct(2))));

    let refused = batches::flour_to_hundred(&mut conn, id, water, None, BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("take_from"))),
        "{refused:?}"
    );
    batches::mark_mixed(&mut conn, id, BAKER, &clock())
        .await
        .unwrap();
    let refused = batches::add_line_from(
        &mut conn,
        id,
        FlourFrom {
            ingredient: rye,
            pct: pct(5),
            from: wheat,
        },
        None,
        BAKER,
        &clock(),
    )
    .await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");
    let refused = batches::flour_to_hundred(&mut conn, id, wheat, None, BAKER, &clock()).await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn flour_back_to_hundred_needs_enough_in_the_chosen_flour(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let rye = ingredient(&mut conn, "Roggemeel", IngredientRole::Flour).await;
    let id = batches::start_manual(&mut conn, k.day, k.bread, 12, BAKER, &clock())
        .await
        .unwrap();
    batches::add_line(&mut conn, id, rye, pct(10), None, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    let rye_line = batch.lines[3].id;
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(batch.lines[0].id, pct(60))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    // 60 + 10 = 70%: the rye takes the missing 30%.
    batches::flour_to_hundred(&mut conn, id, rye_line, None, BAKER, &clock())
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(batch.lines[3].actual_pct, pct(40));
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(batch.lines[0].id, pct(160))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    // 160 + 40 = 200%: the rye has only 40%.
    let refused = batches::flour_to_hundred(&mut conn, id, rye_line, None, BAKER, &clock()).await;
    assert!(
        matches!(refused, Err(Error::Invalid("short"))),
        "{refused:?}"
    );
}
