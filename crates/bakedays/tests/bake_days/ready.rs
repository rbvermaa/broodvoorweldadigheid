use bakedays::ready::{self, MustFix, WorthALook};
use bakedays::status::TransitionRefused;
use bakedays::{BakeDayProduct, BakeDayStatus, Error, NewBakeDay, days, range};
use db::audit::Actor;
use domain::{BakeDayId, Clock};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::FakeClock;

use crate::common::{charity, create_day, date, next_saturday, product, ready, saturday, ts};

/// Wednesday before the deadline of [`saturday`] (Thursday 20:00 CET).
const WEDNESDAY: &str = "2026-10-28T12:00:00Z";

async fn must_fix(conn: &mut PgConnection, day: BakeDayId) -> Vec<MustFix> {
    ready::readiness(conn, day, ts(WEDNESDAY))
        .await
        .unwrap()
        .must_fix
}

async fn refused(conn: &mut PgConnection, day: BakeDayId) -> Vec<MustFix> {
    let clock = FakeClock::new(ts(WEDNESDAY));
    match days::open(conn, &clock, day, Actor::System("test")).await {
        Err(Error::NotReady(must_fix)) => must_fix,
        other => panic!("not refused as not ready: {other:?}"),
    }
}

async fn status(conn: &mut PgConnection, day: BakeDayId) -> BakeDayStatus {
    days::get(conn, day).await.unwrap().status
}

async fn sql(conn: &mut PgConnection, query: &'static str, id: i64) {
    sqlx::query(query).bind(id).execute(conn).await.unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_complete_drop_is_ready_and_opens(mut conn: PoolConnection<Postgres>) {
    let food_bank = charity(&mut conn, "Voedselbank", false).await;
    let day = create_day(
        &mut conn,
        &NewBakeDay {
            charity_id: Some(food_bank),
            ..saturday()
        },
    )
    .await;
    ready(&mut conn, day.id).await;
    let readiness = ready::readiness(&mut conn, day.id, ts(WEDNESDAY))
        .await
        .unwrap();
    assert!(readiness.ready());
    assert_eq!(readiness.worth_a_look, []);
    let clock = FakeClock::new(ts(WEDNESDAY));
    let opened = days::open(&mut conn, &clock, day.id, Actor::System("test"))
        .await
        .unwrap();
    assert_eq!(opened.status, BakeDayStatus::Open);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_empty_range_blocks_opening(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    product(&mut conn, "Desem").await;
    assert_eq!(must_fix(&mut conn, day.id).await, [MustFix::NothingToOrder]);
    assert_eq!(refused(&mut conn, day.id).await, [MustFix::NothingToOrder]);
    assert_eq!(status(&mut conn, day.id).await, BakeDayStatus::Draft);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_range_of_products_outside_the_shop_blocks_opening(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    let granola = ready(&mut conn, day.id).await;
    sql(
        &mut conn,
        "UPDATE product SET sold_online = false WHERE id = $1",
        granola.get(),
    )
    .await;
    assert_eq!(refused(&mut conn, day.id).await, [MustFix::NothingToOrder]);
    let readiness = ready::readiness(&mut conn, day.id, ts(WEDNESDAY))
        .await
        .unwrap();
    assert!(
        readiness
            .worth_a_look
            .contains(&WorthALook::NotInShop(granola))
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unapproved_allergens_block_opening(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    let bread = ready(&mut conn, day.id).await;
    sql(
        &mut conn,
        "UPDATE product SET allergens_approved_by = NULL, allergens_approved_at = NULL WHERE id = $1",
        bread.get(),
    )
    .await;
    let expected = [MustFix::AllergensNotApproved(bread)];
    assert_eq!(must_fix(&mut conn, day.id).await, expected);
    assert_eq!(refused(&mut conn, day.id).await, expected);
    assert_eq!(status(&mut conn, day.id).await, BakeDayStatus::Draft);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unapproved_kitchen_list_blocks_opening(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    ready(&mut conn, day.id).await;
    sql(
        &mut conn,
        "UPDATE company SET may_contain_approved_by = NULL, may_contain_approved_at = NULL
        WHERE $1 = $1",
        0,
    )
    .await;
    let expected = [MustFix::KitchenListNotApproved];
    assert_eq!(must_fix(&mut conn, day.id).await, expected);
    assert_eq!(refused(&mut conn, day.id).await, expected);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_pickup_slot_blocks_opening(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    ready(&mut conn, day.id).await;
    sql(
        &mut conn,
        "DELETE FROM pickup_slot WHERE bake_day_id = $1",
        day.id.get(),
    )
    .await;
    let expected = [MustFix::NoPickupSlot];
    assert_eq!(must_fix(&mut conn, day.id).await, expected);
    assert_eq!(refused(&mut conn, day.id).await, expected);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_passed_deadline_blocks_opening_from_the_deadline_on(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    ready(&mut conn, day.id).await;
    let cutoff = ts("2026-10-29T19:00:00Z");
    let before = ready::readiness(&mut conn, day.id, ts("2026-10-29T18:59:59Z"))
        .await
        .unwrap();
    assert!(before.ready());
    assert_eq!(
        before.worth_a_look,
        [WorthALook::DeadlineSoon(cutoff), WorthALook::NoCharity]
    );
    let at = ready::readiness(&mut conn, day.id, cutoff).await.unwrap();
    assert_eq!(at.must_fix, [MustFix::DeadlinePassed]);
    let clock = FakeClock::new(cutoff);
    assert!(matches!(
        days::open(&mut conn, &clock, day.id, Actor::System("test")).await,
        Err(Error::Transition(TransitionRefused::DeadlinePassed))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_open_drop_stays_open_when_a_check_fails_later(mut conn: PoolConnection<Postgres>) {
    let day = create_day(&mut conn, &saturday()).await;
    let bread = ready(&mut conn, day.id).await;
    let clock = FakeClock::new(ts(WEDNESDAY));
    days::open(&mut conn, &clock, day.id, Actor::System("test"))
        .await
        .unwrap();
    sql(
        &mut conn,
        "UPDATE product SET allergens_approved_by = NULL, allergens_approved_at = NULL WHERE id = $1",
        bread.get(),
    )
    .await;
    range::remove_product(&mut conn, day.id, bread)
        .await
        .unwrap();
    assert_eq!(status(&mut conn, day.id).await, BakeDayStatus::Open);
    clock.set(ts("2026-10-29T19:00:00Z"));
    let closed = days::close(&mut conn, &clock, day.id, Actor::System("test"))
        .await
        .unwrap();
    assert_eq!(closed.status, BakeDayStatus::Closed);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_maximum_is_compared_with_the_last_drop_that_was_not_cancelled(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-20T12:00:00Z"));
    let earlier = create_day(
        &mut conn,
        &NewBakeDay {
            date: date("2026-10-24"),
            ..saturday()
        },
    )
    .await;
    let bread = ready(&mut conn, earlier.id).await;
    let cancelled = create_day(&mut conn, &saturday()).await;
    let day = create_day(&mut conn, &next_saturday()).await;
    for (on, max_qty) in [(cancelled.id, Some(40)), (day.id, Some(4))] {
        range::set_product(
            &mut conn,
            on,
            &BakeDayProduct {
                product_id: bread,
                max_qty,
            },
        )
        .await
        .unwrap();
    }
    days::cancel(
        &mut conn,
        &clock,
        cancelled.id,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .unwrap();
    let readiness = ready::readiness(&mut conn, day.id, clock.now())
        .await
        .unwrap();
    assert!(readiness.ready());
    assert_eq!(
        readiness.worth_a_look,
        [
            WorthALook::NoCharity,
            WorthALook::UnusualMaximum {
                product: bread,
                max: 4,
                last: 10
            }
        ]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn planned_drops_are_found_by_opening_time_or_deadline(mut conn: PoolConnection<Postgres>) {
    let now = ts("2026-10-20T12:00:00Z");
    let first = create_day(&mut conn, &saturday()).await;
    let second = create_day(&mut conn, &next_saturday()).await;
    let ids = |days: Vec<bakedays::BakeDay>| days.into_iter().map(|d| d.id).collect::<Vec<_>>();
    let week = ts("2026-10-27T12:00:00Z");
    assert_eq!(
        ids(days::planned_by(&mut conn, now, week).await.unwrap()),
        []
    );
    let soon = ts("2026-10-30T12:00:00Z");
    assert_eq!(
        ids(days::planned_by(&mut conn, now, soon).await.unwrap()),
        [first.id]
    );
    sqlx::query("UPDATE bake_day SET opens_at = '2026-10-26T08:00:00Z' WHERE id = $1")
        .bind(second.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        ids(days::planned_by(&mut conn, now, week).await.unwrap()),
        [second.id]
    );
    let after_first = ts("2026-10-29T19:00:00Z");
    assert_eq!(
        ids(days::planned_by(&mut conn, after_first, soon)
            .await
            .unwrap()),
        [second.id]
    );
}
