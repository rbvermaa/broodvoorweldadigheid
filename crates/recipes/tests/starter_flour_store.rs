#![forbid(unsafe_code)]
//! The flour a starter ingredient is fed with, as stored (ADR 0071).

use std::collections::BTreeSet;

use domain::{IngredientId, Money};
use jiff::civil::date;
use recipes::cost::{PriceSource, UnitPrice};
use recipes::prices::{self, NewPrice};
use recipes::{Error, IngredientInput, IngredientRole, Pct, ingredients};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::FakeClock;

fn input(name: &str, role: IngredientRole) -> IngredientInput {
    IngredientInput {
        name: name.to_owned(),
        label_name: String::new(),
        role,
        hydration: (role == IngredientRole::Starter).then(|| Pct::from_thousandths(100_000)),
        supplier_name: String::new(),
        allergens: BTreeSet::new(),
    }
}

async fn create(conn: &mut PgConnection, name: &str, role: IngredientRole) -> IngredientId {
    ingredients::create(conn, &input(name, role))
        .await
        .unwrap()
        .id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_names_the_flour_it_is_fed_with(mut conn: PoolConnection<Postgres>) {
    let flour = create(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = create(&mut conn, "Water", IngredientRole::Water).await;
    let starter = create(&mut conn, "Desem", IngredientRole::Starter).await;
    assert_eq!(
        ingredients::get(&mut conn, starter)
            .await
            .unwrap()
            .starter_flour,
        None
    );
    assert!(
        ingredients::starter_flours(&mut conn)
            .await
            .unwrap()
            .is_empty()
    );

    let saved = ingredients::set_starter_flour(&mut conn, starter, Some(flour))
        .await
        .unwrap();
    assert_eq!(saved.starter_flour, Some(flour));
    assert_eq!(ingredients::get(&mut conn, starter).await.unwrap(), saved);
    let flours = ingredients::starter_flours(&mut conn).await.unwrap();
    assert_eq!(flours.len(), 1);
    assert_eq!(flours[&starter].id, flour);
    assert_eq!(flours[&starter].name, "Tarwebloem");

    for wrong in [Some(water), Some(starter), Some(IngredientId::new(999_999))] {
        let refused = ingredients::set_starter_flour(&mut conn, starter, wrong).await;
        assert!(
            matches!(refused, Err(Error::Invalid("starter_flour"))),
            "{wrong:?}"
        );
    }
    let not_a_starter = ingredients::set_starter_flour(&mut conn, water, Some(flour)).await;
    assert!(matches!(
        not_a_starter,
        Err(Error::Invalid("starter_flour"))
    ));
    let missing = ingredients::set_starter_flour(&mut conn, IngredientId::new(999_999), None).await;
    assert!(matches!(missing, Err(Error::NotFound)), "{missing:?}");

    let cleared = ingredients::set_starter_flour(&mut conn, starter, None)
        .await
        .unwrap();
    assert_eq!(cleared.starter_flour, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_flour_a_starter_is_fed_with_stays_a_flour(mut conn: PoolConnection<Postgres>) {
    let flour = create(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let starter = create(&mut conn, "Desem", IngredientRole::Starter).await;
    ingredients::set_starter_flour(&mut conn, starter, Some(flour))
        .await
        .unwrap();

    let refused = ingredients::change(&mut conn, flour, |current| IngredientInput {
        role: IngredientRole::Other,
        ..current.input()
    })
    .await;
    assert!(
        matches!(refused, Err(Error::Invalid("starter_flour"))),
        "{refused:?}"
    );
    let renamed = ingredients::change(&mut conn, flour, |current| IngredientInput {
        name: "Tarwebloem T65".to_owned(),
        ..current.input()
    })
    .await
    .unwrap();
    assert_eq!(renamed.role, IngredientRole::Flour);

    let no_longer_a_starter = ingredients::change(&mut conn, starter, |current| IngredientInput {
        role: IngredientRole::Other,
        hydration: None,
        ..current.input()
    })
    .await
    .unwrap();
    assert_eq!(no_longer_a_starter.starter_flour, None);
    ingredients::change(&mut conn, flour, |current| IngredientInput {
        role: IngredientRole::Other,
        ..current.input()
    })
    .await
    .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_database_keeps_the_link_honest(mut conn: PoolConnection<Postgres>) {
    let flour = create(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let other = create(&mut conn, "Zeezout", IngredientRole::Other).await;
    let starter = create(&mut conn, "Desem", IngredientRole::Starter).await;
    let set = |id: IngredientId, flour: IngredientId| {
        sqlx::query("UPDATE ingredient SET starter_flour_id = $2 WHERE id = $1")
            .bind(id.get())
            .bind(flour.get())
    };
    assert!(
        set(other, flour).execute(&mut *conn).await.is_err(),
        "only a starter"
    );
    assert!(
        set(starter, starter).execute(&mut *conn).await.is_err(),
        "not itself"
    );
    set(starter, flour).execute(&mut *conn).await.unwrap();

    sqlx::query("DELETE FROM ingredient WHERE id = $1")
        .bind(flour.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        ingredients::get(&mut conn, starter)
            .await
            .unwrap()
            .starter_flour,
        None
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn prices_fill_in_water_and_a_fed_starter(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new("2026-12-01T10:00:00Z".parse().unwrap());
    let flour = create(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = create(&mut conn, "Water", IngredientRole::Water).await;
    let starter = create(&mut conn, "Desem", IngredientRole::Starter).await;
    let salt = create(&mut conn, "Zeezout", IngredientRole::Other).await;
    let day = date(2026, 12, 1);
    prices::add(
        &mut conn,
        &clock,
        &NewPrice {
            ingredient_id: flour,
            price: UnitPrice::new(Money::from_cents(2_137), 25_000).unwrap(),
            valid_from: day,
            by: None,
        },
    )
    .await
    .unwrap();

    let before = prices::prices_on(&mut conn, day).await.unwrap();
    assert_eq!(before.get(&water), Some(&UnitPrice::water()));
    assert_eq!(before.get(&starter), None, "no flour set: no price");
    assert_eq!(before.get(&salt), None);

    ingredients::set_starter_flour(&mut conn, starter, Some(flour))
        .await
        .unwrap();
    let after = prices::prices_on(&mut conn, day).await.unwrap();
    let derived = after[&starter];
    assert_eq!(derived.source(), PriceSource::Flour(flour));
    assert_eq!(derived.price(), Money::from_cents(2_137));
    assert_eq!(derived.weight_g(), 50_000);
    assert_eq!(after.get(&salt), None, "nothing else gets a price");
    assert_eq!(
        prices::prices_on(&mut conn, date(2026, 11, 30))
            .await
            .unwrap()
            .get(&starter),
        None,
        "before the flour has a price, the starter has none"
    );
}
