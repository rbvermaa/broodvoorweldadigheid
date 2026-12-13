#![forbid(unsafe_code)]

use db::audit::Actor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bakedays::{BakeDay, BakeDayStatus, NewBakeDay, Schedule, days};
use domain::{Clock, PickupLocationId};
use jiff::Timestamp;
use jobs::bake_days::tick;
use jobs::scheduler::{TickStorage, tick_key};
use jobs::{TickReport, schedule_tick, setup};
use sqlx::pool::PoolConnection;
use sqlx::{Acquire, PgConnection, PgPool, Postgres};
use testkit::FakeClock;

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// Saturday after the October change: pickup 11:00 CET, deadline Thursday 20:00 CET.
fn saturday() -> NewBakeDay {
    NewBakeDay {
        date: "2026-10-31".parse().unwrap(),
        location_id: PickupLocationId::new(1),
        online_ordering: true,
        charity_id: None,
    }
}

/// A day opening at `opens_at` with an approved bread on its range.
async fn day_opening_at(conn: &mut PgConnection, input: &NewBakeDay, opens_at: &str) -> BakeDay {
    let day = days::create(conn, input).await.unwrap();
    bread_on(conn, &day).await;
    days::update_schedule(
        conn,
        day.id,
        &Schedule {
            online_ordering: day.online_ordering,
            menu_publish_at: None,
            opens_at: Some(ts(opens_at)),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap()
}

/// Puts a bread with approved allergen data on the range and approves the kitchen-wide
/// may-contain list.
async fn bread_on(conn: &mut PgConnection, day: &BakeDay) {
    let bread: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
            may_contain_approved_at = '2026-10-01T10:00:00Z')
        INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            allergens_approved_by, allergens_approved_at)
        VALUES ('Desem', 450, 9, 800, 900, (SELECT id FROM baker), '2026-10-01T10:00:00Z') RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    bakedays::range::set_product(
        conn,
        day.id,
        &bakedays::BakeDayProduct {
            product_id: domain::ProductId::new(bread),
            max_qty: Some(10),
        },
    )
    .await
    .unwrap();
}

async fn status(conn: &mut PgConnection, day: &BakeDay) -> BakeDayStatus {
    days::get(conn, day.id).await.unwrap().status
}

async fn tick_at(conn: &mut PgConnection, clock: &FakeClock, now: &str) -> TickReport {
    clock.set(ts(now));
    tick(conn, clock).await.unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn opens_at_opens_at_and_closes_exactly_at_the_deadline_after_the_clock_change(
    mut conn: PoolConnection<Postgres>,
) {
    // Monday 26 October 09:00 CET, the day after summer time ends.
    let day = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    assert_eq!(day.cutoff_at, Some(ts("2026-10-29T19:00:00Z")));
    let clock = FakeClock::new(ts("2026-10-25T00:00:00Z"));

    let report = tick_at(&mut conn, &clock, "2026-10-26T07:59:59Z").await;
    assert_eq!(report, TickReport::default());
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Draft);

    let report = tick_at(&mut conn, &clock, "2026-10-26T08:00:00Z").await;
    assert_eq!(report.opened, [day.id]);
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Open);

    let report = tick_at(&mut conn, &clock, "2026-10-29T18:59:59Z").await;
    assert_eq!(report, TickReport::default());
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Open);

    let report = tick_at(&mut conn, &clock, "2026-10-29T19:00:00Z").await;
    assert_eq!(report.closed, [day.id]);
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Closed);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_second_tick_changes_nothing(mut conn: PoolConnection<Postgres>) {
    let day = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    let clock = FakeClock::new(ts("2026-10-27T12:00:00Z"));
    assert_eq!(tick(&mut conn, &clock).await.unwrap().opened, [day.id]);
    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        TickReport::default()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn days_without_opening_time_production_only_or_past_deadline_stay_shut(
    mut conn: PoolConnection<Postgres>,
) {
    let no_opening_time = days::create(&mut conn, &saturday()).await.unwrap();
    let production_only = days::create(
        &mut conn,
        &NewBakeDay {
            date: "2026-11-14".parse().unwrap(),
            online_ordering: false,
            ..saturday()
        },
    )
    .await
    .unwrap();
    let missed = day_opening_at(
        &mut conn,
        &NewBakeDay {
            date: "2026-11-07".parse().unwrap(),
            ..saturday()
        },
        "2026-11-02T08:00:00Z",
    )
    .await;
    let clock = FakeClock::new(ts("2026-11-05T19:00:00Z"));

    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        TickReport::default()
    );

    for day in [&no_opening_time, &production_only, &missed] {
        assert_eq!(status(&mut conn, day).await, BakeDayStatus::Draft);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_day_without_pickup_slots_is_refused_and_the_rest_still_opens(
    mut conn: PoolConnection<Postgres>,
) {
    let good = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    let friday = days::create(
        &mut conn,
        &NewBakeDay {
            date: "2026-10-30".parse().unwrap(),
            online_ordering: false,
            ..saturday()
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE bake_day SET online_ordering = true, opens_at = '2026-10-26T08:00:00Z',
            cutoff_at = '2026-10-28T19:00:00Z' WHERE id = $1",
    )
    .bind(friday.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    bread_on(&mut conn, &friday).await;
    let clock = FakeClock::new(ts("2026-10-26T09:00:00Z"));
    let report = tick(&mut conn, &clock).await.unwrap();
    assert_eq!(report.opened, [good.id]);
    assert_eq!(report.refused, [friday.id]);
    assert_eq!(status(&mut conn, &good).await, BakeDayStatus::Open);
    assert_eq!(status(&mut conn, &friday).await, BakeDayStatus::Draft);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn cancelled_days_are_left_alone(mut conn: PoolConnection<Postgres>) {
    let day = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    let clock = FakeClock::new(ts("2026-10-25T12:00:00Z"));
    days::cancel(&mut conn, &clock, day.id, "Ziek", Actor::System("test"))
        .await
        .unwrap();
    clock.set(ts("2026-10-27T12:00:00Z"));
    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        TickReport::default()
    );
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Cancelled);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_day_locked_by_another_session_waits_for_the_next_tick(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let day = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    let clock = FakeClock::new(ts("2026-10-27T12:00:00Z"));

    let mut other = pool.acquire().await.unwrap();
    let mut held = other.begin().await.unwrap();
    sqlx::query("SELECT id FROM bake_day WHERE id = $1 FOR UPDATE")
        .bind(day.id.get())
        .execute(&mut *held)
        .await
        .unwrap();

    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        TickReport::default()
    );
    held.rollback().await.unwrap();

    assert_eq!(tick(&mut conn, &clock).await.unwrap().opened, [day.id]);
}

async fn queued_ticks(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT idempotency_key FROM apalis.jobs WHERE idempotency_key LIKE 'bake-day-tick:%'
        ORDER BY idempotency_key",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn one_tick_is_queued_per_minute_however_many_servers_ask(pool: PgPool) {
    setup(&pool).await.unwrap();
    let mut first_server = TickStorage::new(&pool);
    let mut second_server = TickStorage::new(&pool);
    let clock = FakeClock::new(ts("2026-10-29T18:59:05Z"));

    assert!(schedule_tick(&mut first_server, &clock).await.unwrap());
    clock.set(ts("2026-10-29T18:59:55Z"));
    assert!(!schedule_tick(&mut second_server, &clock).await.unwrap());
    clock.set(ts("2026-10-29T19:00:00Z"));
    assert!(schedule_tick(&mut second_server, &clock).await.unwrap());

    assert_eq!(
        queued_ticks(&pool).await,
        [
            tick_key(ts("2026-10-29T18:59:00Z")),
            tick_key(ts("2026-10-29T19:00:00Z")),
        ]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn setup_can_run_twice(pool: PgPool) {
    setup(&pool).await.unwrap();
    setup(&pool).await.unwrap();
}

async fn workers(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM apalis.workers WHERE id LIKE 'bake-day-ticks-%'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_servers_work_the_queue_and_open_the_day_once(pool: PgPool) {
    setup(&pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let day = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new(ts("2026-10-27T12:00:00Z")));
    let mut servers = Vec::new();
    for name in ["server-a", "server-b"] {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(jobs::run(
            pool.clone(),
            Arc::clone(&clock),
            jobs::Mail {
                sender: Some(Arc::new(testkit::FakeEmailSender::new())),
                i18n: Arc::new(i18n::Translator::dutch().unwrap()),
                links: notify::subscribers::Links::new("https://broodvoorweldadigheid.nl"),
                orders: Arc::new(jobs::OrderEmails::new(
                    Arc::new(i18n::Translator::dutch().unwrap()),
                    "https://shop.example.org",
                )),
                payments: Arc::new(testkit::FakePaymentProvider::new()),
            },
            name.to_owned(),
            async {
                stopped.await.ok();
            },
        ));
        servers.push((stop, handle));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    while status(&mut conn, &day).await != BakeDayStatus::Open || workers(&pool).await < 2 {
        assert!(
            Instant::now() < deadline,
            "the day never opened on two workers"
        );
        assert!(
            servers.iter().all(|(_, handle)| !handle.is_finished()),
            "a server stopped early"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for (stop, handle) in servers {
        stop.send(()).unwrap();
        handle.await.unwrap().unwrap();
    }
    assert_eq!(
        queued_ticks(&pool).await,
        [tick_key(ts("2026-10-27T12:00:00Z"))]
    );
    let ran_on: Option<String> =
        sqlx::query_scalar("SELECT lock_by FROM apalis.jobs WHERE idempotency_key = $1")
            .bind(tick_key(ts("2026-10-27T12:00:00Z")))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        ran_on.as_deref().is_some_and(|worker| {
            ["bake-day-ticks-server-a", "bake-day-ticks-server-b"].contains(&worker)
        }),
        "the tick ran on {ran_on:?}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_tick_logs_its_opens_and_closes_as_the_job(mut conn: PoolConnection<Postgres>) {
    let day = day_opening_at(&mut conn, &saturday(), "2026-10-26T08:00:00Z").await;
    let clock = FakeClock::new(ts("2026-10-26T08:00:30Z"));
    tick_at(&mut conn, &clock, "2026-10-26T08:00:30Z").await;
    tick_at(&mut conn, &clock, "2026-10-29T19:00:10Z").await;
    let logged: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT action, actor, (extract(epoch FROM at) * 1000000)::bigint
        FROM audit_log WHERE entity = 'bake_day' AND entity_id = $1 ORDER BY id",
    )
    .bind(day.id.get())
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(
        logged,
        [
            (
                "opened".to_owned(),
                "system:bake-days".to_owned(),
                db::time::to_micros(ts("2026-10-26T08:00:30Z"))
            ),
            (
                "closed".to_owned(),
                "system:bake-days".to_owned(),
                db::time::to_micros(ts("2026-10-29T19:00:10Z"))
            ),
        ]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_day_not_ready_to_open_is_refused_until_it_is(mut conn: PoolConnection<Postgres>) {
    let day = days::create(&mut conn, &saturday()).await.unwrap();
    let day = days::update_schedule(
        &mut conn,
        day.id,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-10-26T08:00:00Z")),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap();
    let clock = FakeClock::new(ts("2026-10-25T00:00:00Z"));
    let report = tick_at(&mut conn, &clock, "2026-10-26T08:00:00Z").await;
    assert_eq!(report.refused, [day.id]);
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Draft);

    bread_on(&mut conn, &day).await;
    sqlx::query("UPDATE company SET kvk = NULL")
        .execute(&mut *conn)
        .await
        .unwrap();
    let report = tick_at(&mut conn, &clock, "2026-10-26T08:00:30Z").await;
    assert_eq!(report.refused, [day.id]);
    sqlx::query("UPDATE company SET kvk = '12345678'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let report = tick_at(&mut conn, &clock, "2026-10-26T08:01:00Z").await;
    assert_eq!(report.opened, [day.id]);
    assert_eq!(status(&mut conn, &day).await, BakeDayStatus::Open);
}
