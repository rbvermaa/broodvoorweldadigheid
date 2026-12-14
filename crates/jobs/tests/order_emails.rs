//! Pickup reminders and cancellation emails queued by jobs (F9, ADR 0022).
#![forbid(unsafe_code)]

use db::audit::Actor;
use std::sync::Arc;

use bakedays::{NewBakeDay, Schedule, days};
use domain::{Money, OrderId, PickupLocationId, ProductId};
use i18n::Translator;
use jiff::Timestamp;
use jiff::civil::time;
use jobs::OrderEmails;
use jobs::order_emails::{
    confirmation_key, enqueue_cancellation, enqueue_due_reminders, enqueue_on_account_confirmation,
    reminder_due, reminder_key,
};
use orders::{Cart, CustomerInput, OrderedBy, PaidOutcome, PaymentReceived};
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn emails() -> OrderEmails {
    OrderEmails::new(
        Arc::new(Translator::dutch().unwrap()),
        "https://shop.example.org",
    )
}

/// Saturday after the October change: pickup 11:00–12:00 CET (10:00Z).
fn saturday() -> NewBakeDay {
    NewBakeDay {
        date: "2026-10-31".parse().unwrap(),
        location_id: PickupLocationId::new(1),
        online_ordering: true,
        charity_id: None,
    }
}

async fn company_details(conn: &mut PgConnection) {
    sqlx::query("UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'")
        .execute(conn)
        .await
        .unwrap();
}

async fn bread(conn: &mut PgConnection) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-08-01T10:00:00Z')
         INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online, allergens_approved_by, allergens_approved_at)
         VALUES ('Desem', 450, 9, 800, 900, true, (SELECT id FROM baker), '2026-10-01T10:00:00Z') RETURNING id",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    ProductId::new(id)
}

struct Shop {
    clock: FakeClock,
    cart: Cart,
    slot: domain::PickupSlotId,
    day: domain::BakeDayId,
}

/// An open Saturday with one bread on the range, on the Wednesday before.
async fn shop(conn: &mut PgConnection) -> Shop {
    company_details(conn).await;
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let day = days::create(conn, &saturday()).await.unwrap();
    days::update_schedule(
        conn,
        day.id,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-10-01T00:00:00Z")),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap();
    let slot = days::list_slots(conn, day.id).await.unwrap()[0].id;
    let product = bread(conn).await;
    bakedays::range::set_product(
        conn,
        day.id,
        &bakedays::BakeDayProduct {
            product_id: product,
            max_qty: None,
        },
    )
    .await
    .unwrap();
    days::open(conn, &clock, day.id, Actor::System("test"))
        .await
        .unwrap();
    let mut cart = Cart::new(day.id);
    cart.set(product, 2, None).unwrap();
    Shop {
        clock,
        cart,
        slot,
        day: day.id,
    }
}

async fn order(conn: &mut PgConnection, shop: &Shop, email: &str, pay: bool) -> OrderId {
    let order = orders::checkout(
        conn,
        &shop.clock,
        &shop.cart,
        &CustomerInput {
            email: email.to_owned(),
            name: "Test Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        shop.slot,
        OrderedBy::Guest,
    )
    .await
    .unwrap();
    if pay {
        let outcome = orders::mark_paid(
            conn,
            &shop.clock,
            order.id,
            &PaymentReceived {
                reference: format!("tr_{}", order.id.get()),
                amount: order.total,
            },
        )
        .await
        .unwrap();
        assert!(matches!(outcome, PaidOutcome::Paid { .. }));
    }
    order.id
}

#[derive(Debug, sqlx::FromRow)]
struct Queued {
    kind: String,
    to_address: String,
    text_body: String,
    dedupe_key: Option<String>,
}

async fn outbox(pool: &PgPool) -> Vec<Queued> {
    sqlx::query_as("SELECT kind, to_address, text_body, dedupe_key FROM email_outbox ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn remind_at(conn: &mut PgConnection, clock: &FakeClock, now: &str) -> Vec<OrderId> {
    clock.set(ts(now));
    enqueue_due_reminders(conn, clock, &emails()).await.unwrap()
}

#[test]
fn the_reminder_is_due_the_evening_before_in_local_time() {
    let six = time(18, 0, 0, 0);
    assert_eq!(
        reminder_due(ts("2026-10-31T10:00:00Z"), six),
        ts("2026-10-30T17:00:00Z"),
        "Friday 18:00 CET after the October change"
    );
    assert_eq!(
        reminder_due(ts("2026-10-24T09:00:00Z"), six),
        ts("2026-10-23T16:00:00Z"),
        "Friday 18:00 CEST before it"
    );
    assert_eq!(
        reminder_due(ts("2026-10-26T10:00:00Z"), six),
        ts("2026-10-25T17:00:00Z"),
        "on the change day itself"
    );
    assert_eq!(
        reminder_due(ts("2026-03-30T09:00:00Z"), six),
        ts("2026-03-29T16:00:00Z"),
        "on the March change day"
    );
    assert_eq!(
        reminder_due(ts("2026-10-30T23:30:00Z"), time(7, 30, 0, 0)),
        ts("2026-10-30T06:30:00Z"),
        "the local date counts: 00:30 Saturday is still Saturday"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn one_reminder_per_paid_order_at_six_the_evening_before_after_the_clock_change(
    pool: PgPool,
) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let paid = order(&mut conn, &shop, "betaald@example.org", true).await;
    order(&mut conn, &shop, "onbetaald@example.org", false).await;

    assert!(
        remind_at(&mut conn, &shop.clock, "2026-10-30T16:30:00Z")
            .await
            .is_empty(),
        "17:30 CET is too early, though it would be 18:30 in summer time"
    );
    assert!(
        remind_at(&mut conn, &shop.clock, "2026-10-30T16:59:59Z")
            .await
            .is_empty()
    );
    assert_eq!(
        remind_at(&mut conn, &shop.clock, "2026-10-30T17:00:00Z").await,
        [paid]
    );
    assert!(
        remind_at(&mut conn, &shop.clock, "2026-10-30T17:01:00Z")
            .await
            .is_empty(),
        "a second tick queues nothing"
    );

    let queued = outbox(&pool).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0].kind, "pickup_reminder");
    assert_eq!(queued[0].to_address, "betaald@example.org");
    assert_eq!(
        queued[0].dedupe_key.as_deref(),
        Some(reminder_key(paid).as_str())
    );
    assert!(
        queued[0].text_body.contains("2 × Desem"),
        "{}",
        queued[0].text_body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_reminder_for_cancelled_orders_or_after_pickup_started(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let cancelled = order(&mut conn, &shop, "geannuleerd@example.org", true).await;
    sqlx::query(
        r#"UPDATE "order" SET status = 'cancelled', cancel_reason = 'staff' WHERE id = $1"#,
    )
    .bind(cancelled.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let late = order(&mut conn, &shop, "laat@example.org", true).await;
    assert!(
        remind_at(&mut conn, &shop.clock, "2026-10-31T10:00:00Z")
            .await
            .is_empty(),
        "pickup has started"
    );
    assert_eq!(
        remind_at(&mut conn, &shop.clock, "2026-10-31T09:59:00Z").await,
        [late],
        "the cancelled order is skipped"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_staff_cancellation_is_queued_once_and_names_the_refund(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let paid = order(&mut conn, &shop, "klant@example.org", true).await;
    let refund = Some(Money::from_cents(900));
    let first = enqueue_cancellation(&mut conn, &shop.clock, &emails(), paid, refund)
        .await
        .unwrap();
    let again = enqueue_cancellation(&mut conn, &shop.clock, &emails(), paid, refund)
        .await
        .unwrap();
    assert!(first.is_some());
    assert_eq!(again, None);
    let queued = outbox(&pool).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].kind, "order_cancelled");
    assert!(
        queued[0]
            .text_body
            .contains("We storten €\u{a0}9,00 terug."),
        "{}",
        queued[0].text_body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_a_locked_order_is_skipped_before_contacting_the_relay(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let paid = order(&mut conn, &shop, "held@example.org", true).await;
    jobs::order_emails::enqueue_confirmation(&mut conn, &shop.clock, &emails(), paid, None)
        .await
        .unwrap();
    let sender = testkit::FakeEmailSender::new();
    let mut moving = pool.begin().await.unwrap();
    sqlx::query(r#"SELECT id FROM "order" WHERE id=$1 FOR UPDATE"#)
        .bind(paid.get())
        .fetch_one(&mut *moving)
        .await
        .unwrap();
    let report = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        notify::send_pending(&mut conn, &sender, &shop.clock, 1),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(report.sent, 0);
    assert!(sender.sent().is_empty());
    moving.rollback().await.unwrap();
    let sent = notify::send_pending(&mut conn, &sender, &shop.clock, 1)
        .await
        .unwrap();
    assert_eq!(sent.sent, 1);
    assert_eq!(sender.sent().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_retry_waits_for_the_drop_before_the_order_and_sees_cancellation(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let paid = order(&mut conn, &shop, "retry@example.org", true).await;
    let mut cancelling = pool.begin().await.unwrap();
    days::cancel(
        &mut cancelling,
        &shop.clock,
        shop.day,
        "De oven is stuk",
        Actor::System("test"),
    )
    .await
    .unwrap();
    let mail = emails();
    let mut retry = Box::pin(jobs::operations::retry(
        &mut conn,
        &shop.clock,
        &mail,
        paid,
        Actor::System("test"),
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut retry)
            .await
            .is_err()
    );
    sqlx::query(r#"SELECT id FROM "order" WHERE id=$1 FOR UPDATE NOWAIT"#)
        .bind(paid.get())
        .fetch_one(&mut *cancelling)
        .await
        .expect("retry must wait for the bake day before taking the order lock");
    cancelling.commit().await.unwrap();
    assert!(!retry.await.unwrap());
    let overview = jobs::operations::overview(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert!(overview.missing.is_empty());
    assert!(outbox(&pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn missing_or_failed_confirmations_are_recoverable_once(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let paid = order(&mut conn, &shop, "retry@example.org", true).await;
    let staff = Actor::Staff(domain::StaffUserId::new(1));
    let mail = emails();
    let before = jobs::operations::overview(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert_eq!(before.missing, [paid]);
    assert!(before.backup.is_none());
    sqlx::query("INSERT INTO email_outbox (kind,to_address,subject,text_body,html_body,status,last_error,created_at,next_attempt_at)
        VALUES ('staff_login_link','example@example.org','test','','','failed','expired before it was sent','2026-10-28','2026-10-28')")
        .execute(&mut *conn).await.unwrap();
    assert_eq!(
        jobs::operations::overview(&mut conn, &shop.clock)
            .await
            .unwrap()
            .other_failures,
        0
    );
    sqlx::query("DELETE FROM email_outbox WHERE kind='staff_login_link'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let mut second = pool.acquire().await.unwrap();
    let (a, b) = tokio::join!(
        jobs::operations::retry(&mut conn, &shop.clock, &mail, paid, staff),
        jobs::operations::retry(&mut second, &shop.clock, &mail, paid, staff)
    );
    assert_ne!(a.unwrap(), b.unwrap());
    drop(second);
    assert!(
        !jobs::operations::retry(&mut conn, &shop.clock, &mail, paid, staff)
            .await
            .unwrap()
    );
    sqlx::query("UPDATE email_outbox SET status='failed', failed_at=created_at")
        .execute(&mut *conn)
        .await
        .unwrap();
    let failed = jobs::operations::overview(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert_eq!(failed.failed, [paid]);
    assert!(
        jobs::operations::retry(&mut conn, &shop.clock, &mail, paid, staff)
            .await
            .unwrap()
    );
    assert_eq!(outbox(&pool).await.len(), 1);
    sqlx::query("UPDATE email_outbox SET status='sent', sent_at=created_at")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("DELETE FROM email_outbox")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        !jobs::operations::retry(&mut conn, &shop.clock, &mail, paid, staff)
            .await
            .unwrap()
    );
    assert!(
        jobs::operations::overview(&mut conn, &shop.clock)
            .await
            .unwrap()
            .missing
            .is_empty()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_daily_summary_once_at_six_amsterdam_time_only_for_active_owners(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    sqlx::query(
        "INSERT INTO staff_user (oidc_sub,name,email,role,active) VALUES
        ('eva','Eva','eva@example.org','owner',true),
        ('mo','Mo','mo@example.org','owner',false),
        ('kim','Kim','kim@example.org','counter',true)",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    shop.clock.set(ts("2026-10-29T04:59:00Z"));
    order(&mut conn, &shop, "unpaid@example.org", false).await;
    jobs::operations::morning(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert!(outbox(&pool).await.is_empty());
    shop.clock.set(ts("2026-10-29T05:00:00Z"));
    for _ in 0..2 {
        jobs::operations::morning(&mut conn, &shop.clock)
            .await
            .unwrap();
    }
    let mail = outbox(&pool).await;
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].to_address, "eva@example.org");
    assert_eq!(mail[0].kind, "staff_daily");
    assert!(mail[0].text_body.contains("Unpaid orders"));
    assert!(!mail[0].text_body.contains("unpaid@example.org"));
    sqlx::query("UPDATE company SET last_backup_at='2026-10-28T03:00:00Z'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let report = jobs::operations::overview(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert!(!report.stale(ts("2026-10-29T05:00:00Z")));
    assert!(report.stale(ts("2026-10-29T05:00:01Z")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_kvk_details_nothing_is_queued(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let paid = order(&mut conn, &shop, "klant@example.org", true).await;
    sqlx::query("UPDATE company SET kvk = NULL")
        .execute(&mut *conn)
        .await
        .unwrap();
    let error = enqueue_cancellation(&mut conn, &shop.clock, &emails(), paid, None)
        .await
        .unwrap_err();
    assert!(matches!(error, jobs::EmailError::CompanyIncomplete));
    assert!(
        enqueue_due_reminders(&mut conn, &shop.clock, &emails())
            .await
            .is_ok()
    );
    shop.clock.set(ts("2026-10-30T17:00:00Z"));
    assert!(matches!(
        enqueue_due_reminders(&mut conn, &shop.clock, &emails()).await,
        Err(jobs::EmailError::CompanyIncomplete)
    ));
    assert!(outbox(&pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_reminder_when_the_drop_is_cancelled_after_payment(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    order(&mut conn, &shop, "klant@example.org", true).await;
    days::cancel(
        &mut conn,
        &shop.clock,
        shop.day,
        "De oven is stuk",
        Actor::System("test"),
    )
    .await
    .unwrap();
    assert!(
        remind_at(&mut conn, &shop.clock, "2026-10-30T17:00:00Z")
            .await
            .is_empty()
    );
    assert!(outbox(&pool).await.is_empty());
}

async fn on_account(conn: &mut PgConnection, shop: &Shop, invoice_email: &str) -> OrderId {
    let staff: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO customer (email, name, created_at)
            VALUES ('inkoop@dehoek.example', 'Inkoop', '2026-10-01T10:00:00Z') RETURNING id),
        a AS (INSERT INTO business_account (customer_id, company_name, kvk, invoice_address,
            invoice_email, on_account_allowed)
            SELECT id, 'Café De Hoek', '12345678', 'Dorpsstraat 1', $1, true FROM c)
        SELECT id FROM staff_user WHERE oidc_sub = 'test-baker'",
    )
    .bind(invoice_email)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    orders::checkout_on_account(
        conn,
        &shop.clock,
        &shop.cart,
        &CustomerInput {
            email: "inkoop@dehoek.example".to_owned(),
            name: "Café De Hoek".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        shop.slot,
        domain::StaffUserId::new(staff),
    )
    .await
    .unwrap()
    .id
}

async fn cc(pool: &PgPool) -> Vec<Option<String>> {
    sqlx::query_scalar("SELECT cc_address FROM email_outbox ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f11a_refunded_charity_orders_cannot_rebuild_a_donation_confirmation(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    sqlx::query(
        "WITH c AS (INSERT INTO charity (name, url)
            VALUES ('Voedselbank', 'https://example.org') RETURNING id)
        UPDATE bake_day SET charity_id = c.id FROM c WHERE bake_day.id = $1",
    )
    .bind(shop.day.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let order = on_account(&mut conn, &shop, "factuur@dehoek.example").await;
    sqlx::query(
        r#"WITH invoice AS (
            INSERT INTO manual_invoice (customer_id, invoice_number, invoice_date, period_from,
                period_to, total_cents, recorded_at, recorded_by)
            SELECT customer_id, '2026-01', '2026-10-28', '2026-10-01', '2026-10-31',
                total_cents, created_at, 'test' FROM "order" WHERE id=$1 RETURNING id)
        UPDATE "order" SET manual_invoice_id=invoice.id FROM invoice WHERE "order".id=$1"#,
    )
    .bind(order.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        r#"WITH receipt AS (
            INSERT INTO charity_invoice_receipt (invoice_id, paid_on, amount_cents, recorded_at, recorded_by)
            SELECT manual_invoice_id, '2026-10-28', total_cents, created_at, 'test' FROM "order" WHERE id=$1)
        INSERT INTO donation_allocation (order_id, charity_id, amount_cents, status, created_at)
        SELECT o.id, d.charity_id, o.total_cents, 'earmarked', o.created_at
        FROM "order" o JOIN bake_day d ON d.id=o.bake_day_id WHERE o.id=$1"#,
    )
    .bind(order.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let mail = emails();
    enqueue_on_account_confirmation(&mut conn, &shop.clock, &mail, order)
        .await
        .unwrap()
        .expect("paid charity order");
    assert!(outbox(&pool).await[0].text_body.contains("Voedselbank"));
    sqlx::query("UPDATE email_outbox SET status='failed', failed_at=created_at")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        orders::awaiting_pickup_in_slot(&mut conn, shop.slot)
            .await
            .unwrap(),
        [order]
    );
    let mut refund = pool.begin().await.unwrap();
    sqlx::query(r#"SELECT id FROM "order" WHERE id=$1 FOR UPDATE"#)
        .bind(order.get())
        .fetch_one(&mut *refund)
        .await
        .unwrap();
    sqlx::query(
        r#"INSERT INTO charity_invoice_refund (order_id, invoice_id, amount_cents, recorded_at, recorded_by)
        SELECT id, manual_invoice_id, total_cents, created_at, 'test' FROM "order" WHERE id=$1"#,
    )
    .bind(order.get())
    .execute(&mut *refund)
    .await
    .unwrap();
    let mut pickup = Box::pin(orders::lock_awaiting_pickup(&mut conn, order));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut pickup)
            .await
            .is_err()
    );
    refund.commit().await.unwrap();
    assert_eq!(pickup.await.unwrap(), None);
    assert!(
        orders::awaiting_pickup_in_slot(&mut conn, shop.slot)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        orders::awaiting_pickup(
            &mut conn,
            ts("2026-10-30T17:00:00Z"),
            ts("2026-11-01T00:00:00Z")
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert!(
        remind_at(&mut conn, &shop.clock, "2026-10-30T17:00:00Z")
            .await
            .is_empty()
    );
    let overview = jobs::operations::overview(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert!(overview.failed.is_empty());
    assert!(
        !jobs::operations::retry(&mut conn, &shop.clock, &mail, order, Actor::System("test"))
            .await
            .unwrap()
    );
    jobs::order_emails::refresh_confirmation(
        &mut conn,
        &shop.clock,
        &mail,
        order,
        orders::PaymentMode::OnAccount,
    )
    .await
    .unwrap();
    assert!(outbox(&pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_failed_eligibility_check_keeps_the_order_change_and_allows_retry(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let order = on_account(&mut conn, &shop, "factuur@dehoek.example").await;
    let mail = emails();
    enqueue_on_account_confirmation(&mut conn, &shop.clock, &mail, order)
        .await
        .unwrap();
    let mut blocked = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE confirmation_delivery IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocked)
        .await
        .unwrap();
    let mut change = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '100ms'")
        .execute(&mut *change)
        .await
        .unwrap();
    sqlx::query(r#"UPDATE "order" SET note = 'Ophalen' WHERE id = $1"#)
        .bind(order.get())
        .execute(&mut *change)
        .await
        .unwrap();
    jobs::order_emails::refresh_confirmation(
        &mut change,
        &shop.clock,
        &mail,
        order,
        orders::PaymentMode::OnAccount,
    )
    .await
    .unwrap();
    change.commit().await.unwrap();
    blocked.rollback().await.unwrap();
    assert!(outbox(&pool).await.is_empty());
    let note: String = sqlx::query_scalar(r#"SELECT note FROM "order" WHERE id = $1"#)
        .bind(order.get())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(note, "Ophalen");
    assert!(
        jobs::operations::retry(&mut conn, &shop.clock, &mail, order, Actor::System("test"))
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_invoice_receipt_after_collection_does_not_restart_confirmation(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let order = on_account(&mut conn, &shop, "factuur@dehoek.example").await;
    let mail = emails();
    enqueue_on_account_confirmation(&mut conn, &shop.clock, &mail, order)
        .await
        .unwrap();
    sqlx::query("UPDATE email_outbox SET status='failed', failed_at=created_at")
        .execute(&mut *conn)
        .await
        .unwrap();
    orders::mark_picked_up(&mut conn, &shop.clock, order, domain::StaffUserId::new(1))
        .await
        .unwrap();
    jobs::order_emails::refresh_confirmation(
        &mut conn,
        &shop.clock,
        &mail,
        order,
        orders::PaymentMode::OnAccount,
    )
    .await
    .unwrap();
    assert!(outbox(&pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_recovery_follows_the_pickup_window_for_early_bookings(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let order = on_account(&mut conn, &shop, "factuur@dehoek.example").await;
    let mail = emails();
    sqlx::query(r#"UPDATE "order" SET created_at=created_at - interval '45 days' WHERE id=$1"#)
        .bind(order.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let report = jobs::operations::overview(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert_eq!(report.missing, [order]);
    assert!(
        jobs::operations::retry(&mut conn, &shop.clock, &mail, order, Actor::System("test"))
            .await
            .unwrap()
    );
    sqlx::query("UPDATE email_outbox SET status='failed', failed_at=created_at")
        .execute(&mut *conn)
        .await
        .unwrap();
    shop.clock.set(ts("2026-10-31T11:00:00Z"));
    jobs::order_emails::refresh_confirmation(
        &mut conn,
        &shop.clock,
        &mail,
        order,
        orders::PaymentMode::OnAccount,
    )
    .await
    .unwrap();
    assert!(outbox(&pool).await.is_empty());
    assert!(
        !jobs::operations::retry(&mut conn, &shop.clock, &mail, order, Actor::System("test"))
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_order_on_account_is_confirmed_to_the_contact_with_a_copy_to_invoicing(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let order = on_account(&mut conn, &shop, "factuur@dehoek.example").await;
    let first = enqueue_on_account_confirmation(&mut conn, &shop.clock, &emails(), order)
        .await
        .unwrap();
    let again = enqueue_on_account_confirmation(&mut conn, &shop.clock, &emails(), order)
        .await
        .unwrap();
    assert!(first.is_some());
    assert_eq!(again, None, "one confirmation per order");
    let queued = outbox(&pool).await;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].kind, "order_confirmation");
    assert_eq!(queued[0].to_address, "inkoop@dehoek.example");
    assert_eq!(
        queued[0].dedupe_key.as_deref(),
        Some(confirmation_key(order).as_str())
    );
    assert!(
        queued[0].text_body.contains("op rekening"),
        "{}",
        queued[0].text_body
    );
    assert!(queued[0].text_body.contains("2 × Desem"));
    assert_eq!(cc(&pool).await, [Some("factuur@dehoek.example".to_owned())]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_copy_when_the_invoice_address_is_the_contact(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let order = on_account(&mut conn, &shop, "inkoop@dehoek.example").await;
    enqueue_on_account_confirmation(&mut conn, &shop.clock, &emails(), order)
        .await
        .unwrap();
    assert_eq!(cc(&pool).await, [None]);
}
