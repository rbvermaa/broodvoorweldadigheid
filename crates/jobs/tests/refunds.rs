//! Refunds that were asked for but never sent are sent by the tick (F2, F6, ADR 0028).
#![forbid(unsafe_code)]

use std::sync::Arc;

use bakedays::{NewBakeDay, Schedule, days};
use db::audit::Actor;
use domain::{
    BakeDayId, Clock, Money, NewPayment, OrderId, PaymentId, PaymentProvider, PickupLocationId,
    ProductId, ProviderPaymentId, RefundId, StaffUserId,
};
use i18n::Translator;
use jiff::{SignedDuration, Timestamp};
use jobs::OrderEmails;
use orders::{Cart, CustomerInput, OrderedBy, PaidOutcome, PaymentReceived, RefundState};
use sqlx::{Acquire, PgConnection, PgPool};
use testkit::{FakeClock, FakePaymentProvider};

const OWNER: StaffUserId = StaffUserId::new(1);

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn emails() -> OrderEmails {
    OrderEmails::new(
        Arc::new(Translator::dutch().unwrap()),
        "https://shop.example.org",
    )
}

fn mail(mollie: &Arc<FakePaymentProvider>) -> jobs::Mail {
    jobs::Mail {
        sender: None,
        i18n: Arc::new(Translator::dutch().unwrap()),
        links: notify::subscribers::Links::new("https://shop.example.org"),
        orders: Arc::new(emails()),
        payments: Arc::clone(mollie) as Arc<dyn PaymentProvider>,
    }
}

struct Shop {
    clock: FakeClock,
    cart: Cart,
    slot: domain::PickupSlotId,
    day: BakeDayId,
}

/// An open Saturday with one bread on the range, on the Wednesday before.
async fn shop(conn: &mut PgConnection) -> Shop {
    sqlx::query("UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let day = days::create(
        conn,
        &NewBakeDay {
            date: "2026-10-31".parse().unwrap(),
            location_id: PickupLocationId::new(1),
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap();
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
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-08-01T10:00:00Z')
         INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online, allergens_approved_by, allergens_approved_at)
         VALUES ('Desem', 450, 9, 800, 900, true, (SELECT id FROM baker), '2026-10-01T10:00:00Z') RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let product = ProductId::new(id);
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

/// An order of two loaves paid through the fake provider.
async fn paid(
    conn: &mut PgConnection,
    shop: &Shop,
    mollie: &FakePaymentProvider,
    email: &str,
) -> (OrderId, ProviderPaymentId) {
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
    let created = mollie
        .create_payment(&NewPayment {
            amount: order.total,
            description: format!("Bestelling {}", order.number),
            redirect_url: "https://shop.example.org/bestelling".into(),
            webhook_url: "https://shop.example.org/webhooks/mollie".into(),
            order: order.id,
            methods: Vec::new(),
            idempotency_key: None,
        })
        .await
        .unwrap();
    mollie.pay(&created.id);
    let outcome = orders::mark_paid(
        conn,
        &shop.clock,
        order.id,
        &PaymentReceived {
            reference: created.id.to_string(),
            amount: order.total,
        },
    )
    .await
    .unwrap();
    assert!(matches!(outcome, PaidOutcome::Paid { .. }), "{outcome:?}");
    (order.id, created.id)
}

/// What the sick-day page does up to its commit: cancel the day and queue one email per
/// order. The server stops before it sends a single refund.
async fn cancel_day_and_stop(conn: &mut PgConnection, shop: &Shop) {
    let mut tx = conn.begin().await.unwrap();
    let done = orders::cancel_day(&mut tx, &shop.clock, shop.day, "Ziek", OWNER)
        .await
        .unwrap();
    for (order, refund) in done.orders {
        jobs::order_emails::enqueue_sick_day(
            &mut tx,
            &shop.clock,
            &emails(),
            order,
            &done.message,
            refund,
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn states(conn: &mut PgConnection, orders: &[OrderId]) -> Vec<RefundState> {
    let mut all = Vec::new();
    for order in orders {
        for refund in orders::of_order(conn, *order).await.unwrap() {
            all.push(refund.state);
        }
    }
    all
}

async fn email_kinds(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT kind FROM email_outbox ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn refunds_of_a_sick_day_cut_short_by_a_restart_are_sent_by_the_tick(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let mollie = Arc::new(FakePaymentProvider::new());
    let (first, first_payment) = paid(&mut conn, &shop, &mollie, "een@example.org").await;
    let (second, second_payment) = paid(&mut conn, &shop, &mollie, "twee@example.org").await;
    cancel_day_and_stop(&mut conn, &shop).await;
    assert_eq!(
        states(&mut conn, &[first, second]).await,
        [RefundState::Requested, RefundState::Requested]
    );

    shop.clock.advance(SignedDuration::from_mins(15));
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();

    assert_eq!(
        states(&mut conn, &[first, second]).await,
        [RefundState::Done, RefundState::Done],
        "the tick sends what the stopped server did not"
    );
    assert_eq!(mollie.refunds(&first_payment), [Money::from_cents(900)]);
    assert_eq!(mollie.refunds(&second_payment), [Money::from_cents(900)]);
    assert!(
        orders::to_do(&mut conn, shop.clock.now())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        email_kinds(&pool).await,
        ["sick_day_cancelled", "sick_day_cancelled"]
    );

    shop.clock.advance(SignedDuration::from_mins(15));
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(mollie.refunds(&first_payment).len(), 1);
    assert_eq!(mollie.refunds(&second_payment).len(), 1);
    assert_eq!(email_kinds(&pool).await.len(), 2);
}

/// What the order page does up to its commit when staff cancel a paid order: cancel it and
/// queue the cancellation email. The server stops before it sends the refund.
async fn cancel_order_and_stop(conn: &mut PgConnection, shop: &Shop, order: OrderId) -> RefundId {
    let mut tx = conn.begin().await.unwrap();
    let cancelled = orders::cancel_paid(&mut tx, &shop.clock, order, OWNER)
        .await
        .unwrap();
    jobs::order_emails::enqueue_cancellation(
        &mut tx,
        &shop.clock,
        &emails(),
        order,
        cancelled.refunded(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    cancelled.refunds[0].id
}

async fn refund(conn: &mut PgConnection, order: OrderId) -> orders::Refund {
    let mut all = orders::of_order(conn, order).await.unwrap();
    assert_eq!(all.len(), 1);
    all.remove(0)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_just_asked_for_is_left_to_the_request_sending_it(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let mollie = Arc::new(FakePaymentProvider::new());
    let (order, payment) = paid(&mut conn, &shop, &mollie, "een@example.org").await;
    cancel_order_and_stop(&mut conn, &shop, order).await;

    shop.clock
        .advance(orders::RESUME_AFTER - SignedDuration::from_secs(1));
    let outcome = jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(outcome.refunds, jobs::RefundReport::default());
    assert!(mollie.refunds(&payment).is_empty());

    shop.clock.advance(SignedDuration::from_secs(1));
    let outcome = jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    let sent = refund(&mut conn, order).await;
    assert_eq!(outcome.refunds.done, [sent.id]);
    assert_eq!(sent.state, RefundState::Done);
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(900)]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_temporary_error_is_retried_with_growing_waits_until_it_works(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let mollie = Arc::new(FakePaymentProvider::new());
    let (order, payment) = paid(&mut conn, &shop, &mollie, "een@example.org").await;
    let id = cancel_order_and_stop(&mut conn, &shop, order).await;

    mollie.set_down(true);
    shop.clock.advance(orders::RESUME_AFTER);
    let outcome = jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(outcome.refunds.failed, [id]);
    let failed = refund(&mut conn, order).await;
    assert_eq!(failed.state, RefundState::Failed);
    assert_eq!(failed.attempts, 1);
    assert_eq!(
        failed.retry_at,
        Some(shop.clock.now() + SignedDuration::from_mins(1))
    );
    assert!(
        orders::to_do(&mut conn, shop.clock.now())
            .await
            .unwrap()
            .is_empty(),
        "a refund waiting for its retry needs no person yet"
    );

    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(refund(&mut conn, order).await.attempts, 1, "not due yet");
    shop.clock.advance(SignedDuration::from_mins(1));
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    let again = refund(&mut conn, order).await;
    assert_eq!(again.attempts, 2);
    assert_eq!(
        again.retry_at,
        Some(shop.clock.now() + SignedDuration::from_mins(5))
    );

    mollie.set_down(false);
    shop.clock.advance(SignedDuration::from_mins(5));
    let outcome = jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(outcome.refunds.done, [id]);
    let done = refund(&mut conn, order).await;
    assert_eq!(done.state, RefundState::Done);
    assert_eq!(done.attempts, 3);
    assert_eq!(done.retry_at, None);
    assert_eq!(done.last_error, None);
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(900)]);
    assert_eq!(email_kinds(&pool).await, ["order_cancelled"]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_out_of_retries_waits_for_a_person(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let mollie = Arc::new(FakePaymentProvider::new());
    let (order, payment) = paid(&mut conn, &shop, &mollie, "een@example.org").await;
    cancel_order_and_stop(&mut conn, &shop, order).await;

    mollie.set_down(true);
    shop.clock.advance(orders::RESUME_AFTER);
    for wait in orders::RETRY_AFTER {
        jobs::work(&pool, &shop.clock, &mail(&mollie))
            .await
            .unwrap();
        assert_eq!(
            refund(&mut conn, order).await.retry_at,
            Some(shop.clock.now() + wait)
        );
        shop.clock.advance(wait);
    }
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    shop.clock.advance(SignedDuration::from_hours(2));
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    let failed = refund(&mut conn, order).await;
    assert_eq!(failed.state, RefundState::Failed);
    assert_eq!(
        failed.attempts,
        i32::try_from(orders::RETRY_AFTER.len()).unwrap() + 1
    );
    assert_eq!(failed.retry_at, None);
    let listed = orders::to_do(&mut conn, shop.clock.now()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].order_id, order);
    assert!(mollie.refunds(&payment).is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refused_refund_is_not_retried_and_stays_on_the_list(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let mollie = Arc::new(FakePaymentProvider::new());
    let (order, payment) = paid(&mut conn, &shop, &mollie, "een@example.org").await;
    cancel_order_and_stop(&mut conn, &shop, order).await;

    mollie.refuse_refunds(true);
    shop.clock.advance(orders::RESUME_AFTER);
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    let refused = refund(&mut conn, order).await;
    assert_eq!(refused.state, RefundState::Failed);
    assert_eq!(refused.retry_at, None);
    assert!(refused.last_error.as_deref().unwrap().contains("refused"));
    let listed = orders::to_do(&mut conn, shop.clock.now()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].refund.as_ref().unwrap().0, RefundState::Failed);

    mollie.refuse_refunds(false);
    shop.clock.advance(SignedDuration::from_hours(2));
    let outcome = jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(outcome.refunds, jobs::RefundReport::default());
    assert_eq!(refund(&mut conn, order).await.attempts, 1);
    assert!(mollie.refunds(&payment).is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_of_a_double_payment_sent_by_the_tick_mails_the_customer_once(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = shop(&mut conn).await;
    let mollie = Arc::new(FakePaymentProvider::new());
    let (order, _) = paid(&mut conn, &shop, &mollie, "een@example.org").await;
    let total: i64 = sqlx::query_scalar(r#"SELECT amount_cents FROM payment WHERE order_id = $1"#)
        .bind(order.get())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let twice = mollie
        .create_payment(&NewPayment {
            amount: Money::from_cents(total),
            description: "Bestelling".into(),
            redirect_url: "https://shop.example.org/bestelling".into(),
            webhook_url: "https://shop.example.org/webhooks/mollie".into(),
            order,
            methods: Vec::new(),
            idempotency_key: None,
        })
        .await
        .unwrap();
    mollie.pay(&twice.id);
    let outcome = orders::mark_paid(
        &mut conn,
        &shop.clock,
        order,
        &PaymentReceived {
            reference: twice.id.to_string(),
            amount: Money::from_cents(total),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(outcome, PaidOutcome::RefundDue { .. }),
        "{outcome:?}"
    );
    let surplus: i64 = sqlx::query_scalar("SELECT id FROM payment WHERE provider_payment_id = $1")
        .bind(twice.id.to_string())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let asked = orders::refund_due_payment(
        &mut conn,
        &shop.clock,
        order,
        PaymentId::new(surplus),
        OWNER,
    )
    .await
    .unwrap();

    shop.clock.advance(orders::RESUME_AFTER);
    let outcome = jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    assert_eq!(outcome.refunds.done, [asked.id]);
    assert_eq!(mollie.refunds(&twice.id), [Money::from_cents(total)]);
    assert_eq!(email_kinds(&pool).await, ["refund_done"]);

    shop.clock.advance(SignedDuration::from_hours(1));
    jobs::work(&pool, &shop.clock, &mail(&mollie))
        .await
        .unwrap();
    let again = orders::issue_with(
        &mut conn,
        mollie.as_ref(),
        &shop.clock,
        asked.id,
        "Terugbetaling",
        &jobs::order_emails::RefundDoneEmail {
            clock: &shop.clock,
            emails: &emails(),
        },
    )
    .await
    .unwrap();
    assert_eq!(again.state, RefundState::Done);
    assert_eq!(mollie.refunds(&twice.id).len(), 1);
    assert_eq!(email_kinds(&pool).await, ["refund_done"]);
}
