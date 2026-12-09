//! Money that came in but has to go back (ADR 0012) was never a sale or a donation, before
//! and after it is refunded.

use domain::{
    CharityId, Money, NewPayment, PaymentId, PaymentProvider, ProviderPaymentId, StaffUserId,
};
use orders::{Order, PaidOutcome, PaymentReceived, RefundReason, RefundState};
use reports::{Granularity, Period, average_paid, donations, payouts, sales};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::{FakeClock, FakePaymentProvider};

use crate::common::{BREAD, Shop, charity, date, drop_on, paid_order, product, sell, ts};

#[derive(Debug, PartialEq, Eq)]
struct Totals {
    sales: sales::SalesReport,
    average_paid: average_paid::AveragePaidReport,
    drop: average_paid::DropSummary,
    donations: Vec<donations::DropDonations>,
    charities: Vec<donations::CharityDonations>,
    payout: payouts::Payout,
}

fn october() -> Period {
    Period::new(date("2026-10-01"), date("2026-10-31")).unwrap()
}

async fn totals(conn: &mut PgConnection, shop: &Shop, food_bank: CharityId) -> Totals {
    Totals {
        sales: sales::report(conn, october(), Granularity::Month)
            .await
            .unwrap(),
        average_paid: average_paid::report(conn, october()).await.unwrap(),
        drop: average_paid::for_drop(conn, shop.day, date("2026-10-24"))
            .await
            .unwrap(),
        donations: donations::drops(conn, october()).await.unwrap(),
        charities: donations::charities(conn, october(), Granularity::Month)
            .await
            .unwrap(),
        payout: payouts::payout(conn, food_bank, october()).await.unwrap(),
    }
}

/// Pays `order` again at the fake provider; the order cannot take it.
async fn pay_again(
    conn: &mut PgConnection,
    clock: &FakeClock,
    mollie: &FakePaymentProvider,
    order: &Order,
    want: RefundReason,
) -> (PaymentId, ProviderPaymentId) {
    let created = mollie
        .create_payment(&NewPayment {
            amount: order.total,
            description: format!("Bestelling {}", order.number),
            redirect_url: "https://shop.test/bestelling".into(),
            webhook_url: "https://shop.test/webhooks/mollie".into(),
            order: order.id,
            methods: Vec::new(),
            idempotency_key: None,
        })
        .await
        .unwrap();
    mollie.pay(&created.id);
    let outcome = orders::mark_paid(
        conn,
        clock,
        order.id,
        &PaymentReceived {
            reference: created.id.to_string(),
            amount: order.total,
        },
    )
    .await
    .unwrap();
    match outcome {
        PaidOutcome::RefundDue {
            reason, payment, ..
        } if reason == want => (payment.id, created.id),
        other => panic!("not refund due for {want:?}: {other:?}"),
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_payment_that_goes_back_is_never_a_sale_or_a_donation(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-20T10:00:00Z"));
    let mollie = FakePaymentProvider::new();
    let food_bank = charity(&mut conn, "Voedselbank").await;
    let shop = drop_on(&mut conn, &clock, "2026-10-24", Some(food_bank)).await;
    let bread = product(&mut conn, &BREAD).await;
    sell(&mut conn, &shop, &[bread]).await;
    let order = paid_order(&mut conn, &clock, &shop, &[(bread, 2, None)]).await;
    let before = totals(&mut conn, &shop, food_bank).await;
    assert_eq!(before.drop.money.sales.cents(), 1090);
    assert_eq!(before.donations[0].received.cents(), 1090);

    let (twice, _) = pay_again(&mut conn, &clock, &mollie, &order, RefundReason::PaidTwice).await;
    let mut cart = orders::Cart::new(shop.day);
    cart.set(bread, 1, None).unwrap();
    let pending = orders::checkout(
        &mut conn,
        &clock,
        &cart,
        &orders::CustomerInput {
            email: "laat@example.org".to_owned(),
            name: "Test Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        shop.slot,
        orders::OrderedBy::Guest,
    )
    .await
    .unwrap();
    clock.advance(orders::HOLD + jiff::SignedDuration::from_secs(1));
    let (late, _) = pay_again(
        &mut conn,
        &clock,
        &mollie,
        &pending,
        RefundReason::HoldExpired,
    )
    .await;
    assert_eq!(
        totals(&mut conn, &shop, food_bank).await,
        before,
        "refund due, not refunded yet"
    );

    let staff = StaffUserId::new(1);
    for (order, payment) in [(order.id, twice), (pending.id, late)] {
        let refund = orders::refund_due_payment(&mut conn, &clock, order, payment, staff)
            .await
            .unwrap();
        assert_eq!(
            totals(&mut conn, &shop, food_bank).await,
            before,
            "refund asked for"
        );
        let done = orders::issue(&mut conn, &mollie, &clock, refund.id, "Terugbetaling")
            .await
            .unwrap();
        assert_eq!(done.state, RefundState::Done);
    }
    assert_eq!(
        totals(&mut conn, &shop, food_bank).await,
        before,
        "refunded"
    );

    sqlx::query("UPDATE payment SET refunded_cents = amount_cents WHERE refund_due")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        totals(&mut conn, &shop, food_bank).await,
        before,
        "the provider reports the refunds"
    );
    assert_eq!(before.drop.money.refunds, Money::ZERO);
}
