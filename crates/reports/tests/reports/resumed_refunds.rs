//! A refund the tick sends later, after a restart or a temporary provider error, counts
//! exactly like one sent at once (ADR 0028).

use domain::{CharityId, Money, NewPayment, PaymentProvider, StaffUserId};
use jiff::SignedDuration;
use orders::{PaidOutcome, PaymentReceived, RefundState};
use reports::{Granularity, Period, donations, payouts, sales};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::{FakeClock, FakePaymentProvider};

use crate::common::{BREAD, charity, date, drop_on, paid_order, product, sell, ts};

#[derive(Debug, PartialEq, Eq)]
struct Totals {
    sales: sales::SalesReport,
    donations: Vec<donations::DropDonations>,
    payout: payouts::Payout,
}

async fn totals(conn: &mut PgConnection, food_bank: CharityId) -> Totals {
    let october = Period::new(date("2026-10-01"), date("2026-10-31")).unwrap();
    Totals {
        sales: sales::report(conn, october, Granularity::Month)
            .await
            .unwrap(),
        donations: donations::drops(conn, october).await.unwrap(),
        payout: payouts::payout(conn, food_bank, october).await.unwrap(),
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_sent_by_the_tick_counts_like_one_sent_at_once(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-20T10:00:00Z"));
    let mollie = FakePaymentProvider::new();
    let food_bank = charity(&mut conn, "Voedselbank").await;
    let shop = drop_on(&mut conn, &clock, "2026-10-24", Some(food_bank)).await;
    let bread = product(&mut conn, &BREAD).await;
    sell(&mut conn, &shop, &[bread]).await;
    paid_order(&mut conn, &clock, &shop, &[(bread, 1, None)]).await;
    let mut cart = orders::Cart::new(shop.day);
    cart.set(bread, 2, None).unwrap();
    let order = orders::checkout(
        &mut conn,
        &clock,
        &cart,
        &orders::CustomerInput {
            email: "ziek@example.org".to_owned(),
            name: "Test Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        shop.slot,
        orders::OrderedBy::Guest,
    )
    .await
    .unwrap();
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
        &mut conn,
        &clock,
        order.id,
        &PaymentReceived {
            reference: created.id.to_string(),
            amount: order.total,
        },
    )
    .await
    .unwrap();
    assert!(matches!(outcome, PaidOutcome::Paid { .. }), "{outcome:?}");
    let refund = orders::cancel_paid(&mut conn, &clock, order.id, StaffUserId::new(1))
        .await
        .unwrap()
        .refunds[0]
        .id;
    let asked = totals(&mut conn, food_bank).await;
    assert_eq!(asked.payout.received.cents(), 3 * 545);
    assert_eq!(asked.payout.refunds.cents(), 2 * 545);

    mollie.set_down(true);
    clock.advance(orders::RESUME_AFTER);
    let failed = orders::resume(&mut conn, &mollie, &clock, refund, "Terugbetaling", &())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(failed.state, RefundState::Failed);
    assert!(failed.retry_at.is_some());
    assert_eq!(
        totals(&mut conn, food_bank).await,
        asked,
        "waiting for a retry"
    );

    mollie.set_down(false);
    clock.advance(SignedDuration::from_mins(1));
    let done = orders::resume(&mut conn, &mollie, &clock, refund, "Terugbetaling", &())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.state, RefundState::Done);
    assert_eq!(mollie.refunds(&created.id), [Money::from_cents(2 * 545)]);
    assert_eq!(
        totals(&mut conn, food_bank).await,
        asked,
        "sent by the tick"
    );
}
