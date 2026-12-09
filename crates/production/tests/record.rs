//! The bake record of a batch against the database (F14a, ADR 0072): saving after the lock,
//! the audit, the table's own checks and "Last time".
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use bakedays::{NewBakeDay, days};
use domain::{
    BakeDayId, BatchId, IngredientId, PickupLocationId, ProductId, RecipeId, StaffUserId,
};
use jiff::civil::{Date, date};
use orders::audit::{self, Actor};
use production::Error;
use production::batches::{self, Actual, Adjustment, Status};
use production::record::{self, Change, Rating, Record};
use recipes::recipes::{self as store};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput, RecipeKind,
    ingredients,
};
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;

const DE_PROEF: PickupLocationId = PickupLocationId::new(1);
const BAKER: Actor = Actor::Staff(StaffUserId::new(3));

fn clock() -> FakeClock {
    FakeClock::new("2026-12-01T10:00:00Z".parse().unwrap())
}

async fn day(conn: &mut PgConnection, on: Date) -> BakeDayId {
    days::create(
        conn,
        &NewBakeDay {
            date: on,
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap()
    .id
}

async fn ingredient(conn: &mut PgConnection, name: String, role: IngredientRole) -> IngredientId {
    ingredients::create(
        conn,
        &IngredientInput {
            name,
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

/// A 100/75 recipe named `name` and a product of 900 g dough made from it.
async fn bread(conn: &mut PgConnection, name: &str) -> (RecipeId, ProductId) {
    let flour = ingredient(conn, format!("{name} bloem"), IngredientRole::Flour).await;
    let water = ingredient(conn, format!("{name} water"), IngredientRole::Water).await;
    let (recipe, version) = store::create(
        conn,
        &RecipeInput {
            name: name.to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    let line = |pct: u32, id| LineInput {
        pct: Pct::from_thousandths(pct * 1000),
        part: LinePart::Ingredient(id),
    };
    store::save_draft(
        conn,
        version.id,
        &DraftInput {
            lines: vec![line(100, flour), line(75, water)],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ($1, 450, 9, 800, 900, true) RETURNING id",
    )
    .bind(name)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let product = ProductId::new(product);
    store::link_product(conn, recipe.id, product).await.unwrap();
    (recipe.id, product)
}

async fn batch(conn: &mut PgConnection, day: BakeDayId, product: ProductId) -> BatchId {
    batches::start_manual(conn, day, product, 10, BAKER, &clock())
        .await
        .unwrap()
}

async fn save(conn: &mut PgConnection, id: BatchId, change: Change) -> Record {
    record::save(conn, id, change, BAKER, &clock())
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_baked_batch_takes_its_record_and_keeps_its_formula_locked(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let on = day(&mut conn, date(2026, 12, 5)).await;
    let (_, product) = bread(&mut conn, "Desembrood").await;
    let id = batch(&mut conn, on, product).await;
    assert!(record::get(&mut conn, id).await.unwrap().is_empty());
    batches::mark_mixed(&mut conn, id, BAKER, &clock())
        .await
        .unwrap();
    batches::record_actuals(
        &mut conn,
        id,
        &[Actual {
            product_id: product,
            pieces: 10,
            waste: 1,
        }],
        BAKER,
        &clock(),
    )
    .await
    .unwrap();
    let before = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(before.status, Status::Baked);

    save(&mut conn, id, Change::DoughTemp(Some(255))).await;
    save(&mut conn, id, Change::WaterTemp(Some(-15))).await;
    save(&mut conn, id, Change::RoomTemp(Some(210))).await;
    save(&mut conn, id, Change::Bulk(Some(270))).await;
    save(
        &mut conn,
        id,
        Change::Oven(" 240 °C, stoom 15 min ".to_owned()),
    )
    .await;
    save(&mut conn, id, Change::Rating(Some(Rating::Okay))).await;
    save(&mut conn, id, Change::NextTime("Korter bulk".to_owned())).await;
    let stored = save(&mut conn, id, Change::Notes("Koude keuken".to_owned())).await;
    assert_eq!(
        stored,
        Record {
            dough_temp: Some(255),
            water_temp: Some(-15),
            room_temp: Some(210),
            bulk_minutes: Some(270),
            oven: "240 °C, stoom 15 min".to_owned(),
            rating: Some(Rating::Okay),
            next_time: "Korter bulk".to_owned(),
            notes: "Koude keuken".to_owned(),
        }
    );
    let after = batches::get(&mut conn, id).await.unwrap();
    assert_eq!(after.lines, before.lines, "the formula did not move");
    assert_eq!(after.outputs, before.outputs, "nor did the pieces");
    assert_eq!(after.status, Status::Baked);
    assert_eq!(after.notes, "Koude keuken");

    let refused = batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(before.lines[1].id, Pct::from_thousandths(70_000))],
            ..Adjustment::default()
        },
        BAKER,
        &clock(),
    )
    .await;
    assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");

    let history = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    let records: Vec<_> = history.iter().filter(|e| e.action == "record").collect();
    assert_eq!(records.len(), 8);
    let rating = records
        .iter()
        .find(|e| e.after.as_ref().unwrap()["field"] == "result")
        .unwrap();
    assert_eq!(
        rating.before.as_ref().unwrap(),
        &serde_json::json!({ "field": "result", "value": null })
    );
    assert_eq!(rating.after.as_ref().unwrap()["value"], "okay");
    assert_eq!(rating.actor, BAKER.to_db());

    save(&mut conn, id, Change::Rating(Some(Rating::Okay))).await;
    save(&mut conn, id, Change::NextTime("  Korter bulk ".to_owned())).await;
    let again = audit::history(&mut conn, "batch", id.get()).await.unwrap();
    assert_eq!(
        again.len(),
        history.len(),
        "the same value again is no change"
    );

    let cleared = save(&mut conn, id, Change::Rating(None)).await;
    assert_eq!(cleared.rating, None);
    let cleared = save(&mut conn, id, Change::Bulk(None)).await;
    assert_eq!(cleared.bulk_minutes, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn values_out_of_range_are_refused_and_nothing_changes(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let on = day(&mut conn, date(2026, 12, 5)).await;
    let (_, product) = bread(&mut conn, "Desembrood").await;
    let id = batch(&mut conn, on, product).await;
    for (change, field) in [
        (Change::DoughTemp(Some(601)), "dough_temp"),
        (Change::WaterTemp(Some(-51)), "water_temp"),
        (Change::RoomTemp(Some(9999)), "room_temp"),
        (Change::Bulk(Some(72 * 60 + 1)), "bulk"),
        (Change::Oven("x".repeat(201)), "oven"),
        (Change::NextTime("x".repeat(1001)), "next_time"),
        (Change::Notes("x".repeat(2001)), "notes"),
    ] {
        let refused = record::save(&mut conn, id, change, BAKER, &clock()).await;
        assert!(
            matches!(refused, Err(Error::Invalid(f)) if f == field),
            "{field}: {refused:?}"
        );
    }
    let warm = save(&mut conn, id, Change::DoughTemp(Some(450))).await;
    assert_eq!(warm.dough_temp, Some(450), "warm but in range is kept");
    let missing = record::save(
        &mut conn,
        BatchId::new(id.get() + 1000),
        Change::Notes("x".to_owned()),
        BAKER,
        &clock(),
    )
    .await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_table_refuses_what_the_store_refuses(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let on = day(&mut conn, date(2026, 12, 5)).await;
    let (_, product) = bread(&mut conn, "Desembrood").await;
    let id = batch(&mut conn, on, product).await;
    for statement in [
        "UPDATE batch SET dough_temp_tenths_c = 601 WHERE id = $1",
        "UPDATE batch SET water_temp_tenths_c = -51 WHERE id = $1",
        "UPDATE batch SET room_temp_tenths_c = 700 WHERE id = $1",
        "UPDATE batch SET bulk_minutes = 4321 WHERE id = $1",
        "UPDATE batch SET bulk_minutes = -1 WHERE id = $1",
        "UPDATE batch SET bake_result = 'great' WHERE id = $1",
        "UPDATE batch SET oven_note = repeat('x', 201) WHERE id = $1",
        "UPDATE batch SET next_time = repeat('x', 1001) WHERE id = $1",
        "UPDATE batch SET notes = repeat('x', 2001) WHERE id = $1",
        "UPDATE batch SET oven_note = NULL WHERE id = $1",
    ] {
        let result = sqlx::query(statement)
            .bind(id.get())
            .execute(&mut *conn)
            .await;
        assert!(result.is_err(), "{statement}");
    }
    sqlx::query(
        "UPDATE batch SET dough_temp_tenths_c = 600, water_temp_tenths_c = -50,
            bulk_minutes = 4320, bake_result = 'poor' WHERE id = $1",
    )
    .bind(id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn last_time_is_the_latest_earlier_batch_of_the_recipe_with_a_record(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let first = day(&mut conn, date(2026, 12, 5)).await;
    let second = day(&mut conn, date(2026, 12, 12)).await;
    let third = day(&mut conn, date(2026, 12, 19)).await;
    let (recipe, desem) = bread(&mut conn, "Desembrood").await;
    let (other_recipe, spelt) = bread(&mut conn, "Speltbrood").await;

    let recorded = batch(&mut conn, first, desem).await;
    let empty = batch(&mut conn, first, desem).await;
    let other = batch(&mut conn, second, spelt).await;
    let current = batch(&mut conn, second, desem).await;
    let later = batch(&mut conn, third, desem).await;

    assert_eq!(record::last_time(&mut conn, current).await.unwrap(), None);
    assert_eq!(
        record::latest_next_time(&mut conn, recipe).await.unwrap(),
        None
    );

    save(&mut conn, recorded, Change::DoughTemp(Some(255))).await;
    save(&mut conn, recorded, Change::Rating(Some(Rating::Good))).await;
    save(
        &mut conn,
        recorded,
        Change::NextTime("Warmer water".to_owned()),
    )
    .await;
    save(
        &mut conn,
        other,
        Change::NextTime("Andere bloem".to_owned()),
    )
    .await;
    save(&mut conn, later, Change::NextTime("Later".to_owned())).await;
    save(&mut conn, empty, Change::Notes("x".to_owned())).await;
    save(&mut conn, empty, Change::Notes(String::new())).await;

    let last = record::last_time(&mut conn, current)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        last.batch_id, recorded,
        "not the emptied one, nor another recipe"
    );
    assert_eq!(last.bake_day_id, first);
    assert_eq!(last.code.to_string(), "261205-1");
    assert_eq!(last.record.dough_temp, Some(255));
    assert_eq!(last.record.rating, Some(Rating::Good));
    assert_eq!(last.record.next_time, "Warmer water");

    save(&mut conn, empty, Change::Oven("Te heet".to_owned())).await;
    let last = record::last_time(&mut conn, current)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last.batch_id, empty, "the second mix of that day is later");
    assert_eq!(
        record::last_time(&mut conn, recorded).await.unwrap(),
        None,
        "nothing before the first"
    );
    assert_eq!(
        record::last_time(&mut conn, later)
            .await
            .unwrap()
            .map(|e| e.batch_id),
        Some(empty)
    );

    let next = record::latest_next_time(&mut conn, recipe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (next.batch_id, next.record.next_time.as_str()),
        (later, "Later")
    );
    let next = record::latest_next_time(&mut conn, other_recipe)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.batch_id, other);
}
