use std::net::IpAddr;

use domain::Clock as _;
use domain::{OrderId, StaffUserId};
use jiff::SignedDuration;
use orders::audit::Actor;
use orders::limits::{MAX_HOLDS_PER_CLIENT, MAX_HOLDS_PER_EMAIL, SHOP_MAX_QTY};
use orders::privacy::{self, Erase};
use orders::{
    CancelReason, CartError, CustomerInput, Error, HOLD, InShop, Order, OrderStatus, OrderedBy,
    PaymentReceived, cancel_pending, checkout, checkout_in_shop, checkout_on_account, mark_paid,
    release_expired_holds,
};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};
use testkit::FakeClock;

use crate::common::{
    BREAD, COOKIES, OpenDay, cart, guest, on_range, open_day, product, saturday, wednesday,
};

fn ip(n: u8) -> IpAddr {
    IpAddr::from([192, 0, 2, n])
}

async fn bread_shop(conn: &mut PgConnection, clock: &FakeClock) -> (OpenDay, domain::ProductId) {
    let shop = open_day(conn, clock, &saturday()).await;
    let bread = product(conn, &BREAD).await;
    on_range(conn, &shop, bread, None).await;
    (shop, bread)
}

async fn order(
    conn: &mut PgConnection,
    clock: &FakeClock,
    (shop, bread): &(OpenDay, domain::ProductId),
    email: &str,
    client: IpAddr,
) -> Result<Order, Error> {
    checkout_in_shop(
        conn,
        clock,
        &cart(shop, &[(*bread, 1, None)]),
        &guest(email),
        shop.slot,
        InShop {
            replaces: None,
            client: client,
            note: None,
        },
    )
    .await
}

async fn pay(conn: &mut PgConnection, clock: &FakeClock, order: &Order) {
    let received = PaymentReceived {
        reference: format!("tr_{}", order.id.get()),
        amount: order.total,
    };
    mark_paid(conn, clock, order.id, &received).await.unwrap();
}

async fn orders_placed(conn: &mut PgConnection) -> i64 {
    sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(conn)
        .await
        .unwrap()
}

async fn addresses_kept(conn: &mut PgConnection) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM order_hold_client")
        .fetch_one(conn)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_thirteenth_piece_on_a_shop_line_is_refused(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let (shop, bread) = bread_shop(&mut conn, &clock).await;
    assert_eq!(SHOP_MAX_QTY, 12);
    let too_many = checkout_in_shop(
        &mut conn,
        &clock,
        &cart(&shop, &[(bread, SHOP_MAX_QTY + 1, None)]),
        &guest("klant@example.org"),
        shop.slot,
        InShop {
            replaces: None,
            client: ip(1),
            note: None,
        },
    )
    .await;
    assert!(
        matches!(too_many, Err(Error::Cart(CartError::TooMany(p))) if p == bread),
        "{too_many:?}"
    );
    assert_eq!(orders_placed(&mut conn).await, 0);

    let full = checkout_in_shop(
        &mut conn,
        &clock,
        &cart(&shop, &[(bread, SHOP_MAX_QTY, None)]),
        &guest("klant@example.org"),
        shop.slot,
        InShop {
            replaces: None,
            client: ip(1),
            note: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(full.lines[0].qty, 12);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_third_unpaid_order_from_one_email_is_refused_and_a_paid_one_does_not_count(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    assert_eq!(MAX_HOLDS_PER_EMAIL, 2);
    let first = order(&mut conn, &clock, &shop, "klant@example.org", ip(1))
        .await
        .unwrap();
    let second = order(&mut conn, &clock, &shop, "Klant@Example.org", ip(2))
        .await
        .unwrap();
    let third = order(&mut conn, &clock, &shop, "klant@example.org", ip(3)).await;
    assert!(matches!(third, Err(Error::TooManyHolds)), "{third:?}");
    assert_eq!(orders_placed(&mut conn).await, 2);
    assert_eq!(addresses_kept(&mut conn).await, 2);
    order(&mut conn, &clock, &shop, "ander@example.org", ip(3))
        .await
        .expect("another email is not held back");

    pay(&mut conn, &clock, &first).await;
    let third = order(&mut conn, &clock, &shop, "klant@example.org", ip(4))
        .await
        .expect("a paid order does not count");
    assert_eq!(
        third.number.seq, 4,
        "a refused checkout uses no order number"
    );
    assert!(matches!(
        order(&mut conn, &clock, &shop, "klant@example.org", ip(5)).await,
        Err(Error::TooManyHolds)
    ));

    assert!(
        cancel_pending(&mut conn, &clock, second.id, CancelReason::Customer)
            .await
            .unwrap()
    );
    order(&mut conn, &clock, &shop, "klant@example.org", ip(5))
        .await
        .expect("a cancelled order does not count");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_fifth_unpaid_order_from_one_client_address_is_refused(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    assert_eq!(MAX_HOLDS_PER_CLIENT, 4);
    let mut held = Vec::new();
    for n in 1..=4 {
        let email = format!("klant{n}@example.org");
        held.push(
            order(&mut conn, &clock, &shop, &email, ip(1))
                .await
                .unwrap(),
        );
    }
    let fifth = order(&mut conn, &clock, &shop, "klant5@example.org", ip(1)).await;
    assert!(matches!(fifth, Err(Error::TooManyHolds)), "{fifth:?}");
    order(&mut conn, &clock, &shop, "klant5@example.org", ip(2))
        .await
        .expect("another address is not held back");

    pay(&mut conn, &clock, &held[0]).await;
    order(&mut conn, &clock, &shop, "klant6@example.org", ip(1))
        .await
        .expect("a paid order does not count");
    assert!(matches!(
        order(&mut conn, &clock, &shop, "klant7@example.org", ip(1)).await,
        Err(Error::TooManyHolds)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn expired_holds_stop_counting(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    for n in 1..=2 {
        order(&mut conn, &clock, &shop, "klant@example.org", ip(n))
            .await
            .unwrap();
    }
    for n in 1..=4 {
        let email = format!("buur{n}@example.org");
        order(&mut conn, &clock, &shop, &email, ip(9))
            .await
            .unwrap();
    }

    clock.advance(HOLD - SignedDuration::from_secs(1));
    assert!(matches!(
        order(&mut conn, &clock, &shop, "klant@example.org", ip(3)).await,
        Err(Error::TooManyHolds)
    ));
    assert!(matches!(
        order(&mut conn, &clock, &shop, "buur5@example.org", ip(9)).await,
        Err(Error::TooManyHolds)
    ));

    clock.advance(SignedDuration::from_secs(1));
    order(&mut conn, &clock, &shop, "klant@example.org", ip(3))
        .await
        .expect("holds that ran out do not count for the email");
    order(&mut conn, &clock, &shop, "buur5@example.org", ip(9))
        .await
        .expect("holds that ran out do not count for the address");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_client_address_is_kept_only_while_the_hold_runs(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    let paid = order(&mut conn, &clock, &shop, "a@example.org", ip(1))
        .await
        .unwrap();
    let cancelled = order(&mut conn, &clock, &shop, "b@example.org", ip(2))
        .await
        .unwrap();
    let expiring = order(&mut conn, &clock, &shop, "c@example.org", ip(3))
        .await
        .unwrap();
    let stored: Vec<(i64, String)> =
        sqlx::query_as("SELECT order_id, client FROM order_hold_client ORDER BY order_id")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    assert_eq!(
        stored,
        [
            (paid.id.get(), "192.0.2.1".to_owned()),
            (cancelled.id.get(), "192.0.2.2".to_owned()),
            (expiring.id.get(), "192.0.2.3".to_owned()),
        ]
    );

    pay(&mut conn, &clock, &paid).await;
    cancel_pending(&mut conn, &clock, cancelled.id, CancelReason::Customer)
        .await
        .unwrap();
    assert!(
        release_expired_holds(&mut conn, &clock)
            .await
            .unwrap()
            .is_empty()
    );
    let left: Vec<i64> = sqlx::query_scalar("SELECT order_id FROM order_hold_client")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert_eq!(left, [expiring.id.get()]);

    clock.advance(HOLD);
    assert_eq!(
        release_expired_holds(&mut conn, &clock).await.unwrap(),
        [expiring.id]
    );
    assert_eq!(addresses_kept(&mut conn).await, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_client_address_is_in_the_export_and_goes_when_the_customer_is_erased(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    let held = order(&mut conn, &clock, &shop, "a@example.org", ip(7))
        .await
        .unwrap();
    order(&mut conn, &clock, &shop, "b@example.org", ip(8))
        .await
        .unwrap();
    let data = privacy::export(&mut conn, held.customer_id).await.unwrap();
    assert_eq!(data.orders[0].client_address.as_deref(), Some("192.0.2.7"));

    cancel_pending(&mut conn, &clock, held.id, CancelReason::Customer)
        .await
        .unwrap();
    let erased = privacy::erase(
        &mut conn,
        held.customer_id,
        Actor::Customer(held.customer_id),
        clock.now(),
    )
    .await
    .unwrap();
    assert!(matches!(erased, Erase::Erased { .. }), "{erased:?}");
    let left: Vec<String> = sqlx::query_scalar("SELECT client FROM order_hold_client")
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert_eq!(left, ["192.0.2.8"]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn replacing_an_unpaid_order_does_not_count_it(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    let mut last = OrderId::new(0);
    for _ in 0..4 {
        last = order(&mut conn, &clock, &shop, "klant@example.org", ip(1))
            .await
            .map_or(last, |order| order.id);
    }
    assert_eq!(orders_placed(&mut conn).await, 2);
    let replacement = checkout_in_shop(
        &mut conn,
        &clock,
        &cart(&shop.0, &[(shop.1, 2, None)]),
        &guest("klant@example.org"),
        shop.0.slot,
        InShop {
            replaces: Some(last),
            client: ip(1),
            note: None,
        },
    )
    .await
    .expect("the replaced order is cancelled first");
    assert_eq!(replacement.status, OrderStatus::PendingPayment);
    assert_eq!(
        orders::order::get(&mut conn, last).await.unwrap().status,
        OrderStatus::Cancelled
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_orders_keep_the_old_limits(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = bread_shop(&mut conn, &clock).await;
    let (day, bread) = &shop;
    let company = CustomerInput {
        email: "inkoop@dehoek.example".to_owned(),
        name: "Café De Hoek".to_owned(),
        phone: None,
        marketing_opt_in: false,
    };
    sqlx::query(
        "WITH c AS (INSERT INTO customer (email, name, created_at)
            VALUES ('inkoop@dehoek.example', 'Inkoop', '2026-10-01T10:00:00Z') RETURNING id)
        INSERT INTO business_account (customer_id, company_name, kvk, invoice_address,
            invoice_email, on_account_allowed)
        SELECT id, 'Café De Hoek', '12345678', 'Dorpsstraat 1', 'factuur@dehoek.example', true
        FROM c",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let staff = StaffUserId::new(3);
    for _ in 0..3 {
        let placed = checkout_on_account(
            &mut conn,
            &clock,
            &cart(day, &[(*bread, orders::cart::MAX_QTY, None)]),
            &company,
            day.slot,
            staff,
        )
        .await
        .unwrap();
        assert_eq!(placed.lines[0].qty, 100);
    }
    for _ in 0..3 {
        checkout(
            &mut conn,
            &clock,
            &cart(day, &[(*bread, SHOP_MAX_QTY + 1, None)]),
            &company,
            day.slot,
            OrderedBy::Staff(staff),
        )
        .await
        .expect("staff orders are not capped");
    }
    assert_eq!(addresses_kept(&mut conn).await, 0);
    assert!(
        matches!(
            order(&mut conn, &clock, &shop, "inkoop@dehoek.example", ip(1)).await,
            Err(Error::TooManyHolds)
        ),
        "unpaid staff orders for the email still count in the shop"
    );
}

/// The two checkouts share no bake day, product or pickup slot, so only the customer row
/// and the order number keep them apart.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_checkouts_at_once_cannot_both_take_the_last_allowed_hold(pool: PgPool) {
    let clock = wednesday();
    let mut conn = pool.acquire().await.unwrap();
    let this_week = bread_shop(&mut conn, &clock).await;
    let mut later = saturday();
    later.date = "2026-11-07".parse().unwrap();
    let next_week = open_day(&mut conn, &clock, &later).await;
    let cookies = product(&mut conn, &COOKIES).await;
    on_range(&mut conn, &next_week, cookies, None).await;
    let next_week = (next_week, cookies);
    assert_ne!(this_week.0.slot, next_week.0.slot);
    order(&mut conn, &clock, &this_week, "klant@example.org", ip(1))
        .await
        .unwrap();
    for n in 1..=3 {
        let email = format!("buur{n}@example.org");
        order(&mut conn, &clock, &this_week, &email, ip(9))
            .await
            .unwrap();
    }

    let mut one = pool.acquire().await.unwrap();
    let mut two = pool.acquire().await.unwrap();
    for _ in 0..2 {
        let (a, b) = tokio::join!(
            order(&mut one, &clock, &this_week, "klant@example.org", ip(2)),
            order(&mut two, &clock, &next_week, "klant@example.org", ip(3)),
        );
        let refused = [&a, &b]
            .iter()
            .filter(|r| matches!(r, Err(Error::TooManyHolds)))
            .count();
        assert_eq!((refused, a.is_ok() ^ b.is_ok()), (1, true), "{a:?} {b:?}");
        let placed = a.or(b).unwrap();
        cancel_pending(&mut conn, &clock, placed.id, CancelReason::Customer)
            .await
            .unwrap();

        let (a, b) = tokio::join!(
            order(&mut one, &clock, &this_week, "buur4@example.org", ip(9)),
            order(&mut two, &clock, &next_week, "buur5@example.org", ip(9)),
        );
        let refused = [&a, &b]
            .iter()
            .filter(|r| matches!(r, Err(Error::TooManyHolds)))
            .count();
        assert_eq!((refused, a.is_ok() ^ b.is_ok()), (1, true), "{a:?} {b:?}");
        let placed = a.or(b).unwrap();
        cancel_pending(&mut conn, &clock, placed.id, CancelReason::Customer)
            .await
            .unwrap();
    }
}
