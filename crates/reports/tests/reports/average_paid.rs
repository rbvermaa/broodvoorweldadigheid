use reports::{Granularity, Period, average_paid, donations, sales};
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use testkit::FakeClock;

use crate::common::{
    BREAD, DONATION_LOAF, charity, customer, date, drop_on, on_account_order, paid_order, product,
    refund, sell, ts,
};

fn year() -> Period {
    Period::new(date("2026-01-01"), date("2026-12-31")).unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn drop_summary_excludes_erased_buyers_and_keeps_partial_refunds(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-20T10:00:00Z"));
    let first = drop_on(&mut conn, &clock, "2026-10-24", None).await;
    let second = drop_on(&mut conn, &clock, "2026-10-31", None).await;
    let bread = product(&mut conn, &BREAD).await;
    sell(&mut conn, &first, &[bread]).await;
    sell(&mut conn, &second, &[bread]).await;
    let empty = reports::drop_summary::metrics(&mut conn, &clock, second.day)
        .await
        .unwrap();
    assert_eq!(empty.checkout.orders, 0);
    assert_eq!(empty.returning, 0);
    let earlier = paid_order(&mut conn, &clock, &first, &[(bread, 1, None)]).await;
    let later = paid_order(&mut conn, &clock, &second, &[(bread, 2, None)]).await;
    refund(&mut conn, later.id, 100).await;
    sqlx::query(r#"UPDATE "order" SET customer_id = $1 WHERE id = $2"#)
        .bind(earlier.customer_id.get())
        .bind(later.id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let report = reports::drop_summary::metrics(&mut conn, &clock, second.day)
        .await
        .unwrap();
    assert_eq!((report.returning, report.identified), (1, 1));
    assert_eq!(report.refunds.cents(), 100);
    assert_eq!(report.net.cents(), 990);
    sqlx::query("UPDATE customer SET erased_at = now() WHERE id = $1")
        .bind(earlier.customer_id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let erased = reports::drop_summary::metrics(&mut conn, &clock, second.day)
        .await
        .unwrap();
    assert_eq!((erased.returning, erased.identified), (0, 0));
    assert_eq!(erased.checkout.paid_orders, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_drop_shows_what_customers_paid_per_product(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-20T10:00:00Z"));
    let food_bank = charity(&mut conn, "Voedselbank").await;
    let first = drop_on(&mut conn, &clock, "2026-10-24", Some(food_bank)).await;
    let second = drop_on(&mut conn, &clock, "2026-10-31", None).await;
    let bread = product(&mut conn, &BREAD).await;
    let loaf = product(&mut conn, &DONATION_LOAF).await;
    sell(&mut conn, &first, &[bread, loaf]).await;
    sell(&mut conn, &second, &[bread, loaf]).await;

    paid_order(&mut conn, &clock, &first, &[(loaf, 2, Some(800))]).await;
    paid_order(
        &mut conn,
        &clock,
        &first,
        &[(loaf, 1, Some(301)), (bread, 1, None)],
    )
    .await;
    let partly = paid_order(&mut conn, &clock, &first, &[(loaf, 1, Some(1500))]).await;
    refund(&mut conn, partly.id, 100).await;
    let gone = paid_order(&mut conn, &clock, &first, &[(loaf, 1, Some(300))]).await;
    refund(&mut conn, gone.id, 300).await;
    let business = customer(&mut conn, "zaak@example.org").await;
    on_account_order(
        &mut conn,
        business,
        &first,
        &[(loaf, 10, 400, 9)],
        "2026-10-20T09:00:00Z",
    )
    .await;
    paid_order(&mut conn, &clock, &second, &[(loaf, 1, Some(1000))]).await;

    let summary = average_paid::for_drop(&mut conn, first.day, date("2026-10-24"))
        .await
        .unwrap();
    let names: Vec<_> = summary
        .products
        .iter()
        .map(|p| p.product_name.as_str())
        .collect();
    assert_eq!(names, ["Desem", "Donatiebrood"]);
    let fixed = &summary.products[0];
    assert_eq!(fixed.pieces, 1);
    assert_eq!(fixed.average_paid().cents(), 545);
    assert_eq!(fixed.average_suggested(), None);
    let chosen = &summary.products[1];
    assert_eq!(chosen.pieces, 4);
    // (2 × 800 + 301 + 1500) / 4 = 850.25
    assert_eq!(chosen.average_paid().cents(), 850);
    assert_eq!(chosen.average_suggested().unwrap().cents(), 600);
    assert_eq!((chosen.lowest.cents(), chosen.highest.cents()), (301, 1500));

    let report = average_paid::report(&mut conn, year()).await.unwrap();
    assert_eq!(report.drops.len(), 2);
    assert_eq!(report.drops[0].bake_day_id, first.day);
    assert_eq!(report.drops[0].products, summary.products);
    assert_eq!(report.drops[1].date, date("2026-10-31"));
    assert_eq!(report.drops[1].products[0].average_paid().cents(), 1000);
    let all = &report.products[1];
    assert_eq!(all.pieces, 5);
    // 4401 / 5 = 880.2
    assert_eq!(all.average_paid().cents(), 880);

    let only_second = Period::new(date("2026-10-25"), date("2026-10-31")).unwrap();
    let late = average_paid::report(&mut conn, only_second).await.unwrap();
    assert_eq!(late.drops.len(), 1);
    assert_eq!(late.products.len(), 1);
    assert_eq!(late.products[0].pieces, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_drops_money_matches_the_sales_and_donations_reports(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-20T10:00:00Z"));
    let food_bank = charity(&mut conn, "Voedselbank").await;
    let drop = drop_on(&mut conn, &clock, "2026-10-24", Some(food_bank)).await;
    let bread = product(&mut conn, &BREAD).await;
    let loaf = product(&mut conn, &DONATION_LOAF).await;
    sell(&mut conn, &drop, &[bread, loaf]).await;

    paid_order(&mut conn, &clock, &drop, &[(loaf, 2, Some(800))]).await;
    let partly = paid_order(
        &mut conn,
        &clock,
        &drop,
        &[(loaf, 1, Some(900)), (bread, 1, None)],
    )
    .await;
    refund(&mut conn, partly.id, 100).await;
    let gone = paid_order(&mut conn, &clock, &drop, &[(bread, 1, None)]).await;
    refund(&mut conn, gone.id, 545).await;
    let business = customer(&mut conn, "zaak@example.org").await;
    on_account_order(
        &mut conn,
        business,
        &drop,
        &[(bread, 4, 545, 9)],
        "2026-10-20T09:00:00Z",
    )
    .await;

    let money = average_paid::for_drop(&mut conn, drop.day, date("2026-10-24"))
        .await
        .unwrap()
        .money;
    assert_eq!(money.orders, 4);
    assert_eq!(money.sales.cents(), 1600 + 1445 + 545 + 2180);
    assert_eq!(money.on_account.cents(), 2180);
    assert_eq!(money.refunds.cents(), 645);

    // Every order in the database is on this drop, so the year's sales are the drop's.
    let sold = sales::report(&mut conn, year(), Granularity::Month)
        .await
        .unwrap();
    assert_eq!(money.net().unwrap(), sold.total.gross().unwrap());

    let donated = donations::drops(&mut conn, year()).await.unwrap();
    assert_eq!(donated.len(), 1);
    assert_eq!(money.donations.as_ref(), Some(&donated[0]));
    let donations = money.donations.unwrap();
    assert_eq!(donations.received.cents(), 1600 + 1445 + 545);
    assert_eq!(donations.refunds.cents(), money.refunds.cents());
    assert_eq!(donations.net().unwrap().cents(), 2945);

    let normal = drop_on(&mut conn, &clock, "2026-10-31", None).await;
    sell(&mut conn, &normal, &[bread]).await;
    paid_order(&mut conn, &clock, &normal, &[(bread, 1, None)]).await;
    let plain = average_paid::for_drop(&mut conn, normal.day, date("2026-10-31"))
        .await
        .unwrap();
    assert_eq!(plain.money.sales.cents(), 545);
    assert_eq!(plain.money.donations, None);

    let empty = drop_on(&mut conn, &clock, "2026-11-07", None).await;
    let nothing = average_paid::for_drop(&mut conn, empty.day, date("2026-11-07"))
        .await
        .unwrap();
    assert_eq!(nothing.money.orders, 0);
    assert!(nothing.products.is_empty());
}
