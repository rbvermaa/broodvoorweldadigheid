use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::{
    Clock, CreatedRefund, FeeCursor, FeePage, Money, NewPayment, OrderId, PaymentId,
    PaymentProvider, ProviderFuture, ProviderPaymentId, RefundId, RefundRequest, StaffUserId,
};
use orders::audit;
use orders::{
    CancelReason, Error, Order, OrderStatus, PaidOutcome, PaymentReceived, RESUME_AFTER,
    RefundReason, RefundState, cancel_day, cancel_paid, day_preview, issue, mark_paid, of_order,
    open_of_day, refund_due_payment, resumable, resume, to_do,
};
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, PgPool, Postgres};
use testkit::{FakeClock, FakePaymentProvider};

use crate::common::{
    BREAD, OpenDay, on_range, open_day, order_as_guest, product, saturday, wednesday,
};

const BAS: StaffUserId = StaffUserId::new(7);

/// A paid order of `qty` loaves, paid through the fake provider.
async fn paid(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &OpenDay,
    bread: domain::ProductId,
    mollie: &FakePaymentProvider,
    qty: u32,
) -> (Order, ProviderPaymentId) {
    let order = order_as_guest(conn, clock, shop, &[(bread, qty, None)])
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
    let outcome = mark_paid(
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
    assert!(matches!(outcome, PaidOutcome::Paid { .. }), "{outcome:?}");
    (
        orders::order::get(conn, order.id).await.unwrap(),
        created.id,
    )
}

async fn actions(conn: &mut PgConnection, id: OrderId) -> Vec<String> {
    audit::history(conn, "order", id.get())
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect()
}

async fn send(
    conn: &mut PgConnection,
    mollie: &FakePaymentProvider,
    clock: &FakeClock,
    id: RefundId,
) -> orders::Refund {
    issue(conn, mollie, clock, id, "Terugbetaling")
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn cancelling_a_paid_order_requests_one_full_refund(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 2).await;

    let cancelled = cancel_paid(&mut conn, &clock, order.id, BAS).await.unwrap();
    assert_eq!(cancelled.order.status, OrderStatus::Cancelled);
    assert_eq!(cancelled.order.cancel_reason, Some(CancelReason::Staff));
    assert_eq!(cancelled.refunded(), Some(Money::from_cents(900)));
    assert_eq!(cancelled.refunds.len(), 1);
    let refund = &cancelled.refunds[0];
    assert_eq!(refund.state, RefundState::Requested);
    assert_eq!(refund.attempts, 0);
    assert_eq!(refund.requested_by, "staff:7");
    assert_eq!(refund.provider_payment_id, payment.to_string());
    assert!(
        mollie.refunds(&payment).is_empty(),
        "nothing is sent before the commit"
    );
    assert_eq!(
        actions(&mut conn, order.id).await.last().unwrap(),
        "cancelled"
    );

    assert!(matches!(
        cancel_paid(&mut conn, &clock, order.id, BAS).await,
        Err(Error::WrongStatus(OrderStatus::Cancelled))
    ));
    assert_eq!(of_order(&mut conn, order.id).await.unwrap().len(), 1);

    let done = send(&mut conn, &mollie, &clock, refund.id).await;
    assert_eq!(done.state, RefundState::Done);
    assert_eq!(done.provider_refund_id.as_deref(), Some("re_fake1"));
    assert_eq!(done.attempts, 1);
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(900)]);
    let again = send(&mut conn, &mollie, &clock, refund.id).await;
    assert_eq!(again, done);
    assert_eq!(mollie.refunds(&payment).len(), 1);
    assert_eq!(
        actions(&mut conn, order.id).await.last().unwrap(),
        "refund_done"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_refund_is_retried_in_place(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let refund = cancel_paid(&mut conn, &clock, order.id, BAS)
        .await
        .unwrap()
        .refunds[0]
        .id;

    mollie.refuse_refunds(true);
    let failed = send(&mut conn, &mollie, &clock, refund).await;
    assert_eq!(failed.state, RefundState::Failed);
    assert!(failed.last_error.as_deref().unwrap().contains("refused"));
    mollie.set_down(true);
    let still = send(&mut conn, &mollie, &clock, refund).await;
    assert_eq!(still.state, RefundState::Failed);
    assert_eq!(still.attempts, 2);
    assert_eq!(open_of_day(&mut conn, shop.day.id).await.unwrap().len(), 1);

    mollie.set_down(false);
    mollie.refuse_refunds(false);
    let done = send(&mut conn, &mollie, &clock, refund).await;
    assert_eq!(done.state, RefundState::Done);
    assert_eq!(done.attempts, 3);
    assert_eq!(done.last_error, None);
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(450)]);
    assert!(
        open_of_day(&mut conn, shop.day.id)
            .await
            .unwrap()
            .is_empty()
    );
    let log = actions(&mut conn, order.id).await;
    assert_eq!(log.iter().filter(|a| *a == "refund_failed").count(), 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_whose_answer_was_lost_is_not_paid_twice(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let refund = cancel_paid(&mut conn, &clock, order.id, BAS)
        .await
        .unwrap()
        .refunds[0]
        .id;

    mollie.lose_next_refund_answer();
    let lost = send(&mut conn, &mollie, &clock, refund).await;
    assert_eq!(lost.state, RefundState::Failed);
    assert_eq!(mollie.refunds(&payment).len(), 1);

    let found = send(&mut conn, &mollie, &clock, refund).await;
    assert_eq!(found.state, RefundState::Done);
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(450)]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_sends_at_once_refund_once(pool: PgPool) {
    let clock = Arc::new(wednesday());
    let mollie = Arc::new(FakePaymentProvider::new());
    let mut conn = pool.acquire().await.unwrap();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let refund = cancel_paid(&mut conn, clock.as_ref(), order.id, BAS)
        .await
        .unwrap()
        .refunds[0]
        .id;
    let run = |pool: PgPool, mollie: Arc<FakePaymentProvider>, clock: Arc<FakeClock>| async move {
        let mut conn = pool.acquire().await.unwrap();
        issue(
            &mut conn,
            mollie.as_ref(),
            clock.as_ref(),
            refund,
            "Terugbetaling",
        )
        .await
        .unwrap()
    };
    let (a, b) = tokio::join!(
        run(pool.clone(), mollie.clone(), clock.clone()),
        run(pool.clone(), mollie.clone(), clock.clone())
    );
    assert_eq!(a.state, RefundState::Done);
    assert_eq!(b.state, RefundState::Done);
    assert_eq!(mollie.refunds(&payment).len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_paid_or_confirmed_orders_on_open_days_are_cancelled_with_a_refund(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let pending = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    assert!(matches!(
        cancel_paid(&mut conn, &clock, pending.id, BAS).await,
        Err(Error::WrongStatus(OrderStatus::PendingPayment))
    ));
    assert!(matches!(
        cancel_paid(&mut conn, &clock, OrderId::new(9999), BAS).await,
        Err(Error::NotFound)
    ));

    let on_account = on_account_order(&mut conn, &clock, &shop, bread, false).await;
    let invoiced = on_account_order(&mut conn, &clock, &shop, bread, true).await;
    assert!(matches!(
        cancel_paid(&mut conn, &clock, invoiced, BAS).await,
        Err(Error::Invoiced)
    ));
    let cancelled = cancel_paid(&mut conn, &clock, on_account, BAS)
        .await
        .unwrap();
    assert_eq!(cancelled.order.status, OrderStatus::Cancelled);
    assert!(cancelled.refunds.is_empty());
    assert_eq!(cancelled.refunded(), None);

    let (late, _) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    sqlx::query("UPDATE bake_day SET status = 'done' WHERE id = $1")
        .bind(shop.day.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(matches!(
        cancel_paid(&mut conn, &clock, late.id, BAS).await,
        Err(Error::DayFinal)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn refunds_never_exceed_an_accepted_payment(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, _) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let payment: i64 = sqlx::query_scalar("SELECT id FROM payment WHERE order_id = $1")
        .bind(order.id.get())
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    let insert = |cents: i64| {
        sqlx::query(
            "INSERT INTO refund (payment_id, amount_cents, status, requested_by, requested_at,
                updated_at)
            VALUES ($1, $2, 'requested', 'staff:7', now(), now())",
        )
        .bind(payment)
        .bind(cents)
    };
    assert!(insert(451).execute(&mut *conn).await.is_err());
    insert(400).execute(&mut *conn).await.unwrap();
    assert!(insert(51).execute(&mut *conn).await.is_err());
    insert(50).execute(&mut *conn).await.unwrap();
    assert!(
        sqlx::query("DELETE FROM refund")
            .execute(&mut *conn)
            .await
            .is_err()
    );
    sqlx::query("UPDATE payment SET refund_due = true, refund_reason = 'paid_twice'")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(insert(1).execute(&mut *conn).await.is_err());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_sick_day_cancels_every_order_and_is_safe_to_run_again(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (first, first_payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let (second, second_payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 2).await;
    let pending = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    let (picked, _) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    orders::manage::mark_picked_up(&mut conn, &clock, picked.id, BAS)
        .await
        .unwrap();
    let invoiced = on_account_order(&mut conn, &clock, &shop, bread, true).await;

    let preview = day_preview(&mut conn, shop.day.id).await.unwrap();
    assert_eq!((preview.orders, preview.refunds), (3, 2));
    assert_eq!(preview.refund_total, Money::from_cents(1350));
    assert_eq!(preview.invoiced.len(), 1);
    assert!(matches!(
        cancel_day(&mut conn, &clock, shop.day.id, "  ", BAS).await,
        Err(Error::Invalid(_))
    ));

    let result = cancel_day(&mut conn, &clock, shop.day.id, "Ik ben ziek.", BAS)
        .await
        .unwrap();
    assert_eq!(result.message, "Ik ben ziek.");
    assert!(!result.repeated);
    assert_eq!(
        result.orders,
        [
            (first.id, Some(Money::from_cents(450))),
            (second.id, Some(Money::from_cents(900))),
            (pending.id, None),
        ]
    );
    assert_eq!(result.open_refunds.len(), 2);
    let invoiced = orders::order::get(&mut conn, invoiced).await.unwrap();
    assert_eq!(result.invoiced, [(invoiced.id, invoiced.number)]);
    assert_eq!(invoiced.status, OrderStatus::Confirmed);
    for id in [first.id, second.id, pending.id] {
        let order = orders::order::get(&mut conn, id).await.unwrap();
        assert_eq!(order.status, OrderStatus::Cancelled);
        assert_eq!(order.cancel_reason, Some(CancelReason::DayCancelled));
    }
    assert_eq!(
        orders::order::get(&mut conn, picked.id)
            .await
            .unwrap()
            .status,
        OrderStatus::PickedUp
    );
    let day = bakedays::days::get(&mut conn, shop.day.id).await.unwrap();
    assert_eq!(day.status, bakedays::BakeDayStatus::Cancelled);

    mollie.refuse_refunds(true);
    let failed = send(&mut conn, &mollie, &clock, result.open_refunds[0].id).await;
    assert_eq!(failed.state, RefundState::Failed);
    mollie.refuse_refunds(false);
    send(&mut conn, &mollie, &clock, result.open_refunds[1].id).await;

    let again = cancel_day(&mut conn, &clock, shop.day.id, "Ander bericht", BAS)
        .await
        .unwrap();
    assert_eq!(again.message, "Ik ben ziek.");
    assert!(again.repeated, "a run on a cancelled day");
    assert_eq!(again.orders, result.orders);
    assert_eq!(again.open_refunds.len(), 1);
    assert_eq!(again.open_refunds[0].id, failed.id);
    for refund in &again.open_refunds {
        send(&mut conn, &mollie, &clock, refund.id).await;
    }
    assert_eq!(mollie.refunds(&first_payment), [Money::from_cents(450)]);
    assert_eq!(mollie.refunds(&second_payment), [Money::from_cents(900)]);
    assert!(
        open_of_day(&mut conn, shop.day.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(of_order(&mut conn, first.id).await.unwrap().len(), 1);
    let log = actions(&mut conn, first.id).await;
    assert_eq!(log.iter().filter(|a| *a == "cancelled").count(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_done_day_cannot_be_cancelled(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    sqlx::query("UPDATE bake_day SET status = 'done' WHERE id = $1")
        .bind(shop.day.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(matches!(
        cancel_day(&mut conn, &clock, shop.day.id, "Ziek", BAS).await,
        Err(Error::DayFinal)
    ));
    assert!(matches!(
        cancel_day(&mut conn, &clock, domain::BakeDayId::new(9999), "Ziek", BAS).await,
        Err(Error::NotFound)
    ));
}

/// A confirmed on-account order, invoiced when `invoiced`.
async fn on_account_order(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &OpenDay,
    bread: domain::ProductId,
    invoiced: bool,
) -> OrderId {
    let order = order_as_guest(conn, clock, shop, &[(bread, 1, None)])
        .await
        .unwrap();
    sqlx::query(
        r#"UPDATE "order" SET status = 'confirmed', payment_mode = 'on_account' WHERE id = $1"#,
    )
    .bind(order.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    if invoiced {
        sqlx::query(
            r#"WITH invoice AS (
                INSERT INTO manual_invoice (customer_id, invoice_number, invoice_date,
                    period_from, period_to, total_cents, recorded_at, recorded_by)
                VALUES ($2, 'F-' || $1, '2026-10-28', '2026-10-01', '2026-10-31', 450, now(),
                    'staff:1')
                RETURNING id)
            UPDATE "order" SET manual_invoice_id = (SELECT id FROM invoice) WHERE id = $1"#,
        )
        .bind(order.id.get())
        .bind(order.customer_id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    }
    order.id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_after_an_earlier_one_takes_the_rest_and_is_not_mistaken_for_sent(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 2).await;
    // Refunded 300 earlier in Mollie's dashboard, as the provider reported it.
    mollie
        .refund(&domain::RefundRequest {
            payment: payment.clone(),
            amount: Money::from_cents(300),
            description: "Dashboard".into(),
            idempotency_key: domain::IdempotencyKey::new("dashboard-1").unwrap(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE payment SET refunded_cents = 300 WHERE order_id = $1")
        .bind(order.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let cancelled = cancel_paid(&mut conn, &clock, order.id, BAS).await.unwrap();
    assert_eq!(cancelled.refunded(), Some(Money::from_cents(600)));
    let refund = cancelled.refunds[0].id;
    mollie.refuse_refunds(true);
    assert_eq!(
        send(&mut conn, &mollie, &clock, refund).await.state,
        RefundState::Failed
    );
    mollie.refuse_refunds(false);
    assert_eq!(
        send(&mut conn, &mollie, &clock, refund).await.state,
        RefundState::Done
    );
    assert_eq!(
        mollie.refunds(&payment),
        [Money::from_cents(300), Money::from_cents(600)]
    );
    let total: i64 =
        sqlx::query_scalar("SELECT payment_refunded_cents(id) FROM payment WHERE order_id = $1")
            .bind(order.id.get())
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(total, 900);
}

/// Starts and pays another payment of `order`'s total at the fake provider and reports it.
async fn pay_again(
    conn: &mut PgConnection,
    clock: &FakeClock,
    mollie: &FakePaymentProvider,
    order: &Order,
) -> (PaidOutcome, ProviderPaymentId) {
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
    let outcome = mark_paid(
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
    (outcome, created.id)
}

async fn payment_id(conn: &mut PgConnection, reference: &ProviderPaymentId) -> PaymentId {
    PaymentId::new(
        sqlx::query_scalar("SELECT id FROM payment WHERE provider_payment_id = $1")
            .bind(reference.as_str())
            .fetch_one(conn)
            .await
            .unwrap(),
    )
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_payment_made_twice_is_refunded_in_full_once(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, first) = paid(&mut conn, &clock, &shop, bread, &mollie, 2).await;
    let (outcome, second) = pay_again(&mut conn, &clock, &mollie, &order).await;
    assert!(
        matches!(
            outcome,
            PaidOutcome::RefundDue {
                reason: RefundReason::PaidTwice,
                ..
            }
        ),
        "{outcome:?}"
    );
    let surplus = payment_id(&mut conn, &second).await;

    let listed = to_do(&mut conn, clock.now()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].order_id, order.id);
    assert_eq!(listed[0].amount, Money::from_cents(900));
    assert_eq!(listed[0].reason, Some(RefundReason::PaidTwice));
    assert_eq!(listed[0].refund, None);

    let accepted = payment_id(&mut conn, &first).await;
    assert!(matches!(
        refund_due_payment(&mut conn, &clock, order.id, accepted, BAS).await,
        Err(Error::NotRefundDue)
    ));
    assert!(matches!(
        refund_due_payment(
            &mut conn,
            &clock,
            OrderId::new(order.id.get() + 1),
            surplus,
            BAS
        )
        .await,
        Err(Error::NotFound)
    ));

    let refund = refund_due_payment(&mut conn, &clock, order.id, surplus, BAS)
        .await
        .unwrap();
    assert_eq!(refund.state, RefundState::Requested);
    assert_eq!(refund.amount, Money::from_cents(900));
    assert_eq!(refund.payment_id, surplus);
    assert_eq!(refund.surplus, Some(RefundReason::PaidTwice));
    assert_eq!(refund.requested_by, "staff:7");
    assert_eq!(
        actions(&mut conn, order.id).await.last().unwrap(),
        "refund_requested"
    );
    let pressed_again = refund_due_payment(&mut conn, &clock, order.id, surplus, BAS)
        .await
        .unwrap();
    assert_eq!(pressed_again, refund);
    assert_eq!(of_order(&mut conn, order.id).await.unwrap().len(), 1);

    let done = send(&mut conn, &mollie, &clock, refund.id).await;
    assert_eq!(done.state, RefundState::Done);
    assert_eq!(mollie.refunds(&second), [Money::from_cents(900)]);
    assert!(mollie.refunds(&first).is_empty());
    let replayed = refund_due_payment(&mut conn, &clock, order.id, surplus, BAS)
        .await
        .unwrap();
    assert_eq!(send(&mut conn, &mollie, &clock, replayed.id).await, done);
    assert_eq!(mollie.refunds(&second).len(), 1);
    assert!(to_do(&mut conn, clock.now()).await.unwrap().is_empty());
    assert_eq!(
        orders::order::get(&mut conn, order.id)
            .await
            .unwrap()
            .status,
        OrderStatus::Paid,
        "the order keeps its first payment"
    );

    let cancelled = cancel_paid(&mut conn, &clock, order.id, BAS).await.unwrap();
    assert_eq!(cancelled.refunded(), Some(Money::from_cents(900)));
    assert_eq!(cancelled.refunds.len(), 1);
    assert_eq!(cancelled.refunds[0].payment_id, accepted);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_late_payment_and_a_failed_refund_stay_on_the_list(mut conn: PoolConnection<Postgres>) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let late = order_as_guest(&mut conn, &clock, &shop, &[(bread, 1, None)])
        .await
        .unwrap();
    clock.advance(orders::HOLD + jiff::SignedDuration::from_secs(1));
    let (outcome, payment) = pay_again(&mut conn, &clock, &mollie, &late).await;
    assert!(
        matches!(
            outcome,
            PaidOutcome::RefundDue {
                reason: RefundReason::HoldExpired,
                ..
            }
        ),
        "{outcome:?}"
    );
    let listed = to_do(&mut conn, clock.now()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].reason, Some(RefundReason::HoldExpired));
    assert_eq!(listed[0].amount, Money::from_cents(450));

    let surplus = payment_id(&mut conn, &payment).await;
    let refund = refund_due_payment(&mut conn, &clock, late.id, surplus, BAS)
        .await
        .unwrap();
    assert!(
        to_do(&mut conn, clock.now()).await.unwrap().is_empty(),
        "a refund being sent is not listed"
    );
    mollie.refuse_refunds(true);
    let failed = send(&mut conn, &mollie, &clock, refund.id).await;
    assert_eq!(failed.state, RefundState::Failed);
    let listed = to_do(&mut conn, clock.now()).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].reason, Some(RefundReason::HoldExpired));
    let (state, error) = listed[0].refund.clone().unwrap();
    assert_eq!(state, RefundState::Failed);
    assert!(error.unwrap().contains("refused"));
    assert!(
        open_of_day(&mut conn, shop.day.id)
            .await
            .unwrap()
            .is_empty(),
        "a sick-day retry leaves refund due payments alone"
    );

    let (order, _) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let accepted = cancel_paid(&mut conn, &clock, order.id, BAS)
        .await
        .unwrap()
        .refunds[0]
        .id;
    let listed = to_do(&mut conn, clock.now()).await.unwrap();
    assert_eq!(listed.len(), 1, "a refund just asked for is on its way");
    clock.advance(orders::UNSENT_AFTER + jiff::SignedDuration::from_secs(1));
    let listed = to_do(&mut conn, clock.now()).await.unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[1].order_id, order.id);
    assert_eq!(listed[1].reason, None);
    assert_eq!(listed[1].refund, Some((RefundState::Requested, None)));

    mollie.refuse_refunds(false);
    send(&mut conn, &mollie, &clock, refund.id).await;
    send(&mut conn, &mollie, &clock, accepted).await;
    assert!(to_do(&mut conn, clock.now()).await.unwrap().is_empty());
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(450)]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refund_due_payment_is_refunded_in_full_or_not_at_all(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = wednesday();
    let mollie = FakePaymentProvider::new();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, _) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let (_, second) = pay_again(&mut conn, &clock, &mollie, &order).await;
    let surplus = payment_id(&mut conn, &second).await;
    let insert = |cents: i64, before: i64| {
        sqlx::query(
            "INSERT INTO refund (payment_id, amount_cents, refunded_before_cents, status,
                requested_by, requested_at, updated_at)
            VALUES ($1, $2, $3, 'requested', 'staff:7', now(), now())",
        )
        .bind(surplus.get())
        .bind(cents)
        .bind(before)
    };
    assert!(insert(449, 0).execute(&mut *conn).await.is_err());
    assert!(insert(450, 1).execute(&mut *conn).await.is_err());
    insert(450, 0).execute(&mut *conn).await.unwrap();
    assert!(insert(450, 0).execute(&mut *conn).await.is_err());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_presses_at_once_ask_for_one_refund(pool: PgPool) {
    let clock = Arc::new(wednesday());
    let mollie = FakePaymentProvider::new();
    let mut conn = pool.acquire().await.unwrap();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, _) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let (_, second) = pay_again(&mut conn, &clock, &mollie, &order).await;
    let surplus = payment_id(&mut conn, &second).await;
    let press = |pool: PgPool, clock: Arc<FakeClock>| async move {
        let mut conn = pool.acquire().await.unwrap();
        refund_due_payment(&mut conn, clock.as_ref(), order.id, surplus, BAS)
            .await
            .unwrap()
    };
    let (a, b) = tokio::join!(
        press(pool.clone(), clock.clone()),
        press(pool.clone(), clock.clone())
    );
    assert_eq!(a.id, b.id);
    assert_eq!(of_order(&mut conn, order.id).await.unwrap().len(), 1);
    send(&mut conn, &mollie, &clock, a.id).await;
    send(&mut conn, &mollie, &clock, b.id).await;
    assert_eq!(mollie.refunds(&second), [Money::from_cents(450)]);
}

/// The fake provider, holding every refund call until released, so a test can act while a
/// send is in progress.
struct Held {
    inner: Arc<FakePaymentProvider>,
    entered: AtomicBool,
    released: AtomicBool,
}

impl Held {
    fn new(inner: Arc<FakePaymentProvider>) -> Self {
        Self {
            inner,
            entered: AtomicBool::new(false),
            released: AtomicBool::new(false),
        }
    }

    async fn wait_until_entered(&self) {
        while !self.entered.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl PaymentProvider for Held {
    fn create_payment<'a>(
        &'a self,
        request: &'a NewPayment,
    ) -> ProviderFuture<'a, domain::CreatedPayment> {
        self.inner.create_payment(request)
    }

    fn get_payment<'a>(
        &'a self,
        id: &'a ProviderPaymentId,
    ) -> ProviderFuture<'a, domain::PaymentSnapshot> {
        self.inner.get_payment(id)
    }

    fn refund<'a>(&'a self, request: &'a RefundRequest) -> ProviderFuture<'a, CreatedRefund> {
        Box::pin(async move {
            self.entered.store(true, Ordering::SeqCst);
            while !self.released.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            self.inner.refund(request).await
        })
    }

    fn list_payment_fees<'a>(
        &'a self,
        cursor: Option<&'a FeeCursor>,
    ) -> ProviderFuture<'a, FeePage> {
        self.inner.list_payment_fees(cursor)
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_tick_leaves_a_refund_a_request_is_sending_alone(pool: PgPool) {
    let clock = Arc::new(wednesday());
    let mollie = Arc::new(FakePaymentProvider::new());
    let mut conn = pool.acquire().await.unwrap();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let refund = cancel_paid(&mut conn, clock.as_ref(), order.id, BAS)
        .await
        .unwrap()
        .refunds[0]
        .id;
    clock.advance(RESUME_AFTER);
    let held = Arc::new(Held::new(Arc::clone(&mollie)));
    let live = tokio::spawn({
        let (pool, held, clock) = (pool.clone(), Arc::clone(&held), Arc::clone(&clock));
        async move {
            let mut conn = pool.acquire().await.unwrap();
            issue(
                &mut conn,
                held.as_ref(),
                clock.as_ref(),
                refund,
                "Terugbetaling",
            )
            .await
            .unwrap()
        }
    });
    held.wait_until_entered().await;

    let listed = resumable(&mut conn, clock.now(), 10).await.unwrap();
    assert_eq!(listed.len(), 1, "still requested while the call runs");
    let skipped = resume(
        &mut conn,
        mollie.as_ref(),
        clock.as_ref(),
        refund,
        "Terugbetaling",
        &(),
    )
    .await
    .unwrap();
    assert_eq!(skipped, None);
    assert!(mollie.refunds(&payment).is_empty());

    held.release();
    let done = live.await.unwrap();
    assert_eq!(done.state, RefundState::Done);
    assert_eq!(done.attempts, 1);
    let after = resume(
        &mut conn,
        mollie.as_ref(),
        clock.as_ref(),
        refund,
        "Terugbetaling",
        &(),
    )
    .await
    .unwrap();
    assert_eq!(after, None);
    assert!(
        resumable(&mut conn, clock.now(), 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(450)]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_press_while_the_tick_sends_waits_and_refunds_once(pool: PgPool) {
    let clock = Arc::new(wednesday());
    let mollie = Arc::new(FakePaymentProvider::new());
    let mut conn = pool.acquire().await.unwrap();
    let shop = open_day(&mut conn, &clock, &saturday()).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, &shop, bread, None).await;
    let (order, payment) = paid(&mut conn, &clock, &shop, bread, &mollie, 1).await;
    let refund = cancel_paid(&mut conn, clock.as_ref(), order.id, BAS)
        .await
        .unwrap()
        .refunds[0]
        .id;
    clock.advance(RESUME_AFTER);
    let held = Arc::new(Held::new(Arc::clone(&mollie)));
    let tick = tokio::spawn({
        let (pool, held, clock) = (pool.clone(), Arc::clone(&held), Arc::clone(&clock));
        async move {
            let mut conn = pool.acquire().await.unwrap();
            resume(
                &mut conn,
                held.as_ref(),
                clock.as_ref(),
                refund,
                "Terugbetaling",
                &(),
            )
            .await
            .unwrap()
        }
    });
    held.wait_until_entered().await;
    let press = tokio::spawn({
        let (pool, mollie, clock) = (pool.clone(), Arc::clone(&mollie), Arc::clone(&clock));
        async move {
            let mut conn = pool.acquire().await.unwrap();
            issue(
                &mut conn,
                mollie.as_ref(),
                clock.as_ref(),
                refund,
                "Terugbetaling",
            )
            .await
            .unwrap()
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!press.is_finished(), "the press waits for the row lock");

    held.release();
    let sent = tick.await.unwrap().unwrap();
    let pressed = press.await.unwrap();
    assert_eq!(sent.state, RefundState::Done);
    assert_eq!(pressed, sent);
    assert_eq!(mollie.refunds(&payment), [Money::from_cents(450)]);
}
