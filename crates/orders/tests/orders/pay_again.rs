use domain::{Money, OrderId, PaymentStatus};
use jiff::SignedDuration;
use orders::{
    Error, HOLD, MAX_PAYMENTS, OPEN_GRACE, OrderStatus, PaidOutcome, PaymentReceived, RefundReason,
    Unpayable, mark_paid, next_payment, payment_started, payments_of, record_payment_status,
    refunds_due,
};
use sqlx::PgConnection;
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use testkit::FakeClock;

use crate::common::{BREAD, on_range, open_day, order_as_guest, product, saturday, wednesday};

async fn start(conn: &mut PgConnection, clock: &FakeClock, order: OrderId, reference: &str) {
    let total = orders::order::get(conn, order).await.unwrap().total;
    payment_started(conn, clock, order, reference, total)
        .await
        .unwrap();
}

async fn report(
    conn: &mut PgConnection,
    clock: &FakeClock,
    order: OrderId,
    reference: &str,
    status: PaymentStatus,
) -> bool {
    let total = orders::order::get(conn, order).await.unwrap().total;
    record_payment_status(conn, clock, order, reference, total, status)
        .await
        .unwrap()
}

async fn pay(
    conn: &mut PgConnection,
    clock: &FakeClock,
    order: OrderId,
    reference: &str,
    amount: Money,
) -> PaidOutcome {
    mark_paid(
        conn,
        clock,
        order,
        &PaymentReceived {
            reference: reference.to_owned(),
            amount,
        },
    )
    .await
    .unwrap()
}

fn refused(result: Result<orders::NextPayment, Error>) -> Unpayable {
    match result {
        Err(Error::Unpayable(reason)) => reason,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_payment_is_followed_by_a_second_with_its_own_key_and_the_same_hold(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    let hold = order.hold_expires_at.unwrap();

    let first = next_payment(&mut conn, &clock, order.id).await.unwrap();
    assert_eq!(first.attempt, 1);
    assert_eq!(
        first.idempotency_key(order.id),
        format!("order-{}-payment", order.id.get())
    );
    assert_eq!(
        next_payment(&mut conn, &clock, order.id).await.unwrap(),
        first,
        "nothing started yet, so asking again gives the same attempt"
    );
    start(&mut conn, &clock, order.id, "tr_1").await;
    report(&mut conn, &clock, order.id, "tr_1", PaymentStatus::Failed).await;

    clock.advance(SignedDuration::from_mins(5));
    let second = next_payment(&mut conn, &clock, order.id).await.unwrap();
    assert_eq!(second.attempt, 2);
    assert_ne!(
        second.idempotency_key(order.id),
        first.idempotency_key(order.id)
    );
    assert_eq!(second.hold_expires_at, hold, "a retry keeps the hold");
    start(&mut conn, &clock, order.id, "tr_2").await;
    let after = orders::order::get(&mut conn, order.id).await.unwrap();
    assert_eq!(after.hold_expires_at, Some(hold));
    assert_eq!(after.status, OrderStatus::PendingPayment);

    assert_eq!(
        refused(next_payment(&mut conn, &clock, order.id).await),
        Unpayable::JustStarted
    );
    clock.advance(OPEN_GRACE);
    assert_eq!(
        next_payment(&mut conn, &clock, order.id)
            .await
            .unwrap()
            .attempt,
        3,
        "an open payment blocks another try only while the customer may still be paying it"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn paying_the_second_settles_the_order_once_and_a_late_first_is_refunded(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    start(&mut conn, &clock, order.id, "tr_1").await;
    start(&mut conn, &clock, order.id, "tr_2").await;

    clock.advance(SignedDuration::from_mins(2));
    let paid = pay(&mut conn, &clock, order.id, "tr_2", order.total).await;
    assert!(matches!(paid, PaidOutcome::Paid { .. }), "{paid:?}");
    let paid_at = orders::order::get(&mut conn, order.id)
        .await
        .unwrap()
        .paid_at;

    clock.advance(SignedDuration::from_mins(1));
    let twice = pay(&mut conn, &clock, order.id, "tr_1", order.total).await;
    match twice {
        PaidOutcome::RefundDue {
            order: after,
            payment,
            reason,
            repeated,
        } => {
            assert_eq!(reason, RefundReason::PaidTwice);
            assert!(!repeated);
            assert_eq!(payment.provider_payment_id, "tr_1");
            assert_eq!(after.status, OrderStatus::Paid);
            assert_eq!(after.paid_at, paid_at);
        }
        other => panic!("expected a refund, got {other:?}"),
    }
    let again = pay(&mut conn, &clock, order.id, "tr_2", order.total).await;
    assert!(matches!(again, PaidOutcome::AlreadyPaid(_)), "{again:?}");
    let due = refunds_due(&mut conn).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].provider_payment_id, "tr_1");
    let allocations: i64 =
        sqlx::query_scalar("SELECT count(*) FROM donation_allocation WHERE order_id = $1")
            .bind(order.id.get())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(allocations, 0, "a drop without charity earmarks nothing");
    assert_eq!(
        refused(next_payment(&mut conn, &clock, order.id).await),
        Unpayable::NotPending
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_late_report_of_the_failed_first_payment_changes_nothing(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    start(&mut conn, &clock, order.id, "tr_1").await;
    report(&mut conn, &clock, order.id, "tr_1", PaymentStatus::Failed).await;
    start(&mut conn, &clock, order.id, "tr_2").await;
    pay(&mut conn, &clock, order.id, "tr_2", order.total).await;
    let before = orders::order::get(&mut conn, order.id).await.unwrap();

    for status in [PaymentStatus::Failed, PaymentStatus::Open] {
        assert!(!report(&mut conn, &clock, order.id, "tr_1", status).await);
    }
    assert_eq!(
        orders::order::get(&mut conn, order.id).await.unwrap(),
        before
    );
    let states: Vec<_> = payments_of(&mut conn, order.id)
        .await
        .unwrap()
        .into_iter()
        .map(|p| (p.reference, p.status, p.refund_reason))
        .collect();
    assert_eq!(
        states,
        [
            ("tr_1".to_owned(), PaymentStatus::Failed, None),
            ("tr_2".to_owned(), PaymentStatus::Paid, None),
        ]
    );
    assert!(refunds_due(&mut conn).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_stale_lookup_cannot_reopen_a_settling_payment(mut conn: PoolConnection<Postgres>) {
    use PaymentStatus::{Authorized, Open, Pending};

    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    start(&mut conn, &clock, order.id, "tr_1").await;
    clock.advance(OPEN_GRACE);

    for current in [Pending, Authorized] {
        assert!(report(&mut conn, &clock, order.id, "tr_1", current).await);
        assert!(!report(&mut conn, &clock, order.id, "tr_1", Open).await);
        assert!(!report(&mut conn, &clock, order.id, "tr_1", Pending).await);
        let states = payments_of(&mut conn, order.id).await.unwrap();
        assert_eq!(states[0].status, current);
        assert_eq!(
            refused(next_payment(&mut conn, &clock, order.id).await),
            Unpayable::Settling
        );
    }
    assert!(report(&mut conn, &clock, order.id, "tr_1", PaymentStatus::Failed).await);
    let retry = next_payment(&mut conn, &clock, order.id).await.unwrap();
    assert_eq!(retry.attempt, 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_retry_after_the_hold_nor_while_a_payment_is_in_progress_nor_past_the_limit(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let order = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    start(&mut conn, &clock, order.id, "tr_1").await;
    report(&mut conn, &clock, order.id, "tr_1", PaymentStatus::Pending).await;
    assert_eq!(
        refused(next_payment(&mut conn, &clock, order.id).await),
        Unpayable::Settling
    );
    report(&mut conn, &clock, order.id, "tr_1", PaymentStatus::Failed).await;
    for n in 2..=MAX_PAYMENTS {
        let next = next_payment(&mut conn, &clock, order.id).await.unwrap();
        assert_eq!(next.attempt, n);
        let reference = format!("tr_{n}");
        start(&mut conn, &clock, order.id, &reference).await;
        report(
            &mut conn,
            &clock,
            order.id,
            &reference,
            PaymentStatus::Canceled,
        )
        .await;
    }
    assert_eq!(
        refused(next_payment(&mut conn, &clock, order.id).await),
        Unpayable::TooManyPayments
    );

    let other = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    clock.set(other.hold_expires_at.unwrap());
    assert_eq!(
        refused(next_payment(&mut conn, &clock, other.id).await),
        Unpayable::HoldExpired
    );
    assert!(matches!(
        next_payment(&mut conn, &clock, OrderId::new(999_999)).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_retry_holds_the_same_loaf_and_takes_no_more_stock(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, Some(1)).await;
    let order = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    start(&mut conn, &clock, order.id, "tr_1").await;
    report(&mut conn, &clock, order.id, "tr_1", PaymentStatus::Failed).await;
    clock.advance(HOLD - SignedDuration::from_mins(5));
    next_payment(&mut conn, &clock, order.id).await.unwrap();
    start(&mut conn, &clock, order.id, "tr_2").await;
    assert!(matches!(
        order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)]).await,
        Err(Error::CapacityExceeded { remaining: 0, .. })
    ));

    let paid = pay(&mut conn, &clock, order.id, "tr_2", order.total).await;
    assert!(matches!(paid, PaidOutcome::Paid { .. }), "{paid:?}");
    clock.advance(SignedDuration::from_mins(30));
    assert!(matches!(
        order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)]).await,
        Err(Error::CapacityExceeded { remaining: 0, .. })
    ));
    let ordered: i64 = sqlx::query_scalar(
        r#"SELECT coalesce(sum(l.qty), 0) FROM order_line l JOIN "order" o ON o.id = l.order_id
        WHERE o.status = 'paid'"#,
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(ordered, 1);
}
