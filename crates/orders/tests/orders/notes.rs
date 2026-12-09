use std::net::{IpAddr, Ipv4Addr};

use domain::{Clock, OrderNote, ProductId};
use jiff::SignedDuration;
use orders::audit::Actor;
use orders::privacy;
use orders::{
    Error, HOLD, InShop, Order, OrderStatus, PaidOutcome, PaymentReceived, checkout_in_shop,
    mark_paid, release_expired_holds, same_as_order,
};
use sqlx::PgConnection;
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use testkit::FakeClock;

use crate::common::{
    BREAD, COOKIES, OpenDay, cart, guest, on_range, open_day, product, saturday, wednesday,
};

const CLIENT: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));

fn note(text: &str) -> OrderNote {
    OrderNote::parse(text).unwrap().unwrap()
}

async fn make_sliceable(conn: &mut PgConnection, product: ProductId) {
    sqlx::query("UPDATE product SET sliceable = true WHERE id = $1")
        .bind(product.get())
        .execute(conn)
        .await
        .unwrap();
}

async fn place(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &OpenDay,
    lines: &[(ProductId, u32, bool)],
    note: Option<&OrderNote>,
) -> Result<Order, Error> {
    let mut wish = cart(
        shop,
        &lines
            .iter()
            .map(|&(product, qty, _)| (product, qty, None))
            .collect::<Vec<_>>(),
    );
    for &(product, _, sliced) in lines {
        wish.set_sliced(product, sliced);
    }
    checkout_in_shop(
        conn,
        clock,
        &wish,
        &guest("klant@example.org"),
        shop.slot,
        InShop {
            replaces: None,
            client: CLIENT,
            note,
        },
    )
    .await
}

async fn stored_note(conn: &mut PgConnection, order: &Order) -> Option<String> {
    sqlx::query_scalar("SELECT note FROM \"order\" WHERE id = $1")
        .bind(order.id.get())
        .fetch_one(conn)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_shop_order_keeps_the_note_and_the_sliced_lines(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    let cookies = product(&mut conn, &COOKIES).await;
    on_range(&mut conn, &shop, bread, None).await;
    on_range(&mut conn, &shop, cookies, None).await;
    make_sliceable(&mut conn, bread).await;

    let order = place(
        &mut conn,
        &clock,
        &shop,
        &[(bread, 2, true), (cookies, 1, true)],
        Some(&note("Graag gesneden, <b>dank</b>")),
    )
    .await
    .unwrap();

    assert_eq!(order.note.as_deref(), Some("Graag gesneden, <b>dank</b>"));
    let lines: Vec<_> = order
        .lines
        .iter()
        .map(|l| (l.product_id, l.qty, l.sliced))
        .collect();
    assert_eq!(
        lines,
        [(bread, 2, true), (cookies, 1, false)],
        "a product the baker does not slice is never sliced"
    );
    assert_eq!(order.total.cents(), 2 * 450 + 395, "slicing is free");
    let again = orders::order::get(&mut conn, order.id).await.unwrap();
    assert_eq!(again, order);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sliced_pieces_count_against_the_stock_like_whole_ones(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, Some(3)).await;
    make_sliceable(&mut conn, bread).await;

    place(&mut conn, &clock, &shop, &[(bread, 2, true)], None)
        .await
        .unwrap();
    let refused = place(&mut conn, &clock, &shop, &[(bread, 2, false)], None).await;
    assert!(
        matches!(refused, Err(Error::CapacityExceeded { remaining: 1, .. })),
        "{refused:?}"
    );
    place(&mut conn, &clock, &shop, &[(bread, 1, false)], None)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn another_note_or_slicing_is_another_order(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    make_sliceable(&mut conn, bread).await;
    let later = note("Ik kom iets later");
    let order = place(&mut conn, &clock, &shop, &[(bread, 1, true)], Some(&later))
        .await
        .unwrap();
    let customer = guest("klant@example.org");
    let mut same = cart(&shop, &[(bread, 1, None)]);
    same.set_sliced(bread, true);
    let whole = cart(&shop, &[(bread, 1, None)]);

    assert!(
        same_as_order(&mut conn, &order, &same, &customer, shop.slot, Some(&later))
            .await
            .unwrap()
    );
    assert!(
        !same_as_order(&mut conn, &order, &same, &customer, shop.slot, None)
            .await
            .unwrap()
    );
    assert!(
        !same_as_order(
            &mut conn,
            &order,
            &same,
            &customer,
            shop.slot,
            Some(&note("Ophalen door de buurman"))
        )
        .await
        .unwrap()
    );
    assert!(
        !same_as_order(
            &mut conn,
            &order,
            &whole,
            &customer,
            shop.slot,
            Some(&later)
        )
        .await
        .unwrap()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn erasing_the_customer_clears_the_note(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = place(
        &mut conn,
        &clock,
        &shop,
        &[(bread, 1, false)],
        Some(&note("Ophalen door mijn buurman")),
    )
    .await
    .unwrap();
    let paid = mark_paid(
        &mut conn,
        &clock,
        order.id,
        &PaymentReceived {
            reference: "tr_note".to_owned(),
            amount: order.total,
        },
    )
    .await
    .unwrap();
    assert!(matches!(paid, PaidOutcome::Paid { .. }), "{paid:?}");
    sqlx::query("UPDATE \"order\" SET status = 'picked_up' WHERE id = $1")
        .bind(order.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let export = privacy::export(&mut conn, order.customer_id).await.unwrap();
    assert_eq!(
        export.orders[0].note.as_deref(),
        Some("Ophalen door mijn buurman")
    );

    privacy::erase(
        &mut conn,
        order.customer_id,
        Actor::Customer(order.customer_id),
        clock.now(),
    )
    .await
    .unwrap();

    assert_eq!(stored_note(&mut conn, &order).await, None);
    assert_eq!(
        orders::order::get(&mut conn, order.id).await.unwrap().note,
        None
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn blanking_an_unpaid_order_clears_the_note(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let unpaid = place(
        &mut conn,
        &clock,
        &shop,
        &[(bread, 1, false)],
        Some(&note("Ik kom iets later")),
    )
    .await
    .unwrap();
    clock.advance(HOLD);
    assert_eq!(
        release_expired_holds(&mut conn, &clock).await.unwrap(),
        [unpaid.id]
    );
    sqlx::query("UPDATE \"order\" SET customer_name = '-' WHERE id = $1")
        .bind(unpaid.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    clock.advance(SignedDuration::from_hours(1));

    let blanked = orders::retention::blank_unpaid_orders(&mut conn, clock.now(), clock.now(), 10)
        .await
        .unwrap();

    assert_eq!(blanked, 1, "a note alone is enough to blank the order");
    assert_eq!(stored_note(&mut conn, &unpaid).await, None);
    let order = orders::order::get(&mut conn, unpaid.id).await.unwrap();
    assert_eq!(order.status, OrderStatus::Cancelled);
    assert_eq!(order.note, None);
}
