use super::*;

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn editing_a_reserved_order_excludes_only_its_own_hold(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    sqlx::query("UPDATE pickup_slot SET max_orders = 1")
        .execute(&mut *conn)
        .await
        .unwrap();
    let path = format!("/drops/{}", drop.day.get());
    let (first, _) = Browser::open(&shop, &path).await;
    let (other, _) = Browser::open(&shop, &path).await;
    first.add(drop.day, bread, "2", None).await;
    other.add(drop.day, bread, "2", None).await;
    shop.mollie.set_down(true);
    let refused = first.checkout(drop.day, &drop.slot).await;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    let active = format!("name=\"ophaalmoment\" value=\"{}\" checked>", drop.slot);
    assert!(refused.body.contains(&active), "{}", refused.body);
    let held = only_order(&shop.pool).await;
    shop.mollie.set_down(false);
    let checkout = checkout_path(&drop);
    let change = format!("{}:1", bread.get());
    let fields = [
        ("wijzig", change.as_str()),
        ("ophaalmoment", drop.slot.as_str()),
    ];
    let blocked = other.post(&checkout, &fields, false, true).await;
    assert_eq!(blocked.status, StatusCode::UNPROCESSABLE_ENTITY);
    let disabled = format!("value=\"{}\" checked disabled>", drop.slot);
    assert!(blocked.body.contains(&disabled));
    let edited = first.post(&checkout, &fields, false, true).await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert!(edited.body.contains(&active), "{}", edited.body);
    assert_eq!(
        only_order(&shop.pool).await.status,
        OrderStatus::PendingPayment
    );
    assert_eq!(
        first.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        orders::order::get(&mut conn, held.id).await.unwrap().status,
        OrderStatus::Cancelled
    );
    assert_eq!(shop.mollie.created()[0].amount, Money::from_cents(450));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_preview_links_to_its_loaf_and_only_shows_public_photos(pool: PgPool) {
    use catalog::showcase::{Crop, Kind, photo_edits, save_cropped_photo};

    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(5)).await;
    let path = format!("/drops/{}", drop.day.get());
    let id = bread.get();
    let (_, home) = Browser::open(&shop, "/").await;
    assert!(home.body.contains(&format!("href=\"{path}#menu\"")));
    assert!(home.body.contains(&format!("href=\"{path}#product-{id}\"")));
    assert!(home.body.contains("800 g"));
    let photo = format!("{path}/foto/{id}/loaf");
    assert!(!home.body.contains(&photo));
    catalog::showcase::describe(&mut conn, bread, "Friszuur", "Knapperig")
        .await
        .unwrap();
    save_cropped_photo(
        &mut conn,
        bread,
        Kind::Loaf,
        b"large",
        b"small",
        Some(b"private original"),
        Crop {
            width: 5000,
            ..Crop::default()
        },
    )
    .await
    .unwrap();
    let revision = photo_edits(&mut conn, bread).await.unwrap()[&Kind::Loaf].revision;
    let source = format!("/staff/products/{id}/photos/loaf/source/{revision}");
    let (browser, menu) = Browser::open(&shop, &path).await;
    for text in [
        "Friszuur",
        "Knapperig",
        &format!("src=\"{photo}/small?v={revision}\""),
        &format!("href=\"{photo}/large?v={revision}\""),
    ] {
        assert!(menu.body.contains(text), "{text}: {}", menu.body);
    }
    assert!(!menu.body.contains(&format!("{path}/foto/{id}/crumb")));
    assert!(!menu.body.contains(&format!("{photo}/source")));
    assert!(!menu.body.contains(&source));
    for url in [
        format!("{photo}/source"),
        format!("{photo}/source/{revision}"),
    ] {
        assert_eq!(browser.get(&url).await.status, StatusCode::NOT_FOUND);
    }
    let private = browser.get(&source).await;
    assert_eq!(private.status, StatusCode::SEE_OTHER);
    assert_ne!(private.header(CONTENT_TYPE), "image/jpeg");
    assert!(!private.body.contains("private original"));
    browser.add(drop.day, bread, "1", None).await;
    assert!(!browser.cookie().is_empty());
    for size in ["small", "large"] {
        let reply = browser.get(&format!("{photo}/{size}")).await;
        assert_eq!(reply.header(CONTENT_TYPE), "image/jpeg");
        assert_eq!(reply.header(CACHE_CONTROL), "public, max-age=300");
        assert!(!reply.headers.contains_key(SET_COOKIE));
        assert_eq!(reply.body, size);
    }
    catalog::showcase::recrop(
        &mut conn,
        bread,
        Kind::Loaf,
        revision,
        b"right",
        b"right thumbnail",
        Crop {
            x: 5000,
            width: 5000,
            ..Crop::default()
        },
    )
    .await
    .unwrap();
    let updated = photo_edits(&mut conn, bread).await.unwrap()[&Kind::Loaf].revision;
    assert_ne!(updated, revision);
    let url = format!("{photo}/small?v={updated}");
    assert!(browser.get(&path).await.body.contains(&url));
    assert_eq!(browser.get(&url).await.body, "right thumbnail");
    sqlx::query("UPDATE product SET active = false WHERE id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await
        .unwrap();
    let hidden = browser.get(&format!("{photo}/large")).await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    assert!(!hidden.headers.contains_key(SET_COOKIE));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn stock_conflict_offers_an_edit_without_charging_or_losing_choices(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let charity = charity(&mut conn, "Voedselbank").await;
    let drop = open_drop(&mut conn, &saturday(Some(charity), true)).await;
    let bread = product(
        &mut conn,
        &Spec {
            pwyw: Some((300, 1000)),
            ..BREAD
        },
    )
    .await;
    sliceable(&mut conn, bread).await;
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    let id = bread.get();
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser
        .post(
            &format!("{path}/mandje"),
            &[
                ("product", &id.to_string()),
                (&format!("aantal-{id}"), "2"),
                (&format!("prijs-{id}"), "6,50"),
                (&format!("gesneden-{id}"), "ja"),
            ],
            false,
            true,
        )
        .await;
    let (other, _) = Browser::open(&shop, &path).await;
    other.add(drop.day, bread, "1", Some("4,50")).await;
    assert_eq!(
        checkout_as(&other, &drop, "two@example.org").await.status,
        StatusCode::SEE_OTHER
    );
    let submit = format!("{path}/bestellen");
    let mut pairs = vec![
        ("naam", "Test Klant"),
        ("email", "one@example.org"),
        ("opmerking", "Later"),
        ("donatie", "bewaren"),
        ("ophaalmoment", drop.slot.as_str()),
    ];
    let limited = browser.post(&submit, &pairs, false, true).await;
    assert_eq!(limited.status, StatusCode::UNPROCESSABLE_ENTITY);
    let default_submit = limited
        .body
        .split("<button ")
        .filter_map(|button| button.split_once('>'))
        .map(|(attributes, _)| attributes)
        .find(|attrs| attrs.contains("type=\"submit\"") && attrs.contains("form=\"afrekenen\""))
        .unwrap();
    assert!(!default_submit.contains("formaction="), "{default_submit}");
    let change = format!("{id}:1");
    assert!(
        limited
            .body
            .contains(&format!("name=\"wijzig\" value=\"{change}\""))
    );
    pairs.push(("wijzig", &change));
    let edited = browser
        .post(&checkout_path(&drop), &pairs, false, true)
        .await;
    assert_eq!(edited.status, StatusCode::OK);
    for text in [
        "1 × Desem, gesneden",
        "€\u{a0}6,50",
        "one@example.org",
        "Test Klant",
        "Later",
        "value=\"bewaren\" selected",
        &format!("value=\"{}\" checked", drop.slot),
    ] {
        assert!(edited.body.contains(text), "{text}: {}", edited.body);
    }
    assert_eq!(shop.mollie.created().len(), 1);
    pairs.pop();
    assert_eq!(
        browser.post(&submit, &pairs, false, true).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(shop.mollie.created()[1].amount, Money::from_cents(650));
}
