//! F12: the cleanup blanks online orders that were never paid 30 days after their hold
//! ran out, erases customers who have nothing else, and deletes drop-alert sign-ups nobody
//! confirmed (ADR 0031).
#![forbid(unsafe_code)]

use bakedays::{NewBakeDay, Schedule, days};
use db::audit::Actor;
use domain::retention::{UNCONFIRMED, UNPAID_ORDER};
use domain::{BakeDayId, Clock, OrderId, PickupLocationId, ProductId};
use jiff::{SignedDuration, Timestamp};
use jobs::CleanupReport;
use jobs::cleanup::tick;
use orders::{Cart, CustomerInput, OrderStatus, OrderedBy, PaidOutcome, PaymentReceived};
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;

const ORDERED: &str = "2026-10-20T10:00:00Z";
const DAY: SignedDuration = SignedDuration::from_hours(24);

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

async fn bread(conn: &mut PgConnection) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker') RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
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

/// A draft drop; [`Shop::new`] opens it once its bread is on the range.
async fn draft_drop(conn: &mut PgConnection) -> BakeDayId {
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
    day.id
}

struct Shop {
    clock: FakeClock,
    day: BakeDayId,
    product: ProductId,
    payments: u32,
}

impl Shop {
    async fn new(conn: &mut PgConnection) -> Self {
        let clock = FakeClock::new(ts(ORDERED));
        let day = draft_drop(conn).await;
        let product = bread(conn).await;
        bakedays::range::set_product(
            conn,
            day,
            &bakedays::BakeDayProduct {
                product_id: product,
                max_qty: None,
            },
        )
        .await
        .unwrap();
        days::open(conn, &clock, day, Actor::System("test"))
            .await
            .unwrap();
        Self {
            clock,
            day,
            product,
            payments: 0,
        }
    }

    async fn order(&self, conn: &mut PgConnection, email: &str) -> OrderId {
        let slot = days::list_slots(conn, self.day).await.unwrap()[0].id;
        let mut cart = Cart::new(self.day);
        cart.set(self.product, 1, None).unwrap();
        orders::checkout(
            conn,
            &self.clock,
            &cart,
            &CustomerInput {
                email: email.to_owned(),
                name: "Test Klant".to_owned(),
                phone: Some("0612345678".to_owned()),
                marketing_opt_in: true,
            },
            slot,
            OrderedBy::Guest,
        )
        .await
        .unwrap()
        .id
    }

    async fn pay(&mut self, conn: &mut PgConnection, order: OrderId) -> PaidOutcome {
        self.payments += 1;
        let total = orders::order::get(conn, order).await.unwrap().total;
        orders::mark_paid(
            conn,
            &self.clock,
            order,
            &PaymentReceived {
                reference: format!("tr_{}", self.payments),
                amount: total,
            },
        )
        .await
        .unwrap()
    }
}

async fn email_of(pool: &PgPool, order: OrderId) -> String {
    sqlx::query_scalar(
        r#"SELECT c.email FROM customer c JOIN "order" o ON o.customer_id = c.id
        WHERE o.id = $1"#,
    )
    .bind(order.get())
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn token_of(pool: &PgPool, order: OrderId) -> String {
    sqlx::query_scalar(r#"SELECT status_token::text FROM "order" WHERE id = $1"#)
        .bind(order.get())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn audit(pool: &PgPool) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT entity, action, actor FROM audit_log
        WHERE actor = 'system:retention' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unpaid_orders_lose_their_name_30_days_after_their_hold_and_paid_ones_never(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let mut shop = Shop::new(&mut conn).await;
    let only_unpaid = shop.order(&mut conn, "alleen-open@example.org").await;
    let paid = shop.order(&mut conn, "betaald@example.org").await;
    assert!(matches!(
        shop.pay(&mut conn, paid).await,
        PaidOutcome::Paid { .. }
    ));
    let also_unpaid = shop.order(&mut conn, "betaald@example.org").await;
    let late = shop.order(&mut conn, "te-laat@example.org").await;
    let on_account = shop.order(&mut conn, "rekening@example.org").await;
    let held = shop.order(&mut conn, "wacht@example.org").await;

    shop.clock.advance(orders::HOLD);
    let released = orders::release_expired_holds(&mut conn, &shop.clock)
        .await
        .unwrap();
    assert_eq!(released.len(), 5);
    assert!(matches!(
        shop.pay(&mut conn, late).await,
        PaidOutcome::RefundDue { .. }
    ));
    sqlx::query(r#"UPDATE "order" SET payment_mode = 'on_account' WHERE id = $1"#)
        .bind(on_account.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let hold_ran_out = shop.clock.now();

    shop.clock.set(hold_ran_out + UNPAID_ORDER - DAY);
    assert_eq!(
        tick(&mut conn, &shop.clock).await.unwrap(),
        CleanupReport::default(),
        "one day before the period ends nothing changes"
    );

    shop.clock.set(hold_ran_out + UNPAID_ORDER + DAY);
    sqlx::query(
        r#"UPDATE "order" SET status = 'pending_payment', cancel_reason = NULL,
            hold_expires_at = $2::timestamptz WHERE id = $1"#,
    )
    .bind(held.get())
    .bind((shop.clock.now() + SignedDuration::from_mins(10)).to_string())
    .execute(&mut *conn)
    .await
    .unwrap();
    let token = token_of(&pool, also_unpaid).await;
    assert_eq!(
        tick(&mut conn, &shop.clock).await.unwrap(),
        CleanupReport {
            unpaid_customers: 1,
            unpaid_orders: 1,
            ..CleanupReport::default()
        }
    );

    let erased = orders::order::get(&mut conn, only_unpaid).await.unwrap();
    assert!(erased.customer_erased);
    assert_eq!(erased.customer_name, "-");
    assert_eq!(erased.customer_phone, None);
    assert!(!erased.marketing_opt_in);
    assert_eq!(
        email_of(&pool, only_unpaid).await,
        format!("erased-{}@erased.invalid", erased.customer_id.get())
    );

    let blanked = orders::order::get(&mut conn, also_unpaid).await.unwrap();
    assert!(!blanked.customer_erased, "the customer also paid an order");
    assert_eq!(blanked.customer_name, "-");
    assert_eq!(blanked.customer_phone, None);
    assert!(!blanked.marketing_opt_in);
    assert_eq!(email_of(&pool, also_unpaid).await, "betaald@example.org");

    for kept in [paid, late, on_account, held] {
        let order = orders::order::get(&mut conn, kept).await.unwrap();
        assert_eq!(order.customer_name, "Test Klant", "{kept:?}");
        assert_eq!(order.customer_phone.as_deref(), Some("0612345678"));
        assert!(!order.customer_erased);
        orders::details(&mut conn, kept).await.unwrap();
    }
    assert_eq!(
        orders::order::get(&mut conn, paid).await.unwrap().status,
        OrderStatus::Paid
    );
    assert!(
        orders::contact_of_order(&mut conn, also_unpaid)
            .await
            .unwrap()
            .is_none(),
        "a blanked order no longer fills in the next checkout"
    );
    orders::details(&mut conn, only_unpaid).await.unwrap();
    orders::details(&mut conn, also_unpaid).await.unwrap();

    assert_eq!(
        audit(&pool).await,
        [
            (
                "customer".to_owned(),
                "erased".to_owned(),
                "system:retention".to_owned()
            ),
            (
                "order".to_owned(),
                "unpaid_blanked".to_owned(),
                "system:retention".to_owned()
            ),
        ]
    );
    assert_ne!(
        token_of(&pool, also_unpaid).await,
        token,
        "old status links stop working"
    );

    assert_eq!(
        tick(&mut conn, &shop.clock).await.unwrap(),
        CleanupReport::default(),
        "a second run changes nothing"
    );
    assert_eq!(audit(&pool).await.len(), 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_signed_in_or_subscribed_customer_or_one_with_a_link_keeps_their_address(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = Shop::new(&mut conn).await;
    let signed_in = shop.order(&mut conn, "ingelogd@example.org").await;
    let subscribed = shop.order(&mut conn, "lezer@example.org").await;
    let waitlisted = shop.order(&mut conn, "brood@example.org").await;
    let consenting = shop.order(&mut conn, "toestemming@example.org").await;
    let waiting = shop.order(&mut conn, "link@example.org").await;
    shop.clock.advance(orders::HOLD);
    orders::release_expired_holds(&mut conn, &shop.clock)
        .await
        .unwrap();
    shop.clock.advance(UNPAID_ORDER + DAY);
    sqlx::query(
        r#"INSERT INTO customer_login (customer_id, created_at, last_seen_at)
        SELECT customer_id, $2::timestamptz, $2::timestamptz FROM "order" WHERE id = $1"#,
    )
    .bind(signed_in.get())
    .bind(shop.clock.now().to_string())
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO waitlist (bake_day_id, product_id, email, created_at, confirmed_at, leave_hash)
        VALUES ($1, $2, 'Brood@example.org', $3::timestamptz, $3::timestamptz, sha256('leave'))",
    )
    .bind(shop.day.get())
    .bind(shop.product.get())
    .bind(shop.clock.now().to_string())
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO subscriber (email, confirmed_at, created_at)
        VALUES ('Lezer@example.org', now(), now())",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        r#"UPDATE customer SET marketing_consent = true
        WHERE id = (SELECT customer_id FROM "order" WHERE id = $1)"#,
    )
    .bind(consenting.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO customer_login_link (token_hash, customer_id, created_at, expires_at)
        SELECT sha256('k'), customer_id, $2::timestamptz, $2::timestamptz + interval '10 minutes'
        FROM "order" WHERE id = $1"#,
    )
    .bind(waiting.get())
    .bind(shop.clock.now().to_string())
    .execute(&mut *conn)
    .await
    .unwrap();

    assert_eq!(
        tick(&mut conn, &shop.clock).await.unwrap(),
        CleanupReport {
            unpaid_customers: 1,
            unpaid_orders: 4,
            ..CleanupReport::default()
        }
    );
    assert!(
        orders::order::get(&mut conn, consenting)
            .await
            .unwrap()
            .customer_erased,
        "the consent flag alone keeps nothing: the subscription decides"
    );
    for order in [signed_in, subscribed, waiting, waitlisted] {
        let order = orders::order::get(&mut conn, order).await.unwrap();
        assert!(!order.customer_erased);
        assert_eq!(order.customer_name, "-");
    }
    assert_eq!(email_of(&pool, subscribed).await, "lezer@example.org");
    let email: String = sqlx::query_scalar("SELECT email FROM waitlist")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(email, "Brood@example.org");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unconfirmed_sign_ups_go_when_their_link_runs_out(pool: PgPool) {
    let clock = FakeClock::new(ts("2026-11-24T10:00:00Z"));
    let sent = clock.now() - UNCONFIRMED;
    sqlx::query(
        "INSERT INTO subscriber (email, confirmed_at, unsubscribed_at, confirm_token_hash,
            confirm_expires_at, confirm_sent_at, created_at)
        VALUES
            ('verlopen@example.org', NULL, NULL, sha256('a'), $1::timestamptz, $2::timestamptz, $2::timestamptz),
            ('nog-geldig@example.org', NULL, NULL, sha256('b'), $1::timestamptz + interval '1 day',
                $2::timestamptz + interval '1 day', $2::timestamptz + interval '1 day'),
            ('ingetrokken@example.org', NULL, NULL, NULL, NULL, NULL, $2::timestamptz),
            ('bevestigd@example.org', $2::timestamptz, NULL, NULL, NULL, NULL, $2::timestamptz),
            ('afgemeld@example.org', $2::timestamptz, $1::timestamptz, NULL, NULL, NULL, $2::timestamptz),
            ('opnieuw@example.org', $2::timestamptz, $2::timestamptz, sha256('c'), $1::timestamptz,
                $2::timestamptz, $2::timestamptz)",
    )
    .bind((sent + UNCONFIRMED).to_string())
    .bind(sent.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let mut conn = pool.acquire().await.unwrap();
    clock.set(clock.now() - DAY);
    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        CleanupReport {
            subscribers: 1,
            ..CleanupReport::default()
        },
        "a sign-up without a link (withdrawn) goes at once"
    );
    clock.set(clock.now() + DAY);
    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        CleanupReport {
            subscribers: 1,
            ..CleanupReport::default()
        }
    );
    let left: Vec<String> = sqlx::query_scalar("SELECT email FROM subscriber ORDER BY email")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        left,
        [
            "afgemeld@example.org",
            "bevestigd@example.org",
            "nog-geldig@example.org",
            "opnieuw@example.org"
        ]
    );
    assert_eq!(
        tick(&mut conn, &clock).await.unwrap(),
        CleanupReport::default()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn failed_attempts_do_not_count_but_an_authorised_payment_does(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let shop = Shop::new(&mut conn).await;
    let failed = shop.order(&mut conn, "mislukt@example.org").await;
    let authorised = shop.order(&mut conn, "onderweg@example.org").await;
    shop.clock.advance(orders::HOLD);
    orders::release_expired_holds(&mut conn, &shop.clock)
        .await
        .unwrap();
    for (order, status, id) in [
        (failed, "failed", "tr_f"),
        (authorised, "authorized", "tr_a"),
    ] {
        sqlx::query(
            "INSERT INTO payment (order_id, provider_payment_id, amount_cents, status, received_at)
            VALUES ($1, $2, 450, $3, now())",
        )
        .bind(order.get())
        .bind(id)
        .bind(status)
        .execute(&mut *conn)
        .await
        .unwrap();
    }
    shop.clock.advance(UNPAID_ORDER + DAY);
    assert_eq!(
        tick(&mut conn, &shop.clock).await.unwrap(),
        CleanupReport {
            unpaid_customers: 1,
            ..CleanupReport::default()
        }
    );
    assert!(
        orders::order::get(&mut conn, failed)
            .await
            .unwrap()
            .customer_erased
    );
    let kept = orders::order::get(&mut conn, authorised).await.unwrap();
    assert_eq!(kept.customer_name, "Test Klant");
    assert!(!kept.customer_erased);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn blanking_stops_at_its_limit_and_goes_on_next_time(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let mut shop = Shop::new(&mut conn).await;
    let paid = shop.order(&mut conn, "vaste-klant@example.org").await;
    assert!(matches!(
        shop.pay(&mut conn, paid).await,
        PaidOutcome::Paid { .. }
    ));
    for _ in 0..3 {
        shop.order(&mut conn, "vaste-klant@example.org").await;
    }
    shop.clock.advance(orders::HOLD);
    orders::release_expired_holds(&mut conn, &shop.clock)
        .await
        .unwrap();
    let now = shop.clock.now() + UNPAID_ORDER;
    let cutoff = now - UNPAID_ORDER;
    for expected in [2, 1, 0] {
        assert_eq!(
            orders::retention::blank_unpaid_orders(&mut conn, cutoff, now, 2)
                .await
                .unwrap(),
            expected
        );
    }
}
