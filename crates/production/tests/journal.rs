//! The bake journal against the database (F26): entries, activity lines, days and months.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use bakedays::{NewBakeDay, days};
use domain::{BakeDayId, Clock, JournalEntryId, PickupLocationId, ProductId, StaffUserId};
use jiff::Timestamp;
use jiff::civil::{Date, date};
use orders::audit::Actor;
use production::Error;
use production::batches::{self, Actual, Adjustment};
use production::journal::{
    self, Author, EntryInput, Kind, Line, SignInMethod, Subject, SwappedPart,
};
use recipes::cost::UnitPrice;
use recipes::prices::{self, NewPrice};
use recipes::recipes::{self as store};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput, RecipeKind,
    ingredients,
};
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;

const DE_PROEF: PickupLocationId = PickupLocationId::new(1);

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn clock(at: &str) -> FakeClock {
    FakeClock::new(ts(at))
}

async fn staff(conn: &mut PgConnection, name: &str) -> StaffUserId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO staff_user (oidc_sub, name, role) VALUES ($1, $1, 'baker') RETURNING id",
    )
    .bind(name)
    .fetch_one(conn)
    .await
    .unwrap();
    StaffUserId::new(id)
}

fn note(day: Date, text: &str) -> EntryInput {
    EntryInput {
        day,
        note: text.to_owned(),
        kitchen_temp_tenths_c: None,
        humidity_pct: None,
    }
}

async fn ingredient(
    conn: &mut PgConnection,
    name: &str,
    role: IngredientRole,
) -> recipes::Ingredient {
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
}

async fn price_at(conn: &mut PgConnection, ingredient: &recipes::Ingredient, at: &str) {
    prices::add(
        conn,
        &clock(at),
        &NewPrice {
            ingredient_id: ingredient.id,
            price: UnitPrice::per_kg(domain::Money::from_cents(120)),
            valid_from: date(2026, 1, 1),
            by: None,
        },
    )
    .await
    .unwrap();
}

struct Kitchen {
    day: BakeDayId,
    recipe: domain::RecipeId,
    bread: ProductId,
    flour: recipes::Ingredient,
}

/// Saturday 5 December 2026, a bread from a 100/75 recipe.
async fn kitchen(conn: &mut PgConnection) -> Kitchen {
    let day = days::create(
        conn,
        &NewBakeDay {
            date: date(2026, 12, 5),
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
                    pct: Pct::from_thousandths(100_000),
                    part: LinePart::Ingredient(flour.id),
                },
                LineInput {
                    pct: Pct::from_thousandths(75_000),
                    part: LinePart::Ingredient(water.id),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let bread: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ('Desem wit', 450, 9, 800, 900, true) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let bread = ProductId::new(bread);
    store::link_product(conn, recipe.id, bread).await.unwrap();
    Kitchen {
        day,
        recipe: recipe.id,
        bread,
        flour,
    }
}

type DayCounts = (Date, u32, u32);

fn kinds(lines: &[Line]) -> Vec<&'static str> {
    lines
        .iter()
        .map(|line| match line {
            Line::Event(event) => event.kind.code(),
            Line::Entry(_) => "entry",
        })
        .collect()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_entry_is_validated(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    // 00:30 on 1 December in Amsterdam, still 30 November in UTC.
    let clock = clock("2026-11-30T23:30:00Z");
    let today = date(2026, 12, 1);
    let refused = |input: EntryInput| {
        let clock = &clock;
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            match journal::add(&mut conn, clock, anna, &input).await {
                Err(Error::Invalid(field)) => field,
                other => panic!("{other:?}"),
            }
        }
    };

    assert_eq!(refused(note(today, &"a".repeat(2001))).await, "note");
    assert_eq!(refused(note(today, "   ")).await, "note");
    assert_eq!(refused(note(today, "nul\0byte")).await, "note");
    assert_eq!(refused(note(date(2026, 12, 2), "morgen")).await, "day");
    for temp in [-1, 501] {
        let input = EntryInput {
            kitchen_temp_tenths_c: Some(temp),
            ..note(today, "warm")
        };
        assert_eq!(refused(input).await, "kitchen_temp");
    }
    let input = EntryInput {
        humidity_pct: Some(101),
        ..note(today, "vochtig")
    };
    assert_eq!(refused(input).await, "humidity");

    let long = journal::add(&mut conn, &clock, anna, &note(today, &"é".repeat(2000)))
        .await
        .unwrap();
    assert_eq!(long.note.chars().count(), 2000);
    for (temp, humidity) in [(0, 0), (500, 100)] {
        let entry = journal::add(
            &mut conn,
            &clock,
            anna,
            &EntryInput {
                kitchen_temp_tenths_c: Some(temp),
                humidity_pct: Some(humidity),
                ..note(today, "")
            },
        )
        .await
        .unwrap();
        assert_eq!(entry.note, "", "a measurement alone is an entry");
        assert_eq!(entry.kitchen_temp_tenths_c, Some(temp));
        assert_eq!(entry.humidity_pct, Some(humidity));
    }
    let trimmed = journal::add(&mut conn, &clock, anna, &note(today, "  deeg te nat \n"))
        .await
        .unwrap();
    assert_eq!(trimmed.note, "deeg te nat");
    assert_eq!(trimmed.day, today);
    assert_eq!(trimmed.created_at, clock.now());
    assert_eq!(
        trimmed.author,
        Author::Staff {
            id: anna,
            name: "Anna".to_owned()
        }
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_author_named_by_an_address_is_left_unnamed(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let owner = staff(&mut conn, "owner@example.org").await;
    let clock = clock("2026-12-02T10:00:00Z");
    let today = date(2026, 12, 2);
    let added = journal::add(&mut conn, &clock, owner, &note(today, "oven op 250"))
        .await
        .unwrap();
    let unnamed = Author::Staff {
        id: owner,
        name: String::new(),
    };
    assert_eq!(added.author, unnamed);
    assert!(added.written_by(owner));
    let listed = journal::entries(&mut conn, today).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].author, unnamed);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_table_refuses_what_the_store_refuses(pool: PgPool) {
    for (note, temp, humidity) in [
        ("a".repeat(2001), None, None),
        (String::new(), None, None),
        ("x".to_owned(), Some(501), None),
        ("x".to_owned(), Some(-1), None),
        ("x".to_owned(), None, Some(101)),
    ] {
        let refused = sqlx::query(
            "INSERT INTO journal_entry (day, note, kitchen_temp_tenths_c, humidity_pct, created_at)
            VALUES ('2026-12-01', $1, $2, $3, now())",
        )
        .bind(&note)
        .bind(temp)
        .bind(humidity)
        .execute(&pool)
        .await;
        assert!(refused.is_err(), "{note:.10} {temp:?} {humidity:?}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_author_changes_an_entry(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    let bram = staff(&mut conn, "Bram").await;
    let clock = clock("2026-12-01T08:00:00Z");
    let today = date(2026, 12, 1);
    let entry = journal::add(&mut conn, &clock, anna, &note(today, "oven 1 trekt"))
        .await
        .unwrap();
    assert!(entry.written_by(anna));
    assert!(!entry.written_by(bram));

    let refused = journal::edit(
        &mut conn,
        &clock,
        bram,
        entry.id,
        &note(today, "niet van mij"),
    )
    .await;
    assert!(matches!(refused, Err(Error::NotYours)), "{refused:?}");
    let missing = journal::edit(
        &mut conn,
        &clock,
        anna,
        JournalEntryId::new(entry.id.get() + 100),
        &note(today, "weg"),
    )
    .await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
    let future = journal::edit(
        &mut conn,
        &clock,
        anna,
        entry.id,
        &note(date(2026, 12, 2), "x"),
    )
    .await;
    assert!(matches!(future, Err(Error::Invalid("day"))), "{future:?}");
    let invalid = journal::edit(&mut conn, &clock, anna, entry.id, &note(today, "")).await;
    assert!(
        matches!(invalid, Err(Error::Invalid("note"))),
        "{invalid:?}"
    );

    clock.set(ts("2026-12-01T09:00:00Z"));
    let edited = journal::edit(
        &mut conn,
        &clock,
        anna,
        entry.id,
        &EntryInput {
            kitchen_temp_tenths_c: Some(215),
            humidity_pct: Some(64),
            ..note(date(2026, 11, 30), "oven 1 trekt naar links")
        },
    )
    .await
    .unwrap();
    assert_eq!(edited.note, "oven 1 trekt naar links");
    assert_eq!(edited.day, date(2026, 11, 30));
    assert_eq!(edited.kitchen_temp_tenths_c, Some(215));
    assert_eq!(edited.humidity_pct, Some(64));
    assert_eq!(edited.created_at, entry.created_at);
    assert_eq!(edited.updated_at, Some(ts("2026-12-01T09:00:00Z")));
    assert!(journal::entries(&mut conn, today).await.unwrap().is_empty());
    assert_eq!(
        journal::entries(&mut conn, date(2026, 11, 30))
            .await
            .unwrap(),
        [edited]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_removed_author_keeps_the_entry(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    let bram = staff(&mut conn, "Bram").await;
    let clock = clock("2026-12-01T08:00:00Z");
    let today = date(2026, 12, 1);
    let first = journal::add(&mut conn, &clock, anna, &note(today, "nieuwe meel"))
        .await
        .unwrap();
    let second = journal::add(&mut conn, &clock, bram, &note(today, "starter traag"))
        .await
        .unwrap();

    sqlx::query("UPDATE staff_user SET active = false WHERE id = $1")
        .bind(anna.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("DELETE FROM staff_user WHERE id = $1")
        .bind(bram.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let entries = journal::entries(&mut conn, today).await.unwrap();
    let notes: Vec<(&str, &Author)> = entries
        .iter()
        .map(|e| (e.note.as_str(), &e.author))
        .collect();
    assert_eq!(
        notes,
        [
            ("nieuwe meel", &Author::Removed),
            ("starter traag", &Author::Removed)
        ]
    );
    let refused = journal::edit(&mut conn, &clock, bram, second.id, &note(today, "x")).await;
    assert!(matches!(refused, Err(Error::NotYours)), "{refused:?}");
    let refused = journal::edit(&mut conn, &clock, anna, first.id, &note(today, "x")).await;
    assert!(
        matches!(refused, Err(Error::NotYours)),
        "deactivated: {refused:?}"
    );
    assert_eq!(
        journal::get(&mut conn, first.id).await.unwrap().note,
        "nieuwe meel"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn days_follow_amsterdam_time_across_summer_and_winter_time(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let later = clock("2027-01-01T12:00:00Z");
    // Summer time ends on 25 October 2026 (a 25-hour day) and starts on 29 March 2026
    // (a 23-hour day).
    for at in [
        "2026-10-24T21:59:59Z",
        "2026-10-24T22:00:00Z",
        "2026-10-25T22:59:59Z",
        "2026-10-25T23:00:00Z",
        "2026-03-28T22:59:59Z",
        "2026-03-28T23:00:00Z",
        "2026-03-29T21:59:59Z",
        "2026-03-29T22:00:00Z",
    ] {
        price_at(&mut conn, &flour, at).await;
    }
    let times = |day: journal::Day| -> Vec<Timestamp> { day.lines.iter().map(Line::at).collect() };
    assert_eq!(
        times(
            journal::day(&mut conn, &later, date(2026, 10, 25))
                .await
                .unwrap()
        ),
        [ts("2026-10-24T22:00:00Z"), ts("2026-10-25T22:59:59Z")]
    );
    assert_eq!(
        times(
            journal::day(&mut conn, &later, date(2026, 10, 24))
                .await
                .unwrap()
        ),
        [ts("2026-10-24T21:59:59Z")]
    );
    assert_eq!(
        times(
            journal::day(&mut conn, &later, date(2026, 10, 26))
                .await
                .unwrap()
        ),
        [ts("2026-10-25T23:00:00Z")]
    );
    assert_eq!(
        times(
            journal::day(&mut conn, &later, date(2026, 3, 29))
                .await
                .unwrap()
        ),
        [ts("2026-03-28T23:00:00Z"), ts("2026-03-29T21:59:59Z")]
    );
    assert_eq!(
        times(
            journal::day(&mut conn, &later, date(2026, 3, 28))
                .await
                .unwrap()
        ),
        [ts("2026-03-28T22:59:59Z")]
    );
    assert_eq!(
        times(
            journal::day(&mut conn, &later, date(2026, 3, 30))
                .await
                .unwrap()
        ),
        [ts("2026-03-29T22:00:00Z")]
    );

    let before = clock("2026-10-25T12:00:00Z");
    assert_eq!(
        times(
            journal::day(&mut conn, &before, date(2026, 10, 25))
                .await
                .unwrap()
        ),
        [ts("2026-10-24T22:00:00Z")],
        "activity after now is left out"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn entries_and_activity_merge_in_time_order(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let anna = staff(&mut conn, "Anna").await;
    let baker = Actor::Staff(anna);
    let clock = clock("2026-12-03T06:00:00Z");
    let day = date(2026, 12, 3);

    sqlx::query(
        "UPDATE bake_day SET status = 'closed', opens_at = '2026-12-03T05:00:00Z',
            cutoff_at = '2026-12-03T19:00:00Z' WHERE id = $1",
    )
    .bind(k.day.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let batch = batches::start_manual(&mut conn, k.day, k.bread, 12, baker, &clock)
        .await
        .unwrap();
    clock.set(ts("2026-12-03T07:00:00Z"));
    journal::add(
        &mut conn,
        &clock,
        anna,
        &EntryInput {
            kitchen_temp_tenths_c: Some(198),
            humidity_pct: Some(58),
            ..note(day, "koude keuken")
        },
    )
    .await
    .unwrap();
    let water = batches::get(&mut conn, batch).await.unwrap().lines[1].id;
    batches::adjust(
        &mut conn,
        batch,
        &Adjustment {
            lines: vec![(water, Pct::from_thousandths(72_000))],
            ..Adjustment::default()
        },
        baker,
        &clock,
    )
    .await
    .unwrap();
    clock.set(ts("2026-12-03T08:00:00Z"));
    batches::mark_mixed(&mut conn, batch, baker, &clock)
        .await
        .unwrap();
    clock.set(ts("2026-12-03T09:00:00Z"));
    let promoted = batches::promote(
        &mut conn,
        batch,
        &i18n::Translator::dutch().unwrap(),
        baker,
        &clock,
    )
    .await
    .unwrap();
    clock.set(ts("2026-12-03T12:00:00Z"));
    batches::record_actuals(
        &mut conn,
        batch,
        &[Actual {
            product_id: k.bread,
            pieces: 11,
            waste: 1,
        }],
        baker,
        &clock,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE batch SET allergens = '{}', ingredient_names = '{}', ingredient_emphasis = '{}',
            allergens_approved_by = $2, allergens_approved_at = '2026-12-03T12:30:00Z'
        WHERE id = $1",
    )
    .bind(batch.get())
    .bind(anna.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    price_at(&mut conn, &k.flour, "2026-12-03T13:00:00Z").await;
    sqlx::query(
        "UPDATE product SET allergens_approved_by = $2,
            allergens_approved_at = '2026-12-03T14:00:00Z' WHERE id = $1",
    )
    .bind(k.bread.get())
    .bind(anna.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    clock.set(ts("2026-12-03T15:00:00Z"));
    journal::add(&mut conn, &clock, anna, &note(day, "mooie korst"))
        .await
        .unwrap();

    clock.set(ts("2026-12-04T12:00:00Z"));
    let journal = journal::day(&mut conn, &clock, day).await.unwrap();
    assert_eq!(journal.day, day);
    assert_eq!(
        kinds(&journal.lines),
        [
            "drop-opened",
            "batch-started",
            "recipe-version-frozen",
            "entry",
            "batch-mixed",
            "recipe-version-from-batch",
            "batch-baked",
            "batch-label-approved",
            "ingredient-price-added",
            "product-approved",
            "entry",
            "drop-closed",
        ]
    );
    let times: Vec<Timestamp> = journal.lines.iter().map(Line::at).collect();
    assert!(times.is_sorted(), "{times:?}");

    let events: Vec<&journal::Event> = journal
        .lines
        .iter()
        .filter_map(|line| match line {
            Line::Event(event) => Some(event),
            Line::Entry(_) => None,
        })
        .collect();
    let drop_link = format!("/staff/bake-days/{}", k.day.get());
    let batch_link = format!("/staff/bake-days/{}/batches/{}", k.day.get(), batch.get());
    for event in &events {
        let expected = match event.kind {
            Kind::DropOpened | Kind::DropClosed | Kind::DropCancelled | Kind::DropDone => {
                drop_link.clone()
            }
            Kind::BatchStarted
            | Kind::BatchMixed
            | Kind::BatchBaked
            | Kind::BatchRecorded
            | Kind::BatchLabelApproved => batch_link.clone(),
            Kind::RecipeVersionInUse
            | Kind::RecipeImported
            | Kind::RecipeLineSwapped
            | Kind::StaffSignedIn
            | Kind::KitchenMayContainApproved => {
                panic!("not in this day: {event:?}")
            }
            Kind::RecipeVersionFromBatch => format!(
                "/staff/recipes/{}/versions/{}",
                promoted.recipe_id.get(),
                promoted.id.get()
            ),
            Kind::RecipeVersionFrozen => match &event.subject {
                Subject::RecipeVersion {
                    recipe_id,
                    version_id,
                    version,
                    ..
                } => {
                    assert_eq!(*version, 1);
                    format!(
                        "/staff/recipes/{}/versions/{}",
                        recipe_id.get(),
                        version_id.get()
                    )
                }
                other => panic!("{other:?}"),
            },
            Kind::IngredientPriceAdded => format!("/staff/ingredients/{}", k.flour.id.get()),
            Kind::ProductApproved => format!("/staff/products/{}", k.bread.get()),
        };
        assert_eq!(event.link, expected, "{:?}", event.kind);
        assert_eq!(
            event.scheduled,
            matches!(event.kind, Kind::DropOpened | Kind::DropClosed)
        );
    }
    let baked = events.iter().find(|e| e.kind == Kind::BatchBaked).unwrap();
    match &baked.subject {
        Subject::Batch {
            code,
            recipe,
            pieces,
            ..
        } => {
            assert_eq!(code.to_string(), "261205-1");
            assert_eq!(recipe, "Desembrood");
            assert_eq!(pieces.len(), 1);
            assert_eq!(pieces[0].product, "Desem wit");
            assert_eq!(
                (pieces[0].planned, pieces[0].actual, pieces[0].waste),
                (12, Some(11), Some(1))
            );
        }
        other => panic!("{other:?}"),
    }
    let from_batch = events
        .iter()
        .find(|e| e.kind == Kind::RecipeVersionFromBatch)
        .unwrap();
    assert!(
        matches!(&from_batch.subject, Subject::RecipeVersion { version: 2, from_batch: Some(code), .. } if code.to_string() == "261205-1"),
        "{from_batch:?}"
    );
    let first_note = journal
        .lines
        .iter()
        .find_map(|line| match line {
            Line::Entry(entry) => Some(entry),
            Line::Event(_) => None,
        })
        .unwrap();
    assert_eq!(first_note.kitchen_temp_tenths_c, Some(198));
    assert_eq!(first_note.humidity_pct, Some(58));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_drop_shows_only_what_its_status_proves(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let clock = clock("2026-12-04T12:00:00Z");
    let day = date(2026, 12, 3);
    for (status, expected) in [
        ("draft", vec![]),
        ("open", vec!["drop-opened"]),
        ("closed", vec!["drop-opened", "drop-closed"]),
        ("cancelled", vec![]),
    ] {
        let message = (status == "cancelled").then_some("ziek");
        sqlx::query(
            "UPDATE bake_day SET status = $2, cancel_message = $3,
                opens_at = '2026-12-03T05:00:00Z', cutoff_at = '2026-12-03T19:00:00Z'
            WHERE id = $1",
        )
        .bind(k.day.get())
        .bind(status)
        .bind(message)
        .execute(&mut *conn)
        .await
        .unwrap();
        let lines = journal::day(&mut conn, &clock, day).await.unwrap().lines;
        assert_eq!(kinds(&lines), expected, "{status}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn activity_lines_hold_no_customer_data(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let clock = clock("2026-12-03T06:00:00Z");
    sqlx::query(
        "INSERT INTO customer (email, name, phone, created_at)
        VALUES ('jansen@example.test', 'Fenna Jansen', '0612345678', now())",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO audit_log (entity, entity_id, action, after, actor, at)
        VALUES ('order', 1, 'created',
            '{\"customer_name\": \"Fenna Jansen\", \"email\": \"jansen@example.test\"}',
            'customer:1', '2026-12-03T06:00:00Z')",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    batches::start_manual(&mut conn, k.day, k.bread, 5, Actor::System("test"), &clock)
        .await
        .unwrap();

    clock.set(ts("2026-12-04T00:00:00Z"));
    let day = journal::day(&mut conn, &clock, date(2026, 12, 3))
        .await
        .unwrap();
    assert!(!day.lines.is_empty());
    let shown = format!("{day:?}");
    for private in ["Jansen", "jansen@", "0612345678", "customer"] {
        assert!(!shown.contains(private), "{private} in {shown}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn months_list_active_days_newest_first_by_page(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let now = clock("2026-11-20T12:00:00Z");
    for day in [
        date(2026, 9, 2),
        date(2026, 10, 7),
        date(2026, 10, 7),
        date(2026, 10, 14),
        date(2026, 11, 3),
    ] {
        journal::add(&mut conn, &now, anna, &note(day, "notitie"))
            .await
            .unwrap();
    }
    // 00:30 on 1 November in Amsterdam: November, not October.
    price_at(&mut conn, &flour, "2026-10-31T23:30:00Z").await;
    price_at(&mut conn, &flour, "2026-11-03T10:00:00Z").await;
    // After now: not counted.
    price_at(&mut conn, &flour, "2026-12-01T10:00:00Z").await;

    let page = journal::months(&mut conn, &now, None, 2).await.unwrap();
    let shown: Vec<(Date, Vec<DayCounts>)> = page
        .months
        .iter()
        .map(|m| {
            (
                m.month,
                m.days
                    .iter()
                    .map(|d| (d.day, d.entries, d.events))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                date(2026, 11, 1),
                vec![(date(2026, 11, 3), 1, 1), (date(2026, 11, 1), 0, 1)]
            ),
            (
                date(2026, 10, 1),
                vec![(date(2026, 10, 14), 1, 0), (date(2026, 10, 7), 2, 0)]
            ),
        ]
    );
    assert_eq!(page.older, Some(date(2026, 10, 1)));

    let next = journal::months(&mut conn, &now, page.older, 2)
        .await
        .unwrap();
    assert_eq!(next.months.len(), 1);
    assert_eq!(next.months[0].month, date(2026, 9, 1));
    assert_eq!(next.months[0].days[0].day, date(2026, 9, 2));
    assert_eq!(next.older, None);

    let exact = journal::months(&mut conn, &now, None, 3).await.unwrap();
    assert_eq!(exact.months.len(), 3);
    assert_eq!(exact.older, None, "nothing before September");

    let empty = journal::months(&mut conn, &now, Some(date(2026, 9, 1)), 2)
        .await
        .unwrap();
    assert!(empty.months.is_empty());
    assert_eq!(empty.older, None);

    let none = journal::months(&mut conn, &now, None, 0).await.unwrap();
    assert!(none.months.is_empty());
    assert_eq!(none.older, None, "an empty page never points further");
}

fn drop_lines(lines: &[Line]) -> Vec<(&'static str, Timestamp, bool, bool)> {
    lines
        .iter()
        .filter_map(|line| match line {
            Line::Event(journal::Event {
                at,
                kind,
                subject: Subject::Drop { automatic, .. },
                scheduled,
                ..
            }) => Some((kind.code(), *at, *automatic, *scheduled)),
            _ => None,
        })
        .collect()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn drop_lines_use_the_recorded_times_by_hand_or_by_the_job(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let anna = Actor::Staff(staff(&mut conn, "Anna").await);
    let job = Actor::System("bake-days");
    let planned = days::get(&mut conn, k.day).await.unwrap();
    days::update_schedule(
        &mut conn,
        k.day,
        &bakedays::Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-12-01T05:00:00Z")),
            cutoff_at: planned.cutoff_at,
        },
    )
    .await
    .unwrap();
    sellable(&mut conn, k.day, k.bread).await;
    let clock = clock("2026-12-01T10:15:00Z");
    days::open(&mut conn, &clock, k.day, anna).await.unwrap();
    clock.set(ts("2026-12-03T19:00:05Z"));
    days::close(&mut conn, &clock, k.day, job).await.unwrap();
    clock.set(ts("2026-12-04T08:00:00Z"));
    days::cancel(&mut conn, &clock, k.day, "ziek", anna)
        .await
        .unwrap();

    let next = days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 12),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap()
    .id;
    sellable(&mut conn, next, k.bread).await;
    clock.set(ts("2026-12-08T07:00:00Z"));
    days::open(&mut conn, &clock, next, job).await.unwrap();
    clock.set(ts("2026-12-12T14:00:00Z"));
    days::close(&mut conn, &clock, next, anna).await.unwrap();
    days::finish(&mut conn, &clock, next, anna).await.unwrap();

    clock.set(ts("2026-12-20T12:00:00Z"));
    let on = |day| {
        let clock = &clock;
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.unwrap();
            let lines = journal::day(&mut conn, clock, day).await.unwrap().lines;
            drop_lines(&lines)
                .into_iter()
                .map(|(kind, at, automatic, scheduled)| (kind.to_owned(), at, automatic, scheduled))
                .collect::<Vec<_>>()
        }
    };
    let line = |kind: &str, at: &str, automatic| (kind.to_owned(), ts(at), automatic, false);
    assert_eq!(
        on(date(2026, 12, 1)).await,
        [line("drop-opened", "2026-12-01T10:15:00Z", false)],
        "the real opening, not the planned 05:00"
    );
    assert_eq!(
        on(date(2026, 12, 3)).await,
        [line("drop-closed", "2026-12-03T19:00:05Z", true)]
    );
    assert_eq!(
        on(date(2026, 12, 4)).await,
        [line("drop-cancelled", "2026-12-04T08:00:00Z", false)]
    );
    assert_eq!(
        on(date(2026, 12, 8)).await,
        [line("drop-opened", "2026-12-08T07:00:00Z", true)]
    );
    assert_eq!(
        on(date(2026, 12, 12)).await,
        [
            line("drop-closed", "2026-12-12T14:00:00Z", false),
            line("drop-done", "2026-12-12T14:00:00Z", false),
        ]
    );

    let page = journal::months(&mut conn, &clock, None, 1).await.unwrap();
    let counted: Vec<(Date, u32)> = page.months[0]
        .days
        .iter()
        .map(|d| (d.day, d.events))
        .filter(|(day, _)| [1, 3, 4, 8, 12].contains(&day.day()))
        .collect();
    assert_eq!(
        counted,
        [
            (date(2026, 12, 12), 2),
            (date(2026, 12, 8), 1),
            (date(2026, 12, 4), 1),
            (date(2026, 12, 3), 1),
            (date(2026, 12, 1), 1),
        ]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn versions_in_use_and_every_approval_get_a_line(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let anna = staff(&mut conn, "Anna").await;
    let clock = clock("2026-12-02T09:00:00Z");
    let dough = k.recipe;
    let v1 = store::versions(&mut conn, dough).await.unwrap()[0].id;
    store::freeze(
        &mut conn,
        dough,
        v1,
        &FakeClock::new(ts("2026-12-01T09:00:00Z")),
    )
    .await
    .unwrap();
    let v2 = store::new_version(&mut conn, dough).await.unwrap();
    store::set_current(&mut conn, &clock, dough, v2.id, anna)
        .await
        .unwrap();

    let roll: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece)
        VALUES ('Krentenbol', 120, 9, 80, 90) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let roll = ProductId::new(roll);
    for at in ["2026-12-02T10:00:00Z", "2026-12-02T11:00:00Z"] {
        clock.set(ts(at));
        let product = catalog::products::get(&mut conn, roll).await.unwrap();
        catalog::products::approve_allergens(
            &mut conn,
            roll,
            &product.allergen_info,
            product.allergen_revision,
            anna,
            &clock,
        )
        .await
        .unwrap();
    }
    clock.set(ts("2026-12-02T12:00:00Z"));
    catalog::company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), anna, &clock)
        .await
        .unwrap();

    clock.set(ts("2026-12-03T12:00:00Z"));
    let lines = journal::day(&mut conn, &clock, date(2026, 12, 2))
        .await
        .unwrap()
        .lines;
    let shown: Vec<(&str, Timestamp, String)> = lines
        .iter()
        .filter_map(|line| match line {
            Line::Event(event) => Some((event.kind.code(), event.at, event.link.clone())),
            Line::Entry(_) => None,
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                "recipe-version-in-use",
                ts("2026-12-02T09:00:00Z"),
                format!("/staff/recipes/{}/versions/{}", dough.get(), v2.id.get())
            ),
            (
                "product-approved",
                ts("2026-12-02T10:00:00Z"),
                format!("/staff/products/{}", roll.get())
            ),
            (
                "product-approved",
                ts("2026-12-02T11:00:00Z"),
                format!("/staff/products/{}", roll.get())
            ),
            (
                "kitchen-may-contain-approved",
                ts("2026-12-02T12:00:00Z"),
                "/staff/products/may-contain".to_owned()
            ),
        ],
        "both approvals, the current one only once"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_opening_from_before_recording_stays_scheduled_next_to_a_recorded_close(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    sqlx::query(
        "UPDATE bake_day SET status = 'open', opens_at = '2026-12-01T05:00:00Z' WHERE id = $1",
    )
    .bind(k.day.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let clock = clock("2026-12-03T19:00:05Z");
    days::close(&mut conn, &clock, k.day, Actor::System("bake-days"))
        .await
        .unwrap();

    clock.set(ts("2026-12-20T12:00:00Z"));
    let opened = journal::day(&mut conn, &clock, date(2026, 12, 1))
        .await
        .unwrap()
        .lines;
    assert_eq!(
        drop_lines(&opened),
        [("drop-opened", ts("2026-12-01T05:00:00Z"), false, true)]
    );
    let closed = journal::day(&mut conn, &clock, date(2026, 12, 3))
        .await
        .unwrap()
        .lines;
    assert_eq!(
        drop_lines(&closed),
        [("drop-closed", ts("2026-12-03T19:00:05Z"), true, false)],
        "no scheduled close at the deadline next to the recorded one"
    );
    let page = journal::months(&mut conn, &clock, None, 1).await.unwrap();
    let days: Vec<Date> = page.months[0].days.iter().map(|d| d.day).collect();
    assert_eq!(days, [date(2026, 12, 3), date(2026, 12, 1)]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_imported_from_photos_gets_a_line_on_its_day(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    let (recipe, draft) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Fotobrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    orders::audit::record(
        &mut conn,
        &orders::audit::Entry {
            entity: store::AUDIT_ENTITY,
            entity_id: recipe.id.get(),
            action: store::AUDIT_IMPORTED,
            before: None,
            after: Some(serde_json::json!({ "ai_task_id": 1, "version_id": draft.id.get() })),
            actor: Actor::Staff(anna),
            at: ts("2026-12-02T09:30:00Z"),
        },
    )
    .await
    .unwrap();

    let clock = clock("2026-12-03T12:00:00Z");
    let page = journal::months(&mut conn, &clock, None, 1).await.unwrap();
    assert_eq!(page.months[0].days[0].day, date(2026, 12, 2), "{page:?}");
    assert_eq!(page.months[0].days[0].events, 1);
    let lines = journal::day(&mut conn, &clock, date(2026, 12, 2))
        .await
        .unwrap()
        .lines;
    let [Line::Event(event)] = lines.as_slice() else {
        panic!("{lines:?}");
    };
    assert_eq!(event.kind, Kind::RecipeImported);
    assert_eq!(event.link, format!("/staff/recipes/{}", recipe.id.get()));
    assert!(matches!(
        &event.subject,
        Subject::RecipeVersion { recipe, version: 1, .. } if recipe == "Fotobrood"
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_swapped_line_gets_a_line_on_its_day(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    let wheat = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let rye = ingredient(&mut conn, "Roggebloem", IngredientRole::Flour).await;
    let wholemeal = ingredient(&mut conn, "Roggevolkorenmeel", IngredientRole::Flour).await;
    let (recipe, draft) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Landbrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    let lines = vec![
        LineInput {
            pct: Pct::from_thousandths(80_000),
            part: LinePart::Ingredient(wheat.id),
        },
        LineInput {
            pct: Pct::from_thousandths(20_000),
            part: LinePart::Ingredient(rye.id),
        },
    ];
    store::save_draft(
        &mut conn,
        draft.id,
        &DraftInput {
            lines: lines.clone(),
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    store::edit_line(
        &mut conn,
        &clock("2026-12-02T09:30:00Z"),
        anna,
        draft.id,
        &store::stamp(&lines),
        &store::LineEdit::Swap {
            position: 1,
            part: LinePart::Ingredient(rye.id),
            to: LinePart::Ingredient(wholemeal.id),
        },
    )
    .await
    .unwrap();

    let clock = clock("2026-12-03T12:00:00Z");
    let page = journal::months(&mut conn, &clock, None, 1).await.unwrap();
    assert_eq!(page.months[0].days[0].day, date(2026, 12, 2), "{page:?}");
    assert_eq!(page.months[0].days[0].events, 1);
    let lines = journal::day(&mut conn, &clock, date(2026, 12, 2))
        .await
        .unwrap()
        .lines;
    let [Line::Event(event)] = lines.as_slice() else {
        panic!("{lines:?}");
    };
    assert_eq!(event.kind, Kind::RecipeLineSwapped);
    assert_eq!(event.at, ts("2026-12-02T09:30:00Z"));
    assert_eq!(
        event.link,
        format!(
            "/staff/recipes/{}/versions/{}",
            recipe.id.get(),
            draft.id.get()
        )
    );
    assert_eq!(
        event.subject,
        Subject::LineSwap {
            recipe_id: recipe.id,
            version_id: draft.id,
            recipe: "Landbrood".to_owned(),
            version: 1,
            from: SwappedPart {
                name: "Roggebloem".to_owned(),
                version: None,
            },
            to: SwappedPart {
                name: "Roggevolkorenmeel".to_owned(),
                version: None,
            },
        }
    );
}

async fn signed_in(conn: &mut PgConnection, staff: StaffUserId, method: &str, at: &str) {
    orders::audit::record(
        conn,
        &orders::audit::Entry {
            entity: "staff_user",
            entity_id: staff.get(),
            action: "signed_in",
            before: None,
            after: Some(serde_json::json!({ "method": method })),
            actor: Actor::Staff(staff),
            at: ts(at),
        },
    )
    .await
    .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_sign_ins_get_a_line_with_the_method(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let anna = staff(&mut conn, "Anna").await;
    let bob = staff(&mut conn, "Bob").await;
    signed_in(&mut conn, anna, "email-link", "2026-12-02T07:00:00Z").await;
    signed_in(&mut conn, anna, "passkey", "2026-12-02T08:00:00Z").await;
    signed_in(&mut conn, bob, "passkey", "2026-12-02T09:00:00Z").await;
    let owner = staff(&mut conn, "owner@example.org").await;
    signed_in(&mut conn, owner, "email-link", "2026-12-02T10:00:00Z").await;
    sqlx::query("UPDATE staff_user SET active = false WHERE id = $1")
        .bind(bob.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let clock = clock("2026-12-03T12:00:00Z");
    let page = journal::months(&mut conn, &clock, None, 1).await.unwrap();
    assert_eq!(page.months[0].days[0].day, date(2026, 12, 2), "{page:?}");
    assert_eq!(page.months[0].days[0].events, 4);
    let events: Vec<(Kind, Subject, String)> = journal::day(&mut conn, &clock, date(2026, 12, 2))
        .await
        .unwrap()
        .lines
        .into_iter()
        .map(|line| match line {
            Line::Event(event) => (event.kind, event.subject, event.link),
            Line::Entry(entry) => panic!("{entry:?}"),
        })
        .collect();
    let anna = Author::Staff {
        id: anna,
        name: "Anna".to_owned(),
    };
    assert_eq!(
        events,
        vec![
            (
                Kind::StaffSignedIn,
                Subject::SignIn {
                    staff: anna.clone(),
                    method: SignInMethod::EmailLink,
                },
                String::new(),
            ),
            (
                Kind::StaffSignedIn,
                Subject::SignIn {
                    staff: anna,
                    method: SignInMethod::Passkey,
                },
                String::new(),
            ),
            (
                Kind::StaffSignedIn,
                Subject::SignIn {
                    staff: Author::Removed,
                    method: SignInMethod::Passkey,
                },
                String::new(),
            ),
            (
                Kind::StaffSignedIn,
                Subject::SignIn {
                    staff: Author::Staff {
                        id: owner,
                        name: String::new(),
                    },
                    method: SignInMethod::EmailLink,
                },
                String::new(),
            ),
        ],
        "a name that is an address is left out"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_result_or_next_time_in_a_bake_record_gets_one_line_a_day(pool: PgPool) {
    use production::record::{self, Change, Rating};
    let mut conn = pool.acquire().await.unwrap();
    let k = kitchen(&mut conn).await;
    let anna = Actor::Staff(staff(&mut conn, "Anna").await);
    let batch = batches::start_manual(
        &mut conn,
        k.day,
        k.bread,
        12,
        anna,
        &clock("2026-12-05T05:00:00Z"),
    )
    .await
    .unwrap();
    for (change, at) in [
        (Change::DoughTemp(Some(255)), "2026-12-05T06:00:00Z"),
        (Change::Rating(Some(Rating::Good)), "2026-12-05T12:00:00Z"),
        (
            Change::NextTime("Korter".to_owned()),
            "2026-12-05T12:01:00Z",
        ),
        (
            Change::NextTime("Korter bulk".to_owned()),
            "2026-12-05T12:02:00Z",
        ),
        (Change::Oven("240 °C".to_owned()), "2026-12-05T12:03:00Z"),
        (Change::Rating(Some(Rating::Poor)), "2026-12-06T08:00:00Z"),
        (Change::Rating(None), "2026-12-06T09:00:00Z"),
        (
            Change::NextTime("Meer water".to_owned()),
            "2026-12-06T10:00:00Z",
        ),
        (Change::Rating(Some(Rating::Good)), "2026-12-07T07:00:00Z"),
        (Change::Rating(None), "2026-12-07T07:30:00Z"),
        (Change::NextTime(String::new()), "2026-12-07T08:00:00Z"),
    ] {
        record::save(&mut conn, batch, change, anna, &clock(at))
            .await
            .unwrap();
    }
    let now = clock("2026-12-08T12:00:00Z");
    let recorded = |lines: Vec<Line>| -> Vec<journal::Event> {
        lines
            .into_iter()
            .filter_map(|line| match line {
                Line::Event(event) if event.kind == Kind::BatchRecorded => Some(event),
                _ => None,
            })
            .collect()
    };

    let first = recorded(
        journal::day(&mut conn, &now, date(2026, 12, 5))
            .await
            .unwrap()
            .lines,
    );
    let [event] = first.as_slice() else {
        panic!("{first:?}");
    };
    assert_eq!(event.at, ts("2026-12-05T12:02:00Z"), "the last such change");
    assert_eq!(
        event.link,
        format!("/staff/bake-days/{}/batches/{}", k.day.get(), batch.get())
    );
    match &event.subject {
        Subject::BatchRecord {
            code,
            recipe,
            rating,
            next_time,
            ..
        } => {
            assert_eq!(code.to_string(), "261205-1");
            assert_eq!(recipe, "Desembrood");
            assert_eq!(*rating, Some(Rating::Good));
            assert_eq!(next_time, "Korter bulk");
        }
        other => panic!("{other:?}"),
    }

    let second = recorded(
        journal::day(&mut conn, &now, date(2026, 12, 6))
            .await
            .unwrap()
            .lines,
    );
    let [event] = second.as_slice() else {
        panic!("{second:?}");
    };
    assert_eq!(event.at, ts("2026-12-06T10:00:00Z"));
    assert!(
        matches!(
            &event.subject,
            Subject::BatchRecord { rating: None, next_time, .. } if next_time == "Meer water"
        ),
        "a cleared result is left out: {event:?}"
    );
    let cleared = journal::day(&mut conn, &now, date(2026, 12, 7))
        .await
        .unwrap();
    assert!(cleared.lines.is_empty(), "{cleared:?}");

    let page = journal::months(&mut conn, &now, None, 1).await.unwrap();
    let days: Vec<(Date, u32)> = page.months[0]
        .days
        .iter()
        .map(|d| (d.day, d.events))
        .collect();
    assert_eq!(
        days,
        [(date(2026, 12, 6), 1), (date(2026, 12, 5), 3)],
        "started, frozen and one record line; a temperature or a cleared note is no line"
    );
}

/// Approves the product's allergens and the kitchen-wide list in November, and puts the
/// product on the day's range, so the day can open.
async fn sellable(conn: &mut PgConnection, day: BakeDayId, product: ProductId) {
    sqlx::query(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role)
            VALUES ('test-approver', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
        kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
            may_contain_approved_at = '2026-11-01T10:00:00Z')
        UPDATE product SET allergens_approved_by = (SELECT id FROM baker),
            allergens_approved_at = '2026-11-01T10:00:00Z' WHERE id = $1",
    )
    .bind(product.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    bakedays::range::set_product(
        conn,
        day,
        &bakedays::BakeDayProduct {
            product_id: product,
            max_qty: Some(10),
        },
    )
    .await
    .unwrap();
}
