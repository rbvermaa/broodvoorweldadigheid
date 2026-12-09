use domain::{CustomerId, OrderId, StaffUserId};
use orders::again::{self, Defaults};
use orders::donations::{DonationChoice, choose_at_checkout};
use orders::{Order, OrderedBy, PaymentReceived, checkout, checkout_on_account, mark_paid};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::FakeClock;

use crate::common::{
    BREAD, DONATION_LOAF, OpenDay, cart, charity, guest, on_range, open_day, product, saturday,
    wednesday,
};

async fn pay(conn: &mut PgConnection, clock: &FakeClock, order: &Order) {
    let received = PaymentReceived {
        reference: format!("tr_{}", order.id.get()),
        amount: order.total,
    };
    mark_paid(conn, clock, order.id, &received).await.unwrap();
}

async fn order_by(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &OpenDay,
    email: &str,
    lines: &[(domain::ProductId, u32, Option<i64>)],
) -> Order {
    checkout(
        conn,
        clock,
        &cart(shop, lines),
        &guest(email),
        shop.slot,
        OrderedBy::Guest,
    )
    .await
    .unwrap()
}

async fn ids(conn: &mut PgConnection, customer: CustomerId) -> Vec<OrderId> {
    again::candidates(conn, customer)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_paid_orders_of_the_customer_count_newest_first(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    let loaf = product(&mut conn, &DONATION_LOAF).await;
    on_range(&mut conn, &shop, bread, None).await;
    on_range(&mut conn, &shop, loaf, None).await;
    let me = "vaste@example.org";
    let first = order_by(&mut conn, &clock, &shop, me, &[(bread, 2, None)]).await;
    pay(&mut conn, &clock, &first).await;
    let second = order_by(
        &mut conn,
        &clock,
        &shop,
        me,
        &[(loaf, 1, Some(800)), (bread, 1, None)],
    )
    .await;
    pay(&mut conn, &clock, &second).await;
    let unpaid = order_by(&mut conn, &clock, &shop, me, &[(bread, 3, None)]).await;
    let other = order_by(
        &mut conn,
        &clock,
        &shop,
        "ander@example.org",
        &[(bread, 1, None)],
    )
    .await;
    pay(&mut conn, &clock, &other).await;
    let customer = first.customer_id;

    let found = again::candidates(&mut conn, customer).await.unwrap();
    assert_eq!(
        found,
        vec![(second.id, vec![bread, loaf]), (first.id, vec![bread])]
    );
    let last = again::last_of_customer(&mut conn, customer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last.id, second.id);

    assert_eq!(
        again::own_order(&mut conn, customer, first.id)
            .await
            .unwrap()
            .map(|o| o.id),
        Some(first.id)
    );
    for not_mine_or_unpaid in [other.id, unpaid.id, OrderId::new(9999)] {
        assert!(
            again::own_order(&mut conn, customer, not_mine_or_unpaid)
                .await
                .unwrap()
                .is_none()
        );
    }
    assert!(
        again::remembered(&mut conn, unpaid.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        again::remembered(&mut conn, other.id)
            .await
            .unwrap()
            .map(|o| o.id),
        Some(other.id)
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn cancelled_and_fully_refunded_orders_do_not_count(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let me = "vaste@example.org";
    let refunded = order_by(&mut conn, &clock, &shop, me, &[(bread, 2, None)]).await;
    pay(&mut conn, &clock, &refunded).await;
    let partly = order_by(&mut conn, &clock, &shop, me, &[(bread, 2, None)]).await;
    pay(&mut conn, &clock, &partly).await;
    let cancelled = order_by(&mut conn, &clock, &shop, me, &[(bread, 1, None)]).await;
    pay(&mut conn, &clock, &cancelled).await;
    sqlx::query("UPDATE payment SET refunded_cents = amount_cents WHERE order_id = $1")
        .bind(refunded.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("UPDATE payment SET refunded_cents = 100 WHERE order_id = $1")
        .bind(partly.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        r#"UPDATE "order" SET status = 'cancelled', cancel_reason = 'staff' WHERE id = $1"#,
    )
    .bind(cancelled.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO payment (order_id, provider_payment_id, amount_cents, status, refund_due,
            refund_reason, received_at, refunded_cents)
        SELECT id, 'tr_twice', total_cents, 'paid', true, 'paid_twice', now(), total_cents
        FROM \"order\" WHERE id = $1",
    )
    .bind(partly.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    assert_eq!(ids(&mut conn, refunded.customer_id).await, [partly.id]);
    assert!(
        again::remembered(&mut conn, refunded.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        again::remembered(&mut conn, cancelled.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_business_customer_gets_nothing(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let paid_online = order_by(
        &mut conn,
        &clock,
        &shop,
        "inkoop@example.org",
        &[(bread, 1, None)],
    )
    .await;
    pay(&mut conn, &clock, &paid_online).await;
    let customer = paid_online.customer_id;
    assert_eq!(ids(&mut conn, customer).await, [paid_online.id]);

    sqlx::query(
        "INSERT INTO business_account (customer_id, company_name, kvk, invoice_address,
            invoice_email, on_account_allowed)
        VALUES ($1, 'Café De Hoek', '12345678', 'Dorpsstraat 1', 'factuur@example.org', true)",
    )
    .bind(customer.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let on_account = checkout_on_account(
        &mut conn,
        &clock,
        &cart(&shop, &[(bread, 1, None)]),
        &guest("inkoop@example.org"),
        shop.slot,
        StaffUserId::new(3),
    )
    .await
    .unwrap();

    assert!(ids(&mut conn, customer).await.is_empty());
    for order in [paid_online.id, on_account.id] {
        assert!(again::remembered(&mut conn, order).await.unwrap().is_none());
        assert!(
            again::own_order(&mut conn, customer, order)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_erased_customer_gets_nothing(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = order_by(
        &mut conn,
        &clock,
        &shop,
        "weg@example.org",
        &[(bread, 1, None)],
    )
    .await;
    pay(&mut conn, &clock, &order).await;
    sqlx::query("UPDATE customer SET erased_at = now() WHERE id = $1")
        .bind(order.customer_id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(ids(&mut conn, order.customer_id).await.is_empty());
    assert!(
        again::remembered(&mut conn, order.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_slot_and_charity_carry_over_while_the_drop_has_them(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let voedselbank = charity(&mut conn, "Voedselbank").await;
    let hospice = charity(&mut conn, "Hospice").await;
    let mut input = saturday();
    input.charity_id = Some(voedselbank);
    let before = open_day(&mut conn, &clock, &input).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &before, bread, None).await;
    let chose_other = order_by(
        &mut conn,
        &clock,
        &before,
        "a@example.org",
        &[(bread, 1, None)],
    )
    .await;
    choose_at_checkout(&mut conn, chose_other.id, DonationChoice::Charity(hospice))
        .await
        .unwrap();
    let saved = order_by(
        &mut conn,
        &clock,
        &before,
        "b@example.org",
        &[(bread, 1, None)],
    )
    .await;
    choose_at_checkout(&mut conn, saved.id, DonationChoice::Save)
        .await
        .unwrap();

    let mut next = input;
    next.date = "2026-11-07".parse().unwrap();
    let charity_drop = open_day(&mut conn, &clock, &next).await;
    let mut normal = saturday();
    normal.date = "2026-11-14".parse().unwrap();
    let normal = open_day(&mut conn, &clock, &normal).await;

    assert_eq!(
        again::defaults(&mut conn, &chose_other, charity_drop.day.id)
            .await
            .unwrap(),
        Defaults {
            slot: Some(charity_drop.slot),
            donation: Some(DonationChoice::Charity(hospice)),
        }
    );
    assert_eq!(
        again::defaults(&mut conn, &saved, charity_drop.day.id)
            .await
            .unwrap()
            .donation,
        Some(DonationChoice::Save)
    );
    assert_eq!(
        again::defaults(&mut conn, &chose_other, normal.day.id)
            .await
            .unwrap(),
        Defaults {
            slot: Some(normal.slot),
            donation: None,
        }
    );

    sqlx::query("UPDATE charity SET archived_at = now() WHERE id = $1")
        .bind(hospice.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("UPDATE pickup_slot SET starts_at = starts_at + interval '1 hour', ends_at = ends_at + interval '1 hour' WHERE id = $1")
        .bind(charity_drop.slot.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        again::defaults(&mut conn, &chose_other, charity_drop.day.id)
            .await
            .unwrap(),
        Defaults::default()
    );
}
