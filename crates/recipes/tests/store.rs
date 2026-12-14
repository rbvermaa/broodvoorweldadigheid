#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use domain::{
    Allergen, Clock, IngredientId, Money, ProductId, RecipeId, RecipeVersionId, StaffUserId,
};
use jiff::{SignedDuration, Timestamp};
use recipes::cost::UnitPrice;
use recipes::prices::{self, NewPrice};
use recipes::recipes::TakenIntoUse;
use recipes::{
    Amount, DraftInput, Error, Ingredient, IngredientInput, IngredientRole, LineInput, LinePart,
    Part, Pct, RecipeInput, RecipeKind, Version, ingredients, recipes as store,
};
use sqlx::pool::PoolConnection;
use sqlx::{Acquire, PgConnection, Postgres};
use testkit::FakeClock;

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn clock() -> FakeClock {
    FakeClock::new(ts("2026-12-01T10:00:00Z"))
}

fn baker() -> StaffUserId {
    StaffUserId::new(7)
}

fn pct(percent: u32) -> Pct {
    Pct::from_thousandths(percent * 1000)
}

fn ingredient_input(name: &str, role: IngredientRole) -> IngredientInput {
    IngredientInput {
        name: name.to_owned(),
        label_name: String::new(),
        role,
        hydration: None,
        supplier_name: String::new(),
        allergens: BTreeSet::new(),
    }
}

async fn ingredient(conn: &mut PgConnection, name: &str, role: IngredientRole) -> IngredientId {
    ingredients::create(conn, &ingredient_input(name, role))
        .await
        .unwrap()
        .id
}

async fn recipe(conn: &mut PgConnection, name: &str, kind: RecipeKind) -> (RecipeId, Version) {
    let (recipe, version) = store::create(
        conn,
        &RecipeInput {
            name: name.to_owned(),
            kind,
        },
    )
    .await
    .unwrap();
    (recipe.id, version)
}

fn line(part: LinePart, percent: u32) -> LineInput {
    LineInput {
        pct: pct(percent),
        part,
    }
}

fn draft(lines: Vec<LineInput>) -> DraftInput {
    DraftInput {
        lines,
        lead_time_hours: None,
        notes: String::new(),
    }
}

struct Kitchen {
    flour: IngredientId,
    water: IngredientId,
    salt: IngredientId,
}

async fn kitchen(conn: &mut PgConnection) -> Kitchen {
    Kitchen {
        flour: ingredient(conn, "Tarwebloem", IngredientRole::Flour).await,
        water: ingredient(conn, "Water", IngredientRole::Water).await,
        salt: ingredient(conn, "Zeezout", IngredientRole::Other).await,
    }
}

/// A levain recipe whose draft v1 is flour 100%, water 100%.
async fn levain(conn: &mut PgConnection, k: &Kitchen) -> (RecipeId, Version) {
    let (id, v1) = recipe(conn, "Desem", RecipeKind::Preferment).await;
    store::save_draft(
        conn,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 100),
            line(LinePart::Ingredient(k.water), 100),
        ]),
    )
    .await
    .unwrap();
    (id, v1)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ingredients_round_trip_and_names_are_unique(mut conn: PoolConnection<Postgres>) {
    let input = IngredientInput {
        name: " Speltbloem ".to_owned(),
        label_name: "SPELTbloem".to_owned(),
        role: IngredientRole::Flour,
        hydration: None,
        supplier_name: "Molen De Hoop".to_owned(),
        allergens: BTreeSet::from([Allergen::CerealsContainingGluten]),
    };
    let created = ingredients::create(&mut conn, &input).await.unwrap();
    assert_eq!(created.name, "Speltbloem");
    assert_eq!(created.label(), "SPELTbloem");
    assert_eq!(
        ingredients::get(&mut conn, created.id).await.unwrap(),
        created
    );

    let duplicate = ingredients::create(
        &mut conn,
        &ingredient_input("speltbloem", IngredientRole::Flour),
    )
    .await;
    assert!(matches!(duplicate, Err(Error::Duplicate)), "{duplicate:?}");
    let empty =
        ingredients::create(&mut conn, &ingredient_input("  ", IngredientRole::Other)).await;
    assert!(matches!(empty, Err(Error::Invalid("name"))), "{empty:?}");

    let water = ingredient(&mut conn, "Water", IngredientRole::Water).await;
    let mut changed = input.clone();
    changed.label_name = String::new();
    changed.allergens.clear();
    changed.role = IngredientRole::Other;
    let updated = ingredients::update(&mut conn, created.id, &changed)
        .await
        .unwrap();
    assert_eq!(updated.label(), "Speltbloem");
    assert!(updated.allergens.is_empty());
    assert_eq!(updated.role, IngredientRole::Other);

    let names: Vec<String> = ingredients::list(&mut conn)
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect();
    assert_eq!(names, vec!["Speltbloem", "Water"]);

    let taken = ingredients::update(&mut conn, water, &changed).await;
    assert!(matches!(taken, Err(Error::Duplicate)), "{taken:?}");
    let missing = ingredients::update(&mut conn, IngredientId::new(999), &changed).await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
    let blank = ingredients::update(
        &mut conn,
        water,
        &ingredient_input("", IngredientRole::Water),
    )
    .await;
    assert!(matches!(blank, Err(Error::Invalid("name"))), "{blank:?}");
    let gone = ingredients::get(&mut conn, IngredientId::new(999)).await;
    assert!(matches!(gone, Err(Error::NotFound)), "{gone:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_recipe_has_an_empty_current_draft(mut conn: PoolConnection<Postgres>) {
    let (id, v1) = recipe(&mut conn, "Desembrood wit", RecipeKind::Dough).await;
    assert_eq!(v1.version, 1);
    assert!(!v1.is_frozen());
    let fetched = store::get(&mut conn, id).await.unwrap();
    assert_eq!(fetched.current_version_id, Some(v1.id));
    assert_eq!(fetched.kind, RecipeKind::Dough);
    assert!(store::lines(&mut conn, v1.id).await.unwrap().is_empty());

    let duplicate = store::create(
        &mut conn,
        &RecipeInput {
            name: "desembrood WIT".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await;
    assert!(matches!(duplicate, Err(Error::Duplicate)), "{duplicate:?}");
    let empty = store::create(
        &mut conn,
        &RecipeInput {
            name: " ".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await;
    assert!(matches!(empty, Err(Error::Invalid("name"))), "{empty:?}");

    let renamed = store::update(
        &mut conn,
        id,
        &RecipeInput {
            name: "Wit desem".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    assert_eq!(renamed.name, "Wit desem");
    let missing = store::update(
        &mut conn,
        RecipeId::new(999),
        &RecipeInput {
            name: "X".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
    assert!(matches!(
        store::get(&mut conn, RecipeId::new(999)).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14_oven_temperatures_follow_the_other_field_until_explicitly_set(
    mut conn: PoolConnection<Postgres>,
) {
    let (id, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let empty = store::get(&mut conn, id).await.unwrap();
    assert_eq!((empty.preheat_temp_c, empty.bake_temp_c), (None, None));
    assert_eq!(empty.oven_temperatures(), None);

    let bake = store::set_bake_temp(&mut conn, id, Some(230))
        .await
        .unwrap();
    assert_eq!((bake.preheat_temp_c, bake.bake_temp_c), (None, Some(230)));
    assert_eq!(bake.oven_temperatures(), Some((230, 230)));
    store::set_bake_temp(&mut conn, id, Some(240))
        .await
        .unwrap();
    let hotter = store::get(&mut conn, id).await.unwrap();
    assert_eq!(hotter.preheat_temp_c, None);
    assert_eq!(hotter.oven_temperatures(), Some((240, 240)));

    store::set_preheat_temp(&mut conn, id, Some(240))
        .await
        .unwrap();
    let both = store::set_bake_temp(&mut conn, id, Some(210))
        .await
        .unwrap();
    assert_eq!(both.oven_temperatures(), Some((240, 210)));
    let renamed = store::change(&mut conn, id, |stored| RecipeInput {
        name: "Roggebrood".into(),
        kind: stored.kind,
    })
    .await
    .unwrap();
    assert_eq!(renamed.oven_temperatures(), Some((240, 210)));
    assert_eq!(renamed.current_version_id, Some(v1.id));
    let list = store::list(&mut conn).await.unwrap();
    assert_eq!(list[0].recipe, renamed);

    let preheat = store::set_bake_temp(&mut conn, id, None).await.unwrap();
    assert_eq!(
        (preheat.preheat_temp_c, preheat.bake_temp_c),
        (Some(240), None)
    );
    assert_eq!(preheat.oven_temperatures(), Some((240, 240)));
    let cooler = store::set_preheat_temp(&mut conn, id, Some(200))
        .await
        .unwrap();
    assert_eq!(cooler.bake_temp_c, None);
    assert_eq!(cooler.oven_temperatures(), Some((200, 200)));
    let cleared = store::set_preheat_temp(&mut conn, id, None).await.unwrap();
    assert_eq!(cleared.oven_temperatures(), None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14_oven_temperatures_accept_only_whole_degrees_from_one_to_five_hundred(
    mut conn: PoolConnection<Postgres>,
) {
    let (id, _) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::set_bake_temp(&mut conn, id, Some(1)).await.unwrap();
    store::set_preheat_temp(&mut conn, id, Some(500))
        .await
        .unwrap();
    for wrong in [i32::MIN, 0, 501, i32::MAX] {
        assert!(matches!(
            store::set_bake_temp(&mut conn, id, Some(wrong)).await,
            Err(Error::Invalid("bake_temp_c"))
        ));
        assert!(matches!(
            store::set_preheat_temp(&mut conn, id, Some(wrong)).await,
            Err(Error::Invalid("preheat_temp_c"))
        ));
    }
    let saved = store::get(&mut conn, id).await.unwrap();
    assert_eq!(saved.oven_temperatures(), Some((500, 1)));
    let missing = RecipeId::new(999_999);
    assert!(matches!(
        store::set_bake_temp(&mut conn, missing, Some(220)).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store::set_preheat_temp(&mut conn, missing, None).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14_oven_settings_are_only_available_on_dough_recipes(mut conn: PoolConnection<Postgres>) {
    let (id, _) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::set_bake_temp(&mut conn, id, Some(230))
        .await
        .unwrap();
    store::set_preheat_temp(&mut conn, id, Some(240))
        .await
        .unwrap();
    let changed = store::change(&mut conn, id, |stored| RecipeInput {
        name: stored.name.clone(),
        kind: RecipeKind::Preferment,
    })
    .await
    .unwrap();
    assert_eq!(changed.oven_temperatures(), None);
    assert_eq!((changed.preheat_temp_c, changed.bake_temp_c), (None, None));
    assert!(matches!(
        store::set_bake_temp(&mut conn, id, Some(205)).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store::set_preheat_temp(&mut conn, id, Some(235)).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_keeps_its_dough_weight_per_piece(mut conn: PoolConnection<Postgres>) {
    let (id, v1) = recipe(&mut conn, "Desembrood wit", RecipeKind::Dough).await;
    assert_eq!(
        store::get(&mut conn, id).await.unwrap().dough_g_per_piece,
        None
    );

    let saved = store::set_dough_per_piece(&mut conn, id, Some(850))
        .await
        .unwrap();
    assert_eq!(saved.dough_g_per_piece, Some(850));
    let fetched = store::get(&mut conn, id).await.unwrap();
    assert_eq!(fetched.dough_g_per_piece, Some(850));
    assert_eq!(fetched.current_version_id, Some(v1.id));

    for wrong in [0, store::MAX_DOUGH_PER_PIECE_G + 1] {
        let refused = store::set_dough_per_piece(&mut conn, id, Some(wrong)).await;
        assert!(
            matches!(refused, Err(Error::Invalid("dough_g_per_piece"))),
            "{wrong}: {refused:?}"
        );
    }
    let cleared = store::set_dough_per_piece(&mut conn, id, None)
        .await
        .unwrap();
    assert_eq!(cleared.dough_g_per_piece, None);
    let missing = store::set_dough_per_piece(&mut conn, RecipeId::new(999), Some(700)).await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_keeps_the_dough_weight_of_its_photos(mut conn: PoolConnection<Postgres>) {
    let (id, _) = recipe(&mut conn, "Desembrood wit", RecipeKind::Dough).await;
    assert_eq!(store::source_dough(&mut conn, id).await.unwrap(), None);

    store::set_source_dough(&mut conn, id, 1_920).await.unwrap();
    assert_eq!(
        store::source_dough(&mut conn, id).await.unwrap(),
        Some(1_920)
    );
    assert_eq!(
        store::get(&mut conn, id).await.unwrap().dough_g_per_piece,
        None,
        "a batch on a photo is not a piece"
    );

    for wrong in [0, store::MAX_SOURCE_DOUGH_G + 1] {
        let refused = store::set_source_dough(&mut conn, id, wrong).await;
        assert!(
            matches!(refused, Err(Error::Invalid("source_dough_g"))),
            "{wrong}: {refused:?}"
        );
    }
    assert_eq!(
        store::source_dough(&mut conn, id).await.unwrap(),
        Some(1_920)
    );
    let missing = RecipeId::new(999);
    assert!(matches!(
        store::set_source_dough(&mut conn, missing, 700).await,
        Err(Error::NotFound)
    ));
    assert_eq!(store::source_dough(&mut conn, missing).await.unwrap(), None);
    let refused = sqlx::query("UPDATE recipe SET source_dough_g = 0 WHERE id = $1")
        .bind(id.get())
        .execute(&mut *conn)
        .await;
    assert!(refused.is_err(), "the column refuses 0 g");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_draft_saves_lines_and_resolves_its_sub_recipes(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (_, levain_v1) = levain(&mut conn, &k).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let lines = vec![
        line(LinePart::Ingredient(k.flour), 90),
        line(LinePart::Ingredient(k.water), 65),
        line(LinePart::Ingredient(k.salt), 2),
        line(LinePart::Sub(levain_v1.id), 20),
    ];
    let saved = store::save_draft(
        &mut conn,
        v1.id,
        &DraftInput {
            lines: lines.clone(),
            lead_time_hours: Some(36),
            notes: "Desem 's avonds aanzetten".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(saved.id, v1.id);
    assert_eq!(saved.lead_time_hours, Some(36));
    assert_eq!(saved.notes, "Desem 's avonds aanzetten");
    assert_eq!(store::lines(&mut conn, v1.id).await.unwrap(), lines);

    let formula = store::formula(&mut conn, v1.id).await.unwrap();
    assert_eq!(formula.lines.len(), 4);
    let Part::Sub(sub) = &formula.lines[3].part else {
        panic!("sub-recipe line");
    };
    assert_eq!(sub.name, "Desem");
    assert_eq!(sub.kind, RecipeKind::Preferment);
    assert_eq!(sub.formula.lines.len(), 2);
    let analysis = formula.analysis().unwrap();
    assert_eq!(analysis.hydration, Some(pct(75)));
    assert_eq!(analysis.total_flour, pct(100));

    let fewer = vec![line(LinePart::Ingredient(k.flour), 100)];
    store::save_draft(&mut conn, v1.id, &draft(fewer.clone()))
        .await
        .unwrap();
    assert_eq!(store::lines(&mut conn, v1.id).await.unwrap(), fewer);
    assert_eq!(store::versions(&mut conn, dough).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn freezing_freezes_sub_recipes_and_keeps_the_first_time(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (levain_id, levain_v1) = levain(&mut conn, &k).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 90),
            line(LinePart::Sub(levain_v1.id), 20),
        ]),
    )
    .await
    .unwrap();

    let frozen = store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    assert_eq!(frozen.frozen_at, Some(ts("2026-12-01T09:00:00Z")));
    let levain_frozen = store::version(&mut conn, levain_id, levain_v1.id)
        .await
        .unwrap();
    assert_eq!(levain_frozen.frozen_at, Some(ts("2026-12-01T09:00:00Z")));

    clock.advance(SignedDuration::from_hours(1));
    let again = store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    assert_eq!(again.frozen_at, Some(ts("2026-12-01T09:00:00Z")));

    let wrong = store::freeze(&mut conn, levain_id, v1.id, &clock).await;
    assert!(matches!(wrong, Err(Error::NotFound)), "{wrong:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn editing_a_frozen_version_creates_the_next_one(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let original = vec![
        line(LinePart::Ingredient(k.flour), 100),
        line(LinePart::Ingredient(k.water), 78),
    ];
    store::save_draft(&mut conn, v1.id, &draft(original.clone()))
        .await
        .unwrap();
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();

    let changed = vec![
        line(LinePart::Ingredient(k.flour), 100),
        line(LinePart::Ingredient(k.water), 74),
    ];
    let v2 = store::save_draft(&mut conn, v1.id, &draft(changed.clone()))
        .await
        .unwrap();
    assert_ne!(v2.id, v1.id);
    assert_eq!(v2.version, 2);
    assert!(!v2.is_frozen());
    assert_eq!(store::lines(&mut conn, v2.id).await.unwrap(), changed);
    assert_eq!(store::lines(&mut conn, v1.id).await.unwrap(), original);
    assert_eq!(
        store::get(&mut conn, dough)
            .await
            .unwrap()
            .current_version_id,
        Some(v1.id),
        "the new version is not in use until staff say so"
    );

    let second = store::save_draft(&mut conn, v1.id, &draft(changed)).await;
    assert!(
        matches!(second, Err(Error::DraftExists(id)) if id == v2.id),
        "{second:?}"
    );

    let versions: Vec<i32> = store::versions(&mut conn, dough)
        .await
        .unwrap()
        .into_iter()
        .map(|v| v.version)
        .collect();
    assert_eq!(versions, vec![2, 1]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn new_version_copies_the_newest_or_returns_the_draft(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let lines = vec![
        line(LinePart::Ingredient(k.flour), 100),
        line(LinePart::Ingredient(k.salt), 2),
    ];
    store::save_draft(
        &mut conn,
        v1.id,
        &DraftInput {
            lines: lines.clone(),
            lead_time_hours: Some(24),
            notes: "Koel rijzen".to_owned(),
        },
    )
    .await
    .unwrap();

    let same = store::new_version(&mut conn, dough).await.unwrap();
    assert_eq!(same.id, v1.id, "a draft exists, so that one is returned");

    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    let v2 = store::new_version(&mut conn, dough).await.unwrap();
    assert_eq!(v2.version, 2);
    assert_eq!(v2.lead_time_hours, Some(24));
    assert_eq!(v2.notes, "Koel rijzen");
    assert_eq!(store::lines(&mut conn, v2.id).await.unwrap(), lines);

    let missing = store::new_version(&mut conn, RecipeId::new(999)).await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_database_refuses_changes_to_frozen_versions(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![line(LinePart::Ingredient(k.flour), 100)]),
    )
    .await
    .unwrap();
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();

    for sql in [
        "UPDATE recipe_line SET bakers_pct_x1000 = 1 WHERE recipe_version_id = $1",
        "DELETE FROM recipe_line WHERE recipe_version_id = $1",
        "INSERT INTO recipe_line (recipe_version_id, position, ingredient_id, bakers_pct_x1000)
            SELECT $1, 9, id, 1000 FROM ingredient LIMIT 1",
        "UPDATE recipe_version SET notes = 'stiekem' WHERE id = $1",
        "UPDATE recipe_version SET frozen_at = NULL WHERE id = $1",
    ] {
        let refused = sqlx::query(sql).bind(v1.id.get()).execute(&mut *conn).await;
        assert!(refused.is_err(), "{sql}");
    }
    let deleted = sqlx::query("DELETE FROM recipe_version WHERE id = $1")
        .bind(v1.id.get())
        .execute(&mut *conn)
        .await
        .unwrap_err();
    assert!(
        deleted.to_string().contains("is frozen"),
        "the trigger refuses before any foreign key does: {deleted}"
    );

    let (_, other) = recipe(&mut conn, "Spelt", RecipeKind::Dough).await;
    let moved =
        sqlx::query("UPDATE recipe_line SET recipe_version_id = $2 WHERE recipe_version_id = $1")
            .bind(v1.id.get())
            .bind(other.id.get())
            .execute(&mut *conn)
            .await;
    assert!(moved.is_err(), "a line cannot leave a frozen version");

    let (concept, draft_v1) = recipe(&mut conn, "Concept", RecipeKind::Dough).await;
    sqlx::query("UPDATE recipe SET current_version_id = NULL WHERE id = $1")
        .bind(concept.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let deleted = sqlx::query("DELETE FROM recipe_version WHERE id = $1")
        .bind(draft_v1.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(deleted.rows_affected(), 1, "a draft version can go");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_database_refuses_a_frozen_version_with_a_draft_sub(
    mut conn: PoolConnection<Postgres>,
) {
    let k = kitchen(&mut conn).await;
    let (levain_id, levain_v1) = levain(&mut conn, &k).await;
    let (_, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 90),
            line(LinePart::Sub(levain_v1.id), 20),
        ]),
    )
    .await
    .unwrap();

    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    sqlx::query("UPDATE recipe_version SET frozen_at = now() WHERE id = $1")
        .bind(v1.id.get())
        .execute(&mut *tx)
        .await
        .expect("the check waits for the commit");
    let refused = tx.commit().await.unwrap_err();
    assert!(
        refused.to_string().contains("draft sub-recipe"),
        "the sub-recipe is still a draft: {refused}"
    );
    assert!(
        store::version(&mut conn, levain_id, levain_v1.id)
            .await
            .unwrap()
            .frozen_at
            .is_none()
    );

    let mut tx = sqlx::Connection::begin(&mut *conn).await.unwrap();
    for id in [v1.id, levain_v1.id] {
        sqlx::query("UPDATE recipe_version SET frozen_at = now() WHERE id = $1")
            .bind(id.get())
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit()
        .await
        .expect("freezing both in one transaction is fine");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn what_a_frozen_version_counts_on_cannot_change(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (levain_id, levain_v1) = levain(&mut conn, &k).await;
    let rye = ingredient(&mut conn, "Roggemeel", IngredientRole::Flour).await;
    let (_, rye_v1) = recipe(&mut conn, "Rogge", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        rye_v1.id,
        &draft(vec![line(LinePart::Ingredient(rye), 100)]),
    )
    .await
    .unwrap();
    let draft_use = ingredients::update(
        &mut conn,
        rye,
        &ingredient_input("Roggemeel", IngredientRole::Other),
    )
    .await;
    assert!(draft_use.is_ok(), "only a draft uses it: {draft_use:?}");

    let as_dough = RecipeInput {
        name: "Desem".to_owned(),
        kind: RecipeKind::Dough,
    };
    let as_preferment = RecipeInput {
        name: "Desem".to_owned(),
        kind: RecipeKind::Preferment,
    };
    store::update(&mut conn, levain_id, &as_dough)
        .await
        .expect("nothing frozen uses the levain yet");
    store::update(&mut conn, levain_id, &as_preferment)
        .await
        .unwrap();

    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 90),
            line(LinePart::Ingredient(k.water), 60),
            line(LinePart::Sub(levain_v1.id), 20),
        ]),
    )
    .await
    .unwrap();
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();

    let role = ingredients::update(
        &mut conn,
        k.water,
        &ingredient_input("Water", IngredientRole::Other),
    )
    .await;
    assert!(matches!(role, Err(Error::InUse)), "{role:?}");
    let renamed = ingredients::update(
        &mut conn,
        k.water,
        &ingredient_input("Kraanwater", IngredientRole::Water),
    )
    .await
    .unwrap();
    assert_eq!(renamed.name, "Kraanwater", "a new name keeps the figures");

    let kind = store::update(&mut conn, levain_id, &as_dough).await;
    assert!(matches!(kind, Err(Error::InUse)), "{kind:?}");
    let renamed = store::update(
        &mut conn,
        levain_id,
        &RecipeInput {
            name: "Desem 1:1".to_owned(),
            kind: RecipeKind::Preferment,
        },
    )
    .await
    .unwrap();
    assert_eq!(renamed.name, "Desem 1:1");
    let top_kind = store::update(
        &mut conn,
        dough,
        &RecipeInput {
            name: "Desembrood".to_owned(),
            kind: RecipeKind::Filling,
        },
    )
    .await;
    assert!(
        top_kind.is_ok(),
        "no frozen version uses the dough as a sub-recipe: {top_kind:?}"
    );

    let missing = store::update(&mut conn, RecipeId::new(999), &as_dough).await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn drafts_refuse_bad_input(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (_, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let flour = |percent| line(LinePart::Ingredient(k.flour), percent);

    let late = DraftInput {
        lead_time_hours: Some(169),
        ..draft(vec![flour(100)])
    };
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &late).await,
        Err(Error::Invalid("lead_time_hours"))
    ));
    let negative = DraftInput {
        lead_time_hours: Some(-1),
        ..draft(vec![])
    };
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &negative).await,
        Err(Error::Invalid("lead_time_hours"))
    ));
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &draft(vec![flour(0)])).await,
        Err(Error::Invalid("pct"))
    ));
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &draft(vec![flour(1001)])).await,
        Err(Error::Invalid("pct"))
    ));
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &draft(vec![flour(1); 61])).await,
        Err(Error::Invalid("lines"))
    ));
    let unknown = draft(vec![line(LinePart::Ingredient(IngredientId::new(999)), 10)]);
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &unknown).await,
        Err(Error::Invalid("line"))
    ));
    let unknown_sub = draft(vec![line(LinePart::Sub(RecipeVersionId::new(999)), 10)]);
    assert!(matches!(
        store::save_draft(&mut conn, v1.id, &unknown_sub).await,
        Err(Error::Invalid("line"))
    ));
    assert!(matches!(
        store::save_draft(&mut conn, RecipeVersionId::new(999), &draft(vec![])).await,
        Err(Error::NotFound)
    ));
    assert!(store::lines(&mut conn, v1.id).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sub_recipes_cannot_loop_or_nest_too_deep(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let flour = line(LinePart::Ingredient(k.flour), 100);
    let (a, a1) = recipe(&mut conn, "A", RecipeKind::Dough).await;
    let (_, b1) = recipe(&mut conn, "B", RecipeKind::Preferment).await;

    let own = draft(vec![flour, line(LinePart::Sub(a1.id), 10)]);
    assert!(matches!(
        store::save_draft(&mut conn, a1.id, &own).await,
        Err(Error::Nesting)
    ));
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    store::save_draft(&mut conn, a1.id, &draft(vec![flour]))
        .await
        .unwrap();
    store::freeze(&mut conn, a, a1.id, &clock).await.unwrap();
    let a2 = store::new_version(&mut conn, a).await.unwrap();
    let older = draft(vec![flour, line(LinePart::Sub(a1.id), 10)]);
    assert!(
        matches!(
            store::save_draft(&mut conn, a2.id, &older).await,
            Err(Error::Nesting)
        ),
        "not even an older version of the same recipe"
    );

    store::save_draft(
        &mut conn,
        a2.id,
        &draft(vec![flour, line(LinePart::Sub(b1.id), 20)]),
    )
    .await
    .unwrap();
    let back = draft(vec![flour, line(LinePart::Sub(a2.id), 20)]);
    assert!(
        matches!(
            store::save_draft(&mut conn, b1.id, &back).await,
            Err(Error::Nesting)
        ),
        "B inside A, so A cannot go inside B"
    );

    let (_, c1) = recipe(&mut conn, "C", RecipeKind::Preferment).await;
    let (_, d1) = recipe(&mut conn, "D", RecipeKind::Preferment).await;
    let (_, e1) = recipe(&mut conn, "E", RecipeKind::Preferment).await;
    store::save_draft(&mut conn, e1.id, &draft(vec![flour]))
        .await
        .unwrap();
    store::save_draft(
        &mut conn,
        d1.id,
        &draft(vec![flour, line(LinePart::Sub(e1.id), 10)]),
    )
    .await
    .unwrap();
    store::save_draft(
        &mut conn,
        c1.id,
        &draft(vec![flour, line(LinePart::Sub(d1.id), 10)]),
    )
    .await
    .unwrap();
    store::save_draft(
        &mut conn,
        b1.id,
        &draft(vec![flour, line(LinePart::Sub(c1.id), 10)]),
    )
    .await
    .unwrap_err();
    assert!(
        store::formula(&mut conn, a2.id).await.is_ok(),
        "A > B > C > D > E would be four levels; the save above was refused"
    );
    store::save_draft(
        &mut conn,
        b1.id,
        &draft(vec![flour, line(LinePart::Sub(d1.id), 10)]),
    )
    .await
    .unwrap();
    let depth3 = store::formula(&mut conn, a2.id).await.unwrap();
    assert_eq!(depth3.scale(1000).unwrap().len(), 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn current_version_products_and_sub_choices(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (levain_id, levain_v1) = levain(&mut conn, &k).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    let v2 = store::new_version(&mut conn, dough).await.unwrap();

    let current = store::set_current(&mut conn, &clock, dough, v2.id, StaffUserId::new(1))
        .await
        .unwrap();
    assert_eq!(current.current_version_id, Some(v2.id));
    let wrong =
        store::set_current(&mut conn, &clock, dough, levain_v1.id, StaffUserId::new(1)).await;
    assert!(matches!(wrong, Err(Error::NotFound)), "{wrong:?}");

    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece)
        VALUES ('Desem wit', 650, 9, 800, 900) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let product = ProductId::new(product);
    store::link_product(&mut conn, dough, product)
        .await
        .unwrap();
    let linked = store::products(&mut conn, dough).await.unwrap();
    assert_eq!(linked.len(), 1);
    assert_eq!(linked[0].name, "Desem wit");

    let summaries = store::list(&mut conn).await.unwrap();
    let names: Vec<&str> = summaries.iter().map(|s| s.recipe.name.as_str()).collect();
    assert_eq!(names, vec!["Desem", "Desembrood"]);
    assert_eq!(summaries[1].current_version, Some(2));
    assert_eq!(summaries[1].products, vec!["Desem wit"]);
    assert!(summaries[0].products.is_empty());

    store::unlink_product(&mut conn, levain_id, product)
        .await
        .unwrap();
    assert_eq!(
        store::products(&mut conn, dough).await.unwrap().len(),
        1,
        "linked to another recipe"
    );
    store::unlink_product(&mut conn, dough, product)
        .await
        .unwrap();
    assert!(store::products(&mut conn, dough).await.unwrap().is_empty());

    let missing_product = store::link_product(&mut conn, dough, ProductId::new(999)).await;
    assert!(
        matches!(missing_product, Err(Error::NotFound)),
        "{missing_product:?}"
    );
    let missing_recipe = store::link_product(&mut conn, RecipeId::new(999), product).await;
    assert!(
        matches!(missing_recipe, Err(Error::NotFound)),
        "{missing_recipe:?}"
    );

    let choices = store::sub_choices(&mut conn, dough).await.unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].version_id, levain_v1.id);
    assert_eq!(choices[0].recipe_name, "Desem");
    assert_eq!(choices[0].kind, RecipeKind::Preferment);
    assert!(!choices[0].frozen);
    let for_levain = store::sub_choices(&mut conn, levain_id).await.unwrap();
    let versions: Vec<i32> = for_levain.iter().map(|c| c.version).collect();
    assert_eq!(versions, vec![2, 1]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_role_change_waits_for_a_freeze_in_progress(pool: sqlx::PgPool) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let mut setup = pool.acquire().await.unwrap();
    let k = kitchen(&mut setup).await;
    let (dough, v1) = recipe(&mut setup, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut setup,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 100),
            line(LinePart::Ingredient(k.water), 70),
        ]),
    )
    .await
    .unwrap();
    drop(setup);

    let mut freezer = pool.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *freezer).await.unwrap();
    store::freeze(&mut tx, dough, v1.id, &clock).await.unwrap();

    let other = pool.clone();
    let water = k.water;
    let change = tokio::spawn(async move {
        let mut conn = other.acquire().await.unwrap();
        ingredients::update(
            &mut conn,
            water,
            &ingredient_input("Water", IngredientRole::Other),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !change.is_finished(),
        "the role change waits for the freeze"
    );
    tx.commit().await.unwrap();

    let result = change.await.unwrap();
    assert!(matches!(result, Err(Error::InUse)), "{result:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_line_written_during_a_freeze_is_refused(pool: sqlx::PgPool) {
    let mut setup = pool.acquire().await.unwrap();
    let k = kitchen(&mut setup).await;
    let (_, v1) = recipe(&mut setup, "Desembrood", RecipeKind::Dough).await;
    drop(setup);

    let mut freezer = pool.acquire().await.unwrap();
    let mut tx = sqlx::Connection::begin(&mut *freezer).await.unwrap();
    sqlx::query("UPDATE recipe_version SET frozen_at = now() WHERE id = $1")
        .bind(v1.id.get())
        .execute(&mut *tx)
        .await
        .unwrap();

    let other = pool.clone();
    let (version, flour) = (v1.id.get(), k.flour.get());
    let insert = tokio::spawn(async move {
        sqlx::query(
            "INSERT INTO recipe_line (recipe_version_id, position, ingredient_id, bakers_pct_x1000)
            VALUES ($1, 0, $2, 100000)",
        )
        .bind(version)
        .bind(flour)
        .execute(&other)
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!insert.is_finished(), "the line waits for the freeze");
    tx.commit().await.unwrap();

    let refused = insert.await.unwrap().unwrap_err();
    assert!(refused.to_string().contains("is frozen"), "{refused}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_draft_line_is_edited_added_and_removed_on_its_own(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let flour = LinePart::Ingredient(k.flour);
    let water = LinePart::Ingredient(k.water);
    let salt = LinePart::Ingredient(k.salt);
    store::save_draft(
        &mut conn,
        v1.id,
        &DraftInput {
            lead_time_hours: Some(36),
            notes: "Koud rijzen".to_owned(),
            ..draft(vec![line(flour, 100), line(water, 70)])
        },
    )
    .await
    .unwrap();

    let set = store::LineEdit::Set {
        position: 1,
        part: water,
        amount: Amount::Pct(pct(75)),
    };
    edit_now(&mut conn, v1.id, &set).await.unwrap();
    let add = add_line(salt, 2);
    edit_now(&mut conn, v1.id, &add).await.unwrap();
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![line(flour, 100), line(water, 75), line(salt, 2)]
    );
    let kept = store::version(&mut conn, dough, v1.id).await.unwrap();
    assert_eq!(kept.lead_time_hours, Some(36));
    assert_eq!(kept.notes, "Koud rijzen");

    let stale = store::LineEdit::Remove {
        position: 1,
        part: salt,
    };
    assert!(matches!(
        edit_now(&mut conn, v1.id, &stale).await,
        Err(Error::Invalid("line"))
    ));
    let past_end = store::LineEdit::Set {
        position: 9,
        part: salt,
        amount: Amount::Pct(pct(3)),
    };
    assert!(matches!(
        edit_now(&mut conn, v1.id, &past_end).await,
        Err(Error::Invalid("line"))
    ));
    let zero = store::LineEdit::Set {
        position: 2,
        part: salt,
        amount: Amount::Pct(pct(0)),
    };
    assert!(matches!(
        edit_now(&mut conn, v1.id, &zero).await,
        Err(Error::Invalid("pct"))
    ));
    let remove = store::LineEdit::Remove {
        position: 1,
        part: water,
    };
    edit_now(&mut conn, v1.id, &remove).await.unwrap();
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![line(flour, 100), line(salt, 2)]
    );

    store::set_lead_time(&mut conn, v1.id, Some(12))
        .await
        .unwrap();
    let details = store::set_notes(&mut conn, v1.id, "Warm rijzen")
        .await
        .unwrap();
    assert_eq!(details.lead_time_hours, Some(12));
    assert_eq!(details.notes, "Warm rijzen");
    assert_eq!(store::lines(&mut conn, v1.id).await.unwrap().len(), 2);

    let full = draft(vec![line(flour, 1); store::MAX_LINES]);
    store::save_draft(&mut conn, v1.id, &full).await.unwrap();
    assert!(matches!(
        edit_now(&mut conn, v1.id, &add).await,
        Err(Error::Invalid("lines"))
    ));
    assert!(matches!(
        edit_now(&mut conn, RecipeVersionId::new(999), &add).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_frozen_version_refuses_line_edits(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let flour = LinePart::Ingredient(k.flour);
    store::save_draft(&mut conn, v1.id, &draft(vec![line(flour, 100)]))
        .await
        .unwrap();
    let clock = FakeClock::new(ts("2026-12-01T10:00:00Z"));
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    for edit in [
        store::LineEdit::Set {
            position: 0,
            part: flour,
            amount: Amount::Pct(pct(90)),
        },
        add_line(LinePart::Ingredient(k.salt), 2),
        store::LineEdit::Swap {
            position: 0,
            part: flour,
            to: LinePart::Ingredient(k.salt),
        },
        store::LineEdit::Remove {
            position: 0,
            part: flour,
        },
    ] {
        let refused = edit_now(&mut conn, v1.id, &edit).await;
        assert!(matches!(refused, Err(Error::Frozen)), "{refused:?}");
    }
    let refused = store::set_lead_time(&mut conn, v1.id, Some(1)).await;
    assert!(matches!(refused, Err(Error::Frozen)), "{refused:?}");
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![line(flour, 100)]
    );
    assert_eq!(store::versions(&mut conn, dough).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_added_line_cannot_use_the_recipe_itself(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (_, l1) = levain(&mut conn, &k).await;
    let (_, d1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let add = add_line(LinePart::Sub(l1.id), 20);
    edit_now(&mut conn, d1.id, &add).await.unwrap();
    let back = add_line(LinePart::Sub(d1.id), 5);
    assert!(matches!(
        edit_now(&mut conn, l1.id, &back).await,
        Err(Error::Nesting)
    ));
}

fn add_line(part: LinePart, percent: u32) -> store::LineEdit {
    store::LineEdit::Add {
        part,
        amount: Amount::Pct(pct(percent)),
    }
}

/// Edits as a page showing the lines as they are now would.
async fn edit_now(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    edit: &store::LineEdit,
) -> Result<Version, Error> {
    let seen = match store::lines(conn, id).await {
        Ok(lines) => store::stamp(&lines),
        Err(_) => String::new(),
    };
    store::edit_line(conn, &clock(), baker(), id, &seen, edit).await
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_edit_from_an_out_of_date_page_is_refused(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (_, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let water = LinePart::Ingredient(k.water);
    let two_waters = vec![
        line(LinePart::Ingredient(k.flour), 100),
        line(water, 50),
        line(water, 20),
    ];
    store::save_draft(&mut conn, v1.id, &draft(two_waters.clone()))
        .await
        .unwrap();
    let page = store::stamp(&two_waters);
    let first = store::LineEdit::Remove {
        position: 1,
        part: water,
    };
    store::edit_line(&mut conn, &clock(), baker(), v1.id, &page, &first)
        .await
        .unwrap();
    let again = store::edit_line(&mut conn, &clock(), baker(), v1.id, &page, &first).await;
    assert!(matches!(again, Err(Error::Stale)), "{again:?}");
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![line(LinePart::Ingredient(k.flour), 100), line(water, 20)]
    );
    assert_ne!(
        store::stamp(&[line(water, 50), line(water, 20)]),
        store::stamp(&[line(water, 20), line(water, 50)])
    );
    assert_eq!(store::stamp(&[]).len(), 16);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_ingredient_is_created_and_added_together(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (_, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let flour = line(LinePart::Ingredient(k.flour), 100);
    store::save_draft(&mut conn, v1.id, &draft(vec![flour]))
        .await
        .unwrap();
    let seen = store::stamp(&[flour]);
    let spelt = ingredient_input("Speltbloem", IngredientRole::Flour);

    let stale =
        store::add_new_ingredient(&mut conn, v1.id, "oud", &spelt, Amount::Pct(pct(10))).await;
    assert!(matches!(stale, Err(Error::Stale)), "{stale:?}");
    assert_eq!(ingredients::list(&mut conn).await.unwrap().len(), 3);

    let created = store::add_new_ingredient(&mut conn, v1.id, &seen, &spelt, Amount::Pct(pct(10)))
        .await
        .unwrap();
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![
            line(LinePart::Ingredient(k.flour), 90),
            line(LinePart::Ingredient(created.id), 10)
        ]
    );
    let again =
        store::add_new_ingredient(&mut conn, v1.id, &seen, &spelt, Amount::Pct(pct(10))).await;
    assert!(matches!(again, Err(Error::Duplicate)), "{again:?}");
}

fn starter_input(name: &str, hydration: Option<u32>) -> IngredientInput {
    IngredientInput {
        hydration: hydration.map(pct),
        ..ingredient_input(name, IngredientRole::Starter)
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_has_a_hydration_and_only_a_starter(mut conn: PoolConnection<Postgres>) {
    let missing = ingredients::create(&mut conn, &starter_input("Desem", None)).await;
    assert!(
        matches!(missing, Err(Error::Invalid("hydration"))),
        "{missing:?}"
    );
    let too_wet = ingredients::create(&mut conn, &starter_input("Desem", Some(501))).await;
    assert!(
        matches!(too_wet, Err(Error::Invalid("hydration"))),
        "{too_wet:?}"
    );
    let starter = ingredients::create(&mut conn, &starter_input("Desem", Some(100)))
        .await
        .unwrap();
    assert_eq!(
        (starter.role, starter.hydration),
        (IngredientRole::Starter, Some(pct(100)))
    );
    let stiff = ingredients::create(&mut conn, &starter_input("Stijve desem", Some(0)))
        .await
        .unwrap();
    assert_eq!(stiff.hydration, Some(pct(0)));

    let flour = ingredients::create(
        &mut conn,
        &IngredientInput {
            hydration: Some(pct(100)),
            ..ingredient_input("Tarwebloem", IngredientRole::Flour)
        },
    )
    .await
    .unwrap();
    assert_eq!(flour.hydration, None, "only a starter keeps a hydration");
    let as_flour = ingredients::update(
        &mut conn,
        starter.id,
        &ingredient_input("Desem", IngredientRole::Flour),
    )
    .await
    .unwrap();
    assert_eq!(as_flour.hydration, None);

    for (role, hydration) in [
        ("starter", None),
        ("flour", Some(100_000)),
        ("starter", Some(500_001)),
    ] {
        let refused = sqlx::query(
            "INSERT INTO ingredient (name, role, starter_hydration_x1000) VALUES ($1, $2, $3)",
        )
        .bind(format!("Los {role} {hydration:?}"))
        .bind(role)
        .bind(hydration)
        .execute(&mut *conn)
        .await;
        assert!(refused.is_err(), "{role} {hydration:?}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_frozen_version_keeps_its_starter_hydration(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let desem = ingredients::create(&mut conn, &starter_input("Desem", Some(100)))
        .await
        .unwrap();
    let (dough, v1) = recipe(&mut conn, "Landbrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 90),
            line(LinePart::Ingredient(k.water), 65),
            line(LinePart::Ingredient(desem.id), 20),
        ]),
    )
    .await
    .unwrap();
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();

    let wetter = ingredients::update(&mut conn, desem.id, &starter_input("Desem", Some(120))).await;
    assert!(matches!(wetter, Err(Error::InUse)), "{wetter:?}");
    let other = ingredients::update(
        &mut conn,
        desem.id,
        &ingredient_input("Desem", IngredientRole::Other),
    )
    .await;
    assert!(matches!(other, Err(Error::InUse)), "{other:?}");
    let renamed = ingredients::update(&mut conn, desem.id, &starter_input("Zuurdesem", Some(100)))
        .await
        .unwrap();
    assert_eq!(renamed.name, "Zuurdesem", "a new name keeps the figures");
    let analysis = store::formula(&mut conn, v1.id)
        .await
        .unwrap()
        .analysis()
        .unwrap();
    assert_eq!(analysis.total_flour, pct(100));
    assert_eq!(analysis.hydration, Some(pct(75)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_draft_keeps_its_main_dough_percentages_when_an_ingredient_becomes_a_starter(
    mut conn: PoolConnection<Postgres>,
) {
    let k = kitchen(&mut conn).await;
    let desem = ingredient(&mut conn, "Desem", IngredientRole::Other).await;
    let (_, v1) = recipe(&mut conn, "Landbrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 100),
            line(LinePart::Ingredient(k.water), 70),
            line(LinePart::Ingredient(k.salt), 2),
            line(LinePart::Ingredient(desem), 20),
        ]),
    )
    .await
    .unwrap();
    // Without flour of its own, all its flour is the base (ADR 0053).
    let (_, starter_only) = recipe(&mut conn, "Desemdeeg", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        starter_only.id,
        &draft(vec![
            line(LinePart::Ingredient(desem), 200),
            line(LinePart::Ingredient(k.water), 50),
            line(LinePart::Ingredient(k.salt), 2),
        ]),
    )
    .await
    .unwrap();
    let thousandths =
        |lines: Vec<LineInput>| -> Vec<u32> { lines.iter().map(|l| l.pct.thousandths()).collect() };

    ingredients::update(&mut conn, desem, &starter_input("Desem", Some(100)))
        .await
        .unwrap();
    assert_eq!(
        thousandths(store::lines(&mut conn, v1.id).await.unwrap()),
        vec![100_000, 70_000, 2_000, 20_000],
        "the main dough's flour is still the base"
    );
    let analysis = store::formula(&mut conn, v1.id)
        .await
        .unwrap()
        .analysis()
        .unwrap();
    assert_eq!(analysis.main_flour, pct(100));
    assert_eq!(analysis.total_flour, pct(110));
    assert_eq!(analysis.hydration, Some(Pct::from_thousandths(72_727)));
    assert_eq!(
        thousandths(store::lines(&mut conn, starter_only.id).await.unwrap()),
        vec![200_000, 50_000, 2_000],
        "from no flour to flour: nothing to keep"
    );

    ingredients::update(&mut conn, desem, &starter_input("Desem", Some(50)))
        .await
        .unwrap();
    assert_eq!(
        thousandths(store::lines(&mut conn, v1.id).await.unwrap()),
        vec![100_000, 70_000, 2_000, 20_000]
    );
    assert_eq!(
        thousandths(store::lines(&mut conn, starter_only.id).await.unwrap()),
        vec![150_000, 37_500, 1_500],
        "keeps its grams and its total flour"
    );
    let formula = store::formula(&mut conn, starter_only.id).await.unwrap();
    assert_eq!(formula.analysis().unwrap().total_flour, pct(100));
    let scaled_grams: Vec<u64> = formula
        .scale(1890)
        .unwrap()
        .iter()
        .map(|s| s.grams)
        .collect();
    assert_eq!(scaled_grams, vec![1500, 375, 15], "the grams stay");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_change_edits_the_row_as_stored_now(mut conn: PoolConnection<Postgres>) {
    let id = ingredient(&mut conn, "Speltbloem", IngredientRole::Flour).await;
    let stale = ingredients::get(&mut conn, id).await.unwrap();
    ingredients::change(&mut conn, id, |current| IngredientInput {
        supplier_name: "Molen De Hoop".to_owned(),
        ..current.input()
    })
    .await
    .unwrap();
    let renamed = ingredients::change(&mut conn, id, |current| IngredientInput {
        name: "Speltbloem grof".to_owned(),
        ..current.input()
    })
    .await
    .unwrap();
    assert_eq!(renamed.name, "Speltbloem grof");
    assert_eq!(renamed.supplier_name, "Molen De Hoop");
    assert_eq!(stale.input().supplier_name, "");

    let blank = ingredients::change(&mut conn, id, |current| IngredientInput {
        name: " ".to_owned(),
        ..current.input()
    })
    .await;
    assert!(matches!(blank, Err(Error::Invalid("name"))), "{blank:?}");
    let missing = ingredients::change(&mut conn, IngredientId::new(999), Ingredient::input).await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_an_unused_ingredient_can_be_deleted(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (levain_id, _) = levain(&mut conn, &k).await;
    let (bread_id, bread) = recipe(&mut conn, "Brood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        bread.id,
        &draft(vec![line(LinePart::Ingredient(k.flour), 100)]),
    )
    .await
    .unwrap();

    let used = ingredients::usage(&mut conn, k.flour).await.unwrap();
    let names: Vec<(RecipeId, &str)> = used
        .recipes
        .iter()
        .map(|r| (r.recipe_id, r.name.as_str()))
        .collect();
    assert_eq!(names, vec![(bread_id, "Brood"), (levain_id, "Desem")]);
    assert!(!used.is_empty());
    let refused = ingredients::delete(&mut conn, k.flour).await;
    assert!(matches!(refused, Err(Error::InUse)), "{refused:?}");

    prices::add(
        &mut conn,
        &FakeClock::new(ts("2026-12-01T10:00:00Z")),
        &NewPrice {
            ingredient_id: k.salt,
            price: UnitPrice::per_kg(Money::from_cents(120)),
            valid_from: "2026-12-01".parse().unwrap(),
            by: None,
        },
    )
    .await
    .unwrap();
    let priced = ingredients::usage(&mut conn, k.salt).await.unwrap();
    assert!(priced.recipes.is_empty());
    assert_eq!(priced.prices, 1);
    let refused = ingredients::delete(&mut conn, k.salt).await;
    assert!(matches!(refused, Err(Error::InUse)), "{refused:?}");

    let spare = ingredient(&mut conn, "Maanzaad", IngredientRole::Other).await;
    assert!(
        ingredients::usage(&mut conn, spare)
            .await
            .unwrap()
            .is_empty()
    );
    ingredients::delete(&mut conn, spare).await.unwrap();
    let gone = ingredients::get(&mut conn, spare).await;
    assert!(matches!(gone, Err(Error::NotFound)), "{gone:?}");
    let again = ingredients::delete(&mut conn, spare).await;
    assert!(matches!(again, Err(Error::NotFound)), "{again:?}");
}

fn thousandths(lines: &[LineInput]) -> Vec<u32> {
    lines.iter().map(|l| l.pct.thousandths()).collect()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn flour_line_edits_keep_the_flour_at_a_hundred(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let rye = ingredient(&mut conn, "Roggebloem", IngredientRole::Flour).await;
    let spelt = ingredient(&mut conn, "Speltbloem", IngredientRole::Flour).await;
    let (_, v1) = recipe(&mut conn, "Landbrood", RecipeKind::Dough).await;
    let (wheat, rye, spelt) = (
        LinePart::Ingredient(k.flour),
        LinePart::Ingredient(rye),
        LinePart::Ingredient(spelt),
    );
    let water = LinePart::Ingredient(k.water);
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![line(wheat, 80), line(rye, 20), line(water, 70)]),
    )
    .await
    .unwrap();

    let set_rye = store::LineEdit::Set {
        position: 1,
        part: rye,
        amount: Amount::Pct(pct(30)),
    };
    edit_now(&mut conn, v1.id, &set_rye).await.unwrap();
    let lines = store::lines(&mut conn, v1.id).await.unwrap();
    assert_eq!(thousandths(&lines), vec![70_000, 30_000, 70_000]);

    edit_now(&mut conn, v1.id, &add_line(spelt, 10))
        .await
        .unwrap();
    let lines = store::lines(&mut conn, v1.id).await.unwrap();
    assert_eq!(thousandths(&lines), vec![63_000, 27_000, 70_000, 10_000]);

    let remove_wheat = store::LineEdit::Remove {
        position: 0,
        part: wheat,
    };
    edit_now(&mut conn, v1.id, &remove_wheat).await.unwrap();
    let lines = store::lines(&mut conn, v1.id).await.unwrap();
    assert_eq!(thousandths(&lines), vec![73_000, 70_000, 27_000]);

    // 1000 g of flour at a dough of 1700 g; spelt 270 g → 400 g makes 1130 g of flour.
    let spelt_grams = store::LineEdit::Set {
        position: 2,
        part: spelt,
        amount: Amount::Grams {
            grams: 400,
            dough_grams: 1700,
        },
    };
    edit_now(&mut conn, v1.id, &spelt_grams).await.unwrap();
    let lines = store::lines(&mut conn, v1.id).await.unwrap();
    assert_eq!(thousandths(&lines), vec![64_600, 70_000, 35_400]);

    let too_high = store::LineEdit::Set {
        position: 0,
        part: rye,
        amount: Amount::Pct(pct(100)),
    };
    let refused = edit_now(&mut conn, v1.id, &too_high).await;
    assert!(
        matches!(refused, Err(Error::FlourTooHigh(max)) if max.thousandths() == 99_900),
        "{refused:?}"
    );
    let remove_spelt = store::LineEdit::Remove {
        position: 2,
        part: spelt,
    };
    edit_now(&mut conn, v1.id, &remove_spelt).await.unwrap();
    let only = store::LineEdit::Set {
        position: 0,
        part: rye,
        amount: Amount::Pct(pct(90)),
    };
    let refused = edit_now(&mut conn, v1.id, &only).await;
    assert!(matches!(refused, Err(Error::FlourOnly)), "{refused:?}");
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![line(rye, 100), line(water, 70)]
    );
    let unknown = store::LineEdit::Add {
        part: LinePart::Ingredient(IngredientId::new(999)),
        amount: Amount::Pct(pct(5)),
    };
    let refused = edit_now(&mut conn, v1.id, &unknown).await;
    assert!(
        matches!(refused, Err(Error::Invalid("line"))),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vastzetten_needs_the_flour_at_exactly_a_hundred(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let flour = LinePart::Ingredient(k.flour);
    let water = LinePart::Ingredient(k.water);
    let clock = FakeClock::new(ts("2026-12-01T10:00:00Z"));
    let off = LineInput {
        pct: Pct::from_thousandths(99_999),
        part: flour,
    };
    store::save_draft(&mut conn, v1.id, &draft(vec![off, line(water, 70)]))
        .await
        .unwrap();
    let refused = store::freeze_checked(&mut conn, dough, v1.id, &clock).await;
    assert!(
        matches!(refused, Err(Error::FlourNotHundred { version, sum }) if version == v1.id && sum.thousandths() == 99_999),
        "{refused:?}"
    );
    assert!(
        !store::version(&mut conn, dough, v1.id)
            .await
            .unwrap()
            .is_frozen()
    );

    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![line(flour, 100), line(water, 70)]),
    )
    .await
    .unwrap();
    let frozen = store::freeze_checked(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    assert!(frozen.is_frozen());

    let (levain, l1) = levain(&mut conn, &k).await;
    store::save_draft(&mut conn, l1.id, &draft(vec![line(water, 100)]))
        .await
        .unwrap();
    store::freeze_checked(&mut conn, levain, l1.id, &clock)
        .await
        .unwrap();

    let (other, o1) = recipe(&mut conn, "Oud brood", RecipeKind::Dough).await;
    store::save_draft(&mut conn, o1.id, &draft(vec![line(flour, 113)]))
        .await
        .unwrap();
    store::freeze(&mut conn, other, o1.id, &clock)
        .await
        .unwrap();
    store::freeze_checked(&mut conn, other, o1.id, &clock)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn rebalancing_fixes_a_draft_and_makes_the_next_version_of_a_frozen_one(
    mut conn: PoolConnection<Postgres>,
) {
    let k = kitchen(&mut conn).await;
    let rye =
        LinePart::Ingredient(ingredient(&mut conn, "Roggebloem", IngredientRole::Flour).await);
    let wheat = LinePart::Ingredient(k.flour);
    let water = LinePart::Ingredient(k.water);
    let (dough, v1) = recipe(&mut conn, "Landbrood", RecipeKind::Dough).await;
    let migrated = vec![
        LineInput {
            pct: Pct::from_thousandths(90_667),
            part: wheat,
        },
        LineInput {
            pct: Pct::from_thousandths(22_667),
            part: rye,
        },
        line(water, 79),
    ];
    let typed = DraftInput {
        lead_time_hours: Some(20),
        notes: "Koud rijzen".to_owned(),
        ..draft(migrated.clone())
    };
    store::save_draft(&mut conn, v1.id, &typed).await.unwrap();

    let stale = store::rebalance_flour(&mut conn, dough, v1.id, "oud").await;
    assert!(matches!(stale, Err(Error::Stale)), "{stale:?}");
    let seen = store::stamp(&migrated);
    let fixed = store::rebalance_flour(&mut conn, dough, v1.id, &seen)
        .await
        .unwrap();
    assert_eq!(fixed.id, v1.id);
    let lines = store::lines(&mut conn, v1.id).await.unwrap();
    assert_eq!(thousandths(&lines), vec![80_000, 20_000, 79_000]);
    let again = store::rebalance_flour(&mut conn, dough, v1.id, &store::stamp(&lines)).await;
    assert!(matches!(again, Err(Error::Invalid("lines"))), "{again:?}");

    store::save_draft(&mut conn, v1.id, &typed).await.unwrap();
    let clock = FakeClock::new(ts("2026-12-01T10:00:00Z"));
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    let v2 = store::rebalance_flour(&mut conn, dough, v1.id, &seen)
        .await
        .unwrap();
    assert_eq!(v2.version, 2);
    assert!(!v2.is_frozen());
    assert_eq!(v2.notes, "Koud rijzen");
    assert_eq!(v2.lead_time_hours, Some(20));
    let lines = store::lines(&mut conn, v2.id).await.unwrap();
    assert_eq!(thousandths(&lines), vec![80_000, 20_000, 79_000]);
    assert_eq!(store::lines(&mut conn, v1.id).await.unwrap(), migrated);

    let exists = store::rebalance_flour(&mut conn, dough, v1.id, &seen).await;
    assert!(
        matches!(exists, Err(Error::DraftExists(id)) if id == v2.id),
        "{exists:?}"
    );
    let (other, _) = recipe(&mut conn, "Ander brood", RecipeKind::Dough).await;
    let elsewhere = store::rebalance_flour(&mut conn, other, v1.id, &seen).await;
    assert!(matches!(elsewhere, Err(Error::NotFound)), "{elsewhere:?}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vastzetten_also_checks_the_draft_sub_recipes_it_freezes(
    mut conn: PoolConnection<Postgres>,
) {
    let k = kitchen(&mut conn).await;
    let flour = LinePart::Ingredient(k.flour);
    let water = LinePart::Ingredient(k.water);
    let (levain, l1) = recipe(&mut conn, "Desem", RecipeKind::Preferment).await;
    store::save_draft(
        &mut conn,
        l1.id,
        &draft(vec![line(flour, 90), line(water, 100)]),
    )
    .await
    .unwrap();
    let (dough, d1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    let lines = vec![
        line(flour, 100),
        line(water, 65),
        line(LinePart::Sub(l1.id), 20),
    ];
    store::save_draft(&mut conn, d1.id, &draft(lines))
        .await
        .unwrap();
    let clock = FakeClock::new(ts("2026-12-01T10:00:00Z"));
    let refused = store::freeze_checked(&mut conn, dough, d1.id, &clock).await;
    assert!(
        matches!(refused, Err(Error::FlourNotHundred { version, sum }) if version == l1.id && sum == pct(90)),
        "{refused:?}"
    );
    store::freeze(&mut conn, levain, l1.id, &clock)
        .await
        .unwrap();
    store::freeze_checked(&mut conn, dough, d1.id, &clock)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn taking_a_version_into_use_is_logged(mut conn: PoolConnection<Postgres>) {
    let baker = StaffUserId::new(4);
    let clock = FakeClock::new(ts("2026-12-01T09:00:00Z"));
    let k = kitchen(&mut conn).await;
    let (_, levain_v1) = levain(&mut conn, &k).await;
    let (dough, v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::freeze(&mut conn, dough, v1.id, &clock)
        .await
        .unwrap();
    let v2 = store::new_version(&mut conn, dough).await.unwrap();
    assert_eq!(store::taken_into_use(&mut conn, dough).await.unwrap(), []);

    store::set_current(&mut conn, &clock, dough, v1.id, baker)
        .await
        .unwrap();
    assert_eq!(
        store::taken_into_use(&mut conn, dough).await.unwrap(),
        [],
        "already current"
    );
    clock.set(ts("2026-12-02T10:00:00Z"));
    store::set_current(&mut conn, &clock, dough, v2.id, baker)
        .await
        .unwrap();
    clock.set(ts("2026-12-03T11:00:00Z"));
    store::set_current(&mut conn, &clock, dough, v1.id, baker)
        .await
        .unwrap();
    assert!(
        store::set_current(&mut conn, &clock, dough, levain_v1.id, baker)
            .await
            .is_err()
    );
    let mut tx = conn.begin().await.unwrap();
    store::set_current(&mut tx, &clock, dough, v2.id, baker)
        .await
        .unwrap();
    assert_eq!(
        store::taken_into_use(&mut tx, dough).await.unwrap().len(),
        3
    );
    tx.rollback().await.unwrap();

    let history = store::taken_into_use(&mut conn, dough).await.unwrap();
    assert_eq!(
        history,
        [
            TakenIntoUse {
                version_id: v2.id,
                version: 2,
                at: ts("2026-12-02T10:00:00Z"),
                replaced: Some(v1.id),
            },
            TakenIntoUse {
                version_id: v1.id,
                version: 1,
                at: ts("2026-12-03T11:00:00Z"),
                replaced: Some(v2.id),
            },
        ]
    );
    let actors: Vec<String> = sqlx::query_scalar(
        "SELECT actor FROM audit_log WHERE entity = 'recipe' AND entity_id = $1 ORDER BY id",
    )
    .bind(dough.get())
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(actors, ["staff:4", "staff:4"]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn one_recipe_field_changes_what_is_stored_now(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (levain_id, levain_v1) = levain(&mut conn, &k).await;
    let renamed = store::change(&mut conn, levain_id, |stored| RecipeInput {
        name: " Wilde desem ".to_owned(),
        kind: stored.kind,
    })
    .await
    .unwrap();
    assert_eq!(renamed.name, "Wilde desem");
    assert_eq!(renamed.kind, RecipeKind::Preferment);
    let kind = store::change(&mut conn, levain_id, |stored| RecipeInput {
        name: stored.name.clone(),
        kind: RecipeKind::Soaker,
    })
    .await
    .unwrap();
    assert_eq!(kind.name, "Wilde desem");
    assert_eq!(kind.kind, RecipeKind::Soaker);
    let blank = store::change(&mut conn, levain_id, |stored| RecipeInput {
        name: String::new(),
        kind: stored.kind,
    })
    .await;
    assert!(matches!(blank, Err(Error::Invalid("name"))), "{blank:?}");

    let lead = store::set_lead_time(&mut conn, levain_v1.id, Some(12))
        .await
        .unwrap();
    assert_eq!(lead.lead_time_hours, Some(12));
    let notes = store::set_notes(&mut conn, levain_v1.id, " Warm rijzen\r\nAfdekken \n")
        .await
        .unwrap();
    assert_eq!(notes.notes, "Warm rijzen\nAfdekken");
    assert_eq!(notes.lead_time_hours, Some(12));
    assert!(matches!(
        store::set_lead_time(&mut conn, levain_v1.id, Some(169)).await,
        Err(Error::Invalid("lead_time_hours"))
    ));
    let cleared = store::set_lead_time(&mut conn, levain_v1.id, None)
        .await
        .unwrap();
    assert_eq!(cleared.lead_time_hours, None);
    assert_eq!(cleared.notes, "Warm rijzen\nAfdekken");
    assert_eq!(
        store::lines(&mut conn, levain_v1.id).await.unwrap().len(),
        2
    );

    let clock = FakeClock::new(ts("2026-12-01T10:00:00Z"));
    store::freeze(&mut conn, levain_id, levain_v1.id, &clock)
        .await
        .unwrap();
    let frozen = store::set_lead_time(&mut conn, levain_v1.id, Some(3)).await;
    assert!(matches!(frozen, Err(Error::Frozen)), "{frozen:?}");
    let frozen = store::set_notes(&mut conn, levain_v1.id, "Anders").await;
    assert!(matches!(frozen, Err(Error::Frozen)), "{frozen:?}");
    let missing = store::set_notes(&mut conn, RecipeVersionId::new(999), "x").await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");
    let renamed = store::change(&mut conn, levain_id, |stored| RecipeInput {
        name: "Desem".to_owned(),
        kind: stored.kind,
    })
    .await
    .unwrap();
    assert_eq!(renamed.name, "Desem");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_an_unused_recipe_can_be_deleted(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (levain_id, levain_v1) = levain(&mut conn, &k).await;
    let (dough, dough_v1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        dough_v1.id,
        &draft(vec![
            line(LinePart::Ingredient(k.flour), 100),
            line(LinePart::Sub(levain_v1.id), 20),
        ]),
    )
    .await
    .unwrap();
    let steps = recipes::method::set_kind(
        &mut conn,
        dough_v1.id,
        &recipes::method::stamp(&recipes::method::Method::None),
        recipes::method::MethodKind::Steps,
    )
    .await
    .unwrap();
    let autolyse = recipes::method::Step {
        name: "Autolyse".to_owned(),
        duration_min: Some(30),
        ..recipes::method::Step::default()
    };
    recipes::method::edit_step(
        &mut conn,
        dough_v1.id,
        &recipes::method::stamp(&steps),
        recipes::method::StepEdit::Add(autolyse),
    )
    .await
    .unwrap();

    let used = store::usage(&mut conn, levain_id).await.unwrap();
    assert_eq!(used.used_by, vec!["Desembrood".to_owned()]);
    assert!(!used.is_empty());
    let refused = store::delete(&mut conn, levain_id).await;
    assert!(matches!(refused, Err(Error::InUse)), "{refused:?}");

    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece)
        VALUES ('Desem wit', 650, 9, 800, 900) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    store::link_product(&mut conn, dough, ProductId::new(product))
        .await
        .unwrap();
    let used = store::usage(&mut conn, dough).await.unwrap();
    assert_eq!(used.products, vec!["Desem wit".to_owned()]);
    assert!(used.used_by.is_empty());
    assert!(matches!(
        store::delete(&mut conn, dough).await,
        Err(Error::InUse)
    ));
    store::unlink_product(&mut conn, dough, ProductId::new(product))
        .await
        .unwrap();
    assert!(store::usage(&mut conn, dough).await.unwrap().is_empty());
    store::delete(&mut conn, dough).await.unwrap();
    assert!(matches!(
        store::get(&mut conn, dough).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store::delete(&mut conn, dough).await,
        Err(Error::NotFound)
    ));

    assert!(store::usage(&mut conn, levain_id).await.unwrap().is_empty());
    let clock = FakeClock::new(ts("2026-12-01T10:00:00Z"));
    store::freeze(&mut conn, levain_id, levain_v1.id, &clock)
        .await
        .unwrap();
    let frozen = store::usage(&mut conn, levain_id).await.unwrap();
    assert_eq!(frozen.frozen, 1);
    assert!(matches!(
        store::delete(&mut conn, levain_id).await,
        Err(Error::InUse)
    ));
    assert_eq!(
        store::get(&mut conn, levain_id).await.unwrap().name,
        "Desem"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_swap_keeps_the_percentage_and_the_flour_at_a_hundred(
    mut conn: PoolConnection<Postgres>,
) {
    let k = kitchen(&mut conn).await;
    let rye = ingredient(&mut conn, "Roggebloem", IngredientRole::Flour).await;
    let wholemeal = ingredient(&mut conn, "Roggevolkorenmeel", IngredientRole::Flour).await;
    let (_, levain_v1) = levain(&mut conn, &k).await;
    let (_, v1) = recipe(&mut conn, "Landbrood", RecipeKind::Dough).await;
    let (wheat, rye, wholemeal) = (
        LinePart::Ingredient(k.flour),
        LinePart::Ingredient(rye),
        LinePart::Ingredient(wholemeal),
    );
    let (water, salt) = (LinePart::Ingredient(k.water), LinePart::Ingredient(k.salt));
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![line(wheat, 80), line(rye, 20), line(water, 70)]),
    )
    .await
    .unwrap();

    let same_role = store::LineEdit::Swap {
        position: 1,
        part: rye,
        to: wholemeal,
    };
    edit_now(&mut conn, v1.id, &same_role).await.unwrap();
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![line(wheat, 80), line(wholemeal, 20), line(water, 70)]
    );

    let to_levain = store::LineEdit::Swap {
        position: 1,
        part: wholemeal,
        to: LinePart::Sub(levain_v1.id),
    };
    edit_now(&mut conn, v1.id, &to_levain).await.unwrap();
    assert_eq!(
        store::lines(&mut conn, v1.id).await.unwrap(),
        vec![
            line(wheat, 100),
            line(LinePart::Sub(levain_v1.id), 20),
            line(water, 70)
        ]
    );

    let to_flour = store::LineEdit::Swap {
        position: 1,
        part: LinePart::Sub(levain_v1.id),
        to: rye,
    };
    edit_now(&mut conn, v1.id, &to_flour).await.unwrap();
    assert_eq!(
        thousandths(&store::lines(&mut conn, v1.id).await.unwrap()),
        vec![80_000, 20_000, 70_000]
    );

    let gone = store::LineEdit::Swap {
        position: 2,
        part: salt,
        to: rye,
    };
    let refused = edit_now(&mut conn, v1.id, &gone).await;
    assert!(
        matches!(refused, Err(Error::Invalid("line"))),
        "{refused:?}"
    );
    let unknown = store::LineEdit::Swap {
        position: 2,
        part: water,
        to: LinePart::Ingredient(IngredientId::new(999)),
    };
    let refused = edit_now(&mut conn, v1.id, &unknown).await;
    assert!(
        matches!(refused, Err(Error::Invalid("line"))),
        "{refused:?}"
    );
    let unknown_sub = store::LineEdit::Swap {
        position: 2,
        part: water,
        to: LinePart::Sub(RecipeVersionId::new(999)),
    };
    let refused = edit_now(&mut conn, v1.id, &unknown_sub).await;
    assert!(
        matches!(refused, Err(Error::Invalid("line"))),
        "{refused:?}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_swap_is_recorded_and_other_line_edits_are_not(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let rye_id = ingredient(&mut conn, "Roggebloem", IngredientRole::Flour).await;
    let (_, levain_v1) = levain(&mut conn, &k).await;
    let (landbrood, v1) = recipe(&mut conn, "Landbrood", RecipeKind::Dough).await;
    let (wheat, rye) = (LinePart::Ingredient(k.flour), LinePart::Ingredient(rye_id));
    let water = LinePart::Ingredient(k.water);
    store::save_draft(
        &mut conn,
        v1.id,
        &draft(vec![line(wheat, 80), line(rye, 20), line(water, 70)]),
    )
    .await
    .unwrap();
    let set = store::LineEdit::Set {
        position: 2,
        part: water,
        amount: Amount::Pct(pct(72)),
    };
    edit_now(&mut conn, v1.id, &set).await.unwrap();
    let same = store::LineEdit::Swap {
        position: 1,
        part: rye,
        to: rye,
    };
    edit_now(&mut conn, v1.id, &same).await.unwrap();
    let to_levain = store::LineEdit::Swap {
        position: 1,
        part: rye,
        to: LinePart::Sub(levain_v1.id),
    };
    edit_now(&mut conn, v1.id, &to_levain).await.unwrap();

    let rows: Vec<(i64, String, serde_json::Value, serde_json::Value, Timestamp)> =
        sqlx::query_as::<_, (i64, String, serde_json::Value, serde_json::Value, i64)>(
            "SELECT entity_id, actor, before, after, (extract(epoch FROM at) * 1000000)::bigint
            FROM audit_log WHERE entity = 'recipe' ORDER BY id",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, actor, before, after, at)| {
            (
                id,
                actor,
                before,
                after,
                Timestamp::from_microsecond(at).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![(
            landbrood.get(),
            format!("staff:{}", baker().get()),
            serde_json::json!({
                "part": {"ingredient_id": rye_id.get(), "name": "Roggebloem"},
            }),
            serde_json::json!({
                "version_id": v1.id.get(),
                "version": 1,
                "position": 1,
                "part": {"version_id": levain_v1.id.get(), "name": "Desem", "version": 1},
            }),
            clock().now(),
        )],
        "only the real swap, with both names"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_swap_cannot_make_a_loop_or_nest_too_deep(mut conn: PoolConnection<Postgres>) {
    let k = kitchen(&mut conn).await;
    let (_, levain_v1) = levain(&mut conn, &k).await;
    let salt = LinePart::Ingredient(k.salt);
    let flour = LinePart::Ingredient(k.flour);
    let (_, d1) = recipe(&mut conn, "Desembrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        d1.id,
        &draft(vec![
            line(flour, 100),
            line(LinePart::Sub(levain_v1.id), 20),
            line(salt, 2),
        ]),
    )
    .await
    .unwrap();

    let itself = store::LineEdit::Swap {
        position: 2,
        part: salt,
        to: LinePart::Sub(d1.id),
    };
    let refused = edit_now(&mut conn, d1.id, &itself).await;
    assert!(matches!(refused, Err(Error::Nesting)), "{refused:?}");
    let back = store::LineEdit::Swap {
        position: 1,
        part: LinePart::Ingredient(k.water),
        to: LinePart::Sub(d1.id),
    };
    let refused = edit_now(&mut conn, levain_v1.id, &back).await;
    assert!(matches!(refused, Err(Error::Nesting)), "{refused:?}");

    let mut inner = levain_v1.id;
    for name in ["Voordeeg 1", "Voordeeg 2", "Voordeeg 3"] {
        let (_, v) = recipe(&mut conn, name, RecipeKind::Preferment).await;
        store::save_draft(
            &mut conn,
            v.id,
            &draft(vec![line(flour, 100), line(LinePart::Sub(inner), 10)]),
        )
        .await
        .unwrap();
        inner = v.id;
    }
    let deep = store::LineEdit::Swap {
        position: 2,
        part: salt,
        to: LinePart::Sub(inner),
    };
    let refused = edit_now(&mut conn, d1.id, &deep).await;
    assert!(matches!(refused, Err(Error::Nesting)), "{refused:?}");
    assert_eq!(
        store::lines(&mut conn, d1.id).await.unwrap()[2],
        line(salt, 2)
    );
}
