use super::*;
use domain::PaymentMethod;

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_previews_share_a_per_client_limit_separate_from_payment(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "2", None).await;
    let path = checkout_path(&drop);
    let change = format!("{}:1", bread.get());
    let edit = [("wijzig", change.as_str())];
    shop.mollie.set_methods(vec![PaymentMethod::Wero]);
    assert!(browser.get(&path).await.body.contains("Wero"));
    let changed = browser.post(&path, &edit, false, true).await;
    assert_eq!(changed.status, StatusCode::OK);
    for _ in 2..server::shop::PREVIEW_BURST {
        let reply = browser.post(&path, &[], false, false).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    let blocked = browser.get(&path).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(blocked.headers.contains_key("retry-after"));
    let blocked = browser.post(&path, &edit, false, true).await;
    assert_eq!(blocked.status, StatusCode::TOO_MANY_REQUESTS);
    let mut other = Request::get(path)
        .header(COOKIE, browser.cookie())
        .body(Body::empty())
        .unwrap();
    other.extensions_mut().insert(ConnectInfo(
        "192.0.2.11:5000".parse::<SocketAddr>().unwrap(),
    ));
    let response = shop.app.clone().oneshot(other).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    shop.mollie.set_methods(vec![PaymentMethod::Bancontact]);
    let paid = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(paid.status, StatusCode::SEE_OTHER);
    let created = shop.mollie.created();
    assert_eq!(created[0].methods, [PaymentMethod::Bancontact]);
    assert_eq!(created[0].amount, Money::from_cents(450));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn rejected_create_retries_with_a_fresh_key_and_current_methods(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    shop.mollie.set_methods(vec![PaymentMethod::Ideal]);
    shop.mollie.reject_next_payment();
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let held = only_order(&shop.pool).await;
    shop.mollie.set_methods(vec![PaymentMethod::Bancontact]);
    shop.mollie.lose_next_payment_answer();
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    shop.mollie.set_methods(vec![PaymentMethod::CreditCard]);
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let requests = shop.mollie.created();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].methods, [PaymentMethod::Bancontact]);
    assert_ne!(
        requests[0].idempotency_key.as_ref().unwrap().as_str(),
        format!("order-{}-payment", held.id.get())
    );
    assert_eq!(
        only_order(&shop.pool).await.hold_expires_at,
        held.hold_expires_at
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn failed_webhook_calls_are_counted_per_amsterdam_date(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let clock = shop.clock.as_ref();
    clock.set(ts("2026-10-28T22:59:59Z"));
    shop.mollie.set_down(true);
    assert_eq!(webhook(&shop, "bad").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        webhook(&shop, "id=tr_unknown1").await.status,
        StatusCode::OK
    );
    assert!(
        server::shop::recover_payments(&restarted(&shop))
            .await
            .is_err()
    );
    for _ in 0..2 {
        assert_eq!(
            webhook(&shop, "id=tr_fake1").await.status,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    let failures = orders::failed_webhooks_yesterday;
    assert_eq!(failures(&mut conn, clock).await.unwrap(), 0);
    clock.set(ts("2026-10-28T23:00:00Z"));
    assert_eq!(
        webhook(&shop, "id=tr_fake1").await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    shop.mollie.set_down(false);
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    assert_eq!(failures(&mut conn, clock).await.unwrap(), 2);
    clock.set(ts("2026-10-29T23:00:00Z"));
    assert_eq!(failures(&mut conn, clock).await.unwrap(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn method_timeout_keeps_checkout_open_without_promising_a_payment_method(pool: PgPool) {
    let mut shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let provider = Arc::new(SlowMollie {
        inner: FakePaymentProvider::new(),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        slow_methods: true,
    });
    shop.app = server::router(restarted(&shop).with_payments(provider.clone()));
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.get(&format!("{path}/afrekenen")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(&dutch("checkout-pay-unknown")));
    assert!(!reply.body.contains("Bancontact"));
    assert!(!reply.body.contains("form=\"afrekenen\" disabled"));
    provider.release.notify_one();
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    assert!(provider.inner.created()[0].methods.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn retry_after_a_lost_reply_keeps_the_same_methods_and_provider_payment(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    shop.mollie.set_methods(vec![PaymentMethod::Ideal]);
    shop.mollie.lose_next_payment_answer();
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let order = only_order(&shop.pool).await;
    assert!(
        orders::payments_of(&mut conn, order.id)
            .await
            .unwrap()
            .is_empty()
    );
    shop.mollie.set_methods(vec![PaymentMethod::Bancontact]);
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(shop.mollie.created().len(), 1);
    assert_eq!(shop.mollie.created()[0].methods, [PaymentMethod::Ideal]);
    assert_eq!(
        orders::payments_of(&mut conn, order.id).await.unwrap()[0].reference,
        "tr_fake1"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn operations_flags_a_stalled_checkout_until_payment_starts_or_the_hold_expires(
    pool: PgPool,
) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    let path = format!("/drops/{}", drop.day.get());
    let (first, _) = Browser::open(&shop, &path).await;
    let (second, _) = Browser::open(&shop, &path).await;
    first.add(drop.day, bread, "1", None).await;
    second.add(drop.day, bread, "1", None).await;
    shop.mollie.set_down(true);
    assert_eq!(
        first.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let order = only_order(&shop.pool).await;
    assert_eq!(
        checkout_as(&second, &drop, "two@example.org").await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let overview = jobs::operations::overview;
    assert_eq!(
        overview(&mut conn, shop.clock.as_ref())
            .await
            .unwrap()
            .issues(),
        0
    );
    shop.clock.advance(orders::OPEN_GRACE);
    let stalled = overview(&mut conn, shop.clock.as_ref()).await.unwrap();
    assert_eq!(stalled.issues(), 2);
    assert!(stalled.unresolved.is_empty());
    shop.mollie.set_down(false);
    assert_eq!(
        first.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let started = overview(&mut conn, shop.clock.as_ref()).await.unwrap();
    assert_eq!(started.issues(), 1);
    assert!(started.unresolved.is_empty());
    shop.clock.advance(SignedDuration::from_mins(14));
    let expired = overview(&mut conn, shop.clock.as_ref()).await.unwrap();
    assert_eq!(expired.issues(), 1);
    assert_eq!(expired.unresolved, [order.id]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_rechecks_methods_on_submit_and_on_retry(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, bread, "1", None).await;
    let checkout = format!("{path}/afrekenen");
    shop.mollie.set_down(true);
    let unknown = browser.get(&checkout).await;
    assert!(unknown.body.contains(&dutch("checkout-pay-unknown")));
    shop.mollie.set_down(false);
    shop.mollie.set_methods(vec![]);
    let empty = browser.get(&checkout).await;
    assert!(empty.body.contains(&dutch("checkout-pay-none")));
    assert!(empty.body.contains("form=\"afrekenen\" disabled"));
    shop.mollie.set_methods(vec![PaymentMethod::Wero]);
    let one = browser.get(&checkout).await;
    assert!(one.body.contains("Wero"));
    assert!(!one.body.contains("Bancontact"));
    shop.mollie.set_methods(vec![]);
    let blocked = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(blocked.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(blocked.body.contains("form=\"afrekenen\" disabled"));
    assert!(blocked.body.contains(&dutch("checkout-pay-none")));
    assert!(!blocked.body.contains(&dutch("checkout-pay-unknown")));
    assert!(shop.mollie.created().is_empty());
    shop.mollie.set_methods(vec![PaymentMethod::Bancontact]);
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        shop.mollie.created()[0].methods,
        [PaymentMethod::Bancontact]
    );
    let order = only_order(&shop.pool).await;
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;
    let page = format!("/bestelling/{}", token_of(&shop.pool, order.id).await);
    shop.mollie.set_methods(vec![]);
    assert_eq!(
        pay_again(&browser, &page).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(shop.mollie.created().len(), 1);
    shop.mollie.set_methods(vec![PaymentMethod::CreditCard]);
    assert_eq!(
        pay_again(&browser, &page).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        shop.mollie.created()[1].methods,
        [PaymentMethod::CreditCard]
    );
    assert_eq!(
        only_order(&shop.pool).await.hold_expires_at,
        order.hold_expires_at
    );
    let metrics = orders::checkout_metrics(&mut conn, shop.clock.as_ref(), drop.day)
        .await
        .unwrap();
    assert_eq!(
        (
            metrics.orders,
            metrics.payment_attempts,
            metrics.failed_attempts
        ),
        (1, 2, 1)
    );
    sqlx::query("UPDATE checkout_stats SET submissions = NULL, stock_conflicts = NULL")
        .execute(&mut *conn)
        .await
        .unwrap();
    let historical = orders::checkout_metrics(&mut conn, shop.clock.as_ref(), drop.day)
        .await
        .unwrap();
    assert_eq!(
        (historical.submissions, historical.stock_conflicts),
        (None, None)
    );
}

fn restarted(shop: &Shop) -> AppState {
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "PUBLIC_URL" => Some(PUBLIC_URL.to_string()),
        _ => None,
    })
    .unwrap();
    AppState::new(shop.pool.clone(), Translator::dutch().unwrap(), config)
        .with_clock(shop.clock.clone())
        .with_payments(shop.mollie.clone())
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn restart_recovers_a_payment_without_webhook_or_return_visit(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let cause = charity(&mut conn, "Voedselbank").await;
    let drop = open_drop(&mut conn, &saturday(Some(cause), true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let order = only_order(&shop.pool).await;
    let metrics = orders::checkout_metrics(&mut conn, shop.clock.as_ref(), drop.day)
        .await
        .unwrap();
    assert_eq!(metrics.submissions, Some(1));
    assert_eq!(
        (metrics.orders, metrics.paid_orders, metrics.active_holds),
        (1, 0, 1)
    );
    assert_eq!(metrics.held_out_at, Some(order.created_at));
    assert_eq!(metrics.sold_out_at, None);
    shop.clock.advance(SignedDuration::from_mins(14));
    assert_eq!(
        orders::unresolved_payments(&mut conn, shop.clock.as_ref())
            .await
            .unwrap(),
        [order.id]
    );
    shop.mollie.pay(&fake(1));
    let state = restarted(&shop);
    server::shop::recover_payments(&state).await.unwrap();
    report(&shop, 1).await;
    server::shop::recheck_order(&state, order.id).await.unwrap();
    assert!(
        orders::unresolved_payments(&mut conn, shop.clock.as_ref())
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);
    assert_eq!(
        orders::allocations(&mut conn, order.id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(outbox(&shop.pool).await.len(), 1);
    let metrics = orders::checkout_metrics(&mut conn, shop.clock.as_ref(), drop.day)
        .await
        .unwrap();
    assert_eq!(
        (metrics.orders, metrics.paid_orders, metrics.active_holds),
        (1, 1, 0)
    );
    assert_eq!(metrics.sold_out_at, Some(ts("2026-10-28T12:14:00Z")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn recovering_after_resale_keeps_the_last_loaf_with_its_new_buyer(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let path = format!("/drops/{}", drop.day.get());
    let (first, _) = Browser::open(&shop, &path).await;
    let (second, _) = Browser::open(&shop, &path).await;
    first.add(drop.day, bread, "1", None).await;
    second.add(drop.day, bread, "1", None).await;
    assert_eq!(
        first.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let old = only_order(&shop.pool).await;
    assert_eq!(
        checkout_as(&second, &drop, "two@example.org").await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    shop.clock.advance(SignedDuration::from_mins(16));
    orders::release_expired_holds(&mut conn, shop.clock.as_ref())
        .await
        .unwrap();
    assert_eq!(
        checkout_as(&second, &drop, "two@example.org").await.status,
        StatusCode::SEE_OTHER
    );
    shop.mollie.pay(&fake(2));
    report(&shop, 2).await;
    shop.mollie.pay(&fake(1));
    let state = restarted(&shop);
    server::shop::recover_payments(&state).await.unwrap();
    let payments = orders::payments_of(&mut conn, old.id).await.unwrap();
    assert_eq!(payments[0].refund_reason, Some(RefundReason::HoldExpired));
    let metrics = orders::checkout_metrics(&mut conn, shop.clock.as_ref(), drop.day)
        .await
        .unwrap();
    assert_eq!(metrics.stock_conflicts, Some(1));
    assert_eq!(metrics.submissions, Some(3));
    assert_eq!(
        (metrics.orders, metrics.paid_orders, metrics.expired_holds),
        (2, 1, 1)
    );
}
