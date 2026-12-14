use super::*;

const PRIVATE_RECIPE: &str = "Intern moederdeeg proef 17";

async fn recipe_variants(shop: &Shop) -> (Drop, ProductId, ProductId) {
    use recipes::{RecipeInput, RecipeKind, recipes as store, rollup};

    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let (recipe, version) = store::create(
        &mut conn,
        &RecipeInput {
            name: PRIVATE_RECIPE.to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    sqlx::query(
        "WITH parts AS (
            INSERT INTO ingredient (name, role, allergens) VALUES
                ('Testmeel', 'flour', ARRAY['cereals_containing_gluten']),
                ('Testwater', 'water', '{}') RETURNING id, role
         )
         INSERT INTO recipe_line (recipe_version_id, position, ingredient_id, bakers_pct_x1000)
         SELECT $1, CASE role WHEN 'flour' THEN 0 ELSE 1 END, id,
            CASE role WHEN 'flour' THEN 100000 ELSE 70000 END FROM parts",
    )
    .bind(version.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let computed = rollup::for_version(&mut conn, version.id).await.unwrap();
    let round = product(&mut conn, &BREAD).await;
    let tin = product(
        &mut conn,
        &Spec {
            name: "Busbrood",
            price: 525,
            ..BREAD
        },
    )
    .await;
    let baker = catalog::products::get(&mut conn, round)
        .await
        .unwrap()
        .approval
        .unwrap()
        .by;
    for (id, max) in [(round, 1), (tin, 5)] {
        store::link_product(&mut conn, recipe.id, id).await.unwrap();
        let linked = catalog::products::get(&mut conn, id).await.unwrap();
        assert!(linked.approval.is_none());
        rollup::approve_product(
            &mut conn,
            id,
            &computed,
            linked.allergen_revision,
            baker,
            shop.clock.as_ref(),
        )
        .await
        .unwrap();
        on_range(&mut conn, drop.day, id, Some(max)).await;
    }
    (drop, round, tin)
}

fn variant_form(menu: &str, id: i64) -> &str {
    let (_, form) = menu.split_once(&format!("id=\"bestel-{id}\"")).unwrap();
    form.split_once("</form>").unwrap().0
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f4_f10_only_products_with_a_shared_recipe_share_a_card(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, tin) = recipe_variants(&shop).await;
    let mut conn = shop.pool.acquire().await.unwrap();
    for name in ["Spelt", "Rogge"] {
        let id = product(&mut conn, &Spec { name, ..BREAD }).await;
        on_range(&mut conn, drop.day, id, Some(3)).await;
    }
    let path = format!("/drops/{}", drop.day.get());
    let (browser, home) = Browser::open(&shop, "/").await;
    let menu = browser.get(&path).await;
    let (_, target) = menu
        .body
        .split_once("hx-disabled-elt=\"#varianten-")
        .unwrap();
    let (id, _) = target.split_once('"').unwrap();
    assert!(menu.body.contains(&format!("id=\"varianten-{id}\"")));
    for page in [&home.body, &menu.body] {
        assert_eq!(page.matches("<article class=\"product-tile").count(), 3);
        assert_eq!(page.matches("data-variants").count(), 1);
        assert!(!page.contains(PRIVATE_RECIPE));
        assert!(!tile_of(page, "Spelt").contains("Rogge"));
        assert!(!tile_of(page, "Rogge").contains("Spelt"));
        let (_, group) = page.split_once("data-variants").unwrap();
        let (group, _) = group.split_once("</article>").unwrap();
        for text in ["Desem", "Busbrood", "€\u{a0}4,50", "€\u{a0}5,25"] {
            assert!(group.contains(text), "{text} missing from {group}");
        }
        let (_, options) = group.split_once("data-variant-options").unwrap();
        for id in [round.get(), tin.get()] {
            assert!(options.split("<input ").skip(1).any(|input| {
                let tag = input.split('>').next().unwrap();
                tag.contains("type=\"radio\"") && tag.contains(&format!("value=\"{id}\""))
            }));
        }
    }
    for (id, price) in [(round.get(), "€\u{a0}4,50"), (tin.get(), "€\u{a0}5,25")] {
        assert!(home.body.contains(&format!("href=\"{path}#product-{id}\"")));
        for element in [
            "product",
            "bestel",
            "melding",
            "variant-name",
            "variant-weight",
        ] {
            assert_eq!(
                menu.body.matches(&format!("id=\"{element}-{id}\"")).count(),
                1
            );
        }
        let form = variant_form(&menu.body, id);
        assert!(form.contains(&format!("name=\"product\" value=\"{id}\"")));
        assert!(form.contains(&format!("name=\"aantal-{id}\"")));
        assert!(form.contains(price), "{form}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f3_f4_refresh_the_menu_when_a_size_disappears_or_is_regrouped(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, tin) = recipe_variants(&shop).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, mut menu) = Browser::open(&shop, &path).await;
    let add = async |menu: &Reply, qty: &str| {
        let key = menu
            .body
            .split_once(r#""X-Menu-Key":""#)
            .unwrap()
            .1
            .split_once('"')
            .unwrap()
            .0;
        browser
            .send(
                Request::post(format!("{path}/mandje"))
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .header("sec-fetch-site", "same-origin")
                    .header("hx-request", "true")
                    .header("x-menu-key", key),
                Body::from(form(&[
                    ("product", &round.get().to_string()),
                    (&format!("aantal-{}", round.get()), qty),
                ])),
            )
            .await
    };
    let unchanged = add(&menu, "1").await;
    assert!(unchanged.header("hx-retarget").is_empty());
    assert!(
        unchanged
            .body
            .contains(&format!("variant-label-{}", round.get()))
    );
    for sql in [
        "UPDATE product SET recipe_id = NULL WHERE id = $1",
        "UPDATE product SET sold_online = false WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(tin.get())
            .execute(&shop.pool)
            .await
            .unwrap();
        menu = add(&menu, "42").await;
        assert_eq!(menu.status, StatusCode::OK);
        assert_eq!(menu.header("hx-retarget"), "body");
        assert_eq!(menu.header("hx-reswap"), "innerHTML");
        assert!(menu.body.contains("alert-error"));
        assert!(variant_form(&menu.body, round.get()).contains("value=\"42\""));
        assert!(add(&menu, "1").await.header("hx-retarget").is_empty());
    }
    assert!(!menu.body.contains("data-variants"));
    assert!(menu.body.contains(&dutch_count("product-in-cart", 1)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f4_a_changed_menu_preserves_the_partial_reorder_warning(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, tin) = recipe_variants(&shop).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, round, "1", None).await;
    browser.add(drop.day, tin, "1", None).await;
    let checked = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(checked.status, StatusCode::SEE_OTHER);
    shop.mollie.pay(&fake(1));
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    let old = browser.get(&path).await;
    let key = old
        .body
        .split_once(r#""X-Menu-Key":""#)
        .unwrap()
        .1
        .split_once('"')
        .unwrap()
        .0;
    sqlx::query("UPDATE product SET sold_online = false WHERE id = $1")
        .bind(round.get())
        .execute(&shop.pool)
        .await
        .unwrap();
    let reply = browser
        .send(
            Request::post(format!("{path}/opnieuw"))
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("sec-fetch-site", "same-origin")
                .header("hx-request", "true")
                .header("x-menu-key", key),
            Body::empty(),
        )
        .await;
    assert_eq!(reply.header("hx-retarget"), "body");
    assert!(reply.body.contains(&dutch("again-filled")));
    assert!(
        reply.body.contains("Desem bakken we deze keer niet."),
        "{}",
        reply.body
    );
    assert!(reply.body.contains(&dutch_count("product-in-cart", 1)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f4_f10_cart_refreshes_only_approved_variant_declarations(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, _) = recipe_variants(&shop).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, menu) = Browser::open(&shop, &path).await;
    let id = format!("allergenen-{}", round.get());
    assert!(menu.body.contains(&format!(r#"id="{id}""#)));
    sqlx::query("UPDATE company SET may_contain = '{nuts}'")
        .execute(&shop.pool)
        .await
        .unwrap();
    let pending = browser.add(drop.day, round, "1", None).await;
    let declaration = oob(&pending.body, "div", &id);
    assert!(
        declaration.contains(&dutch("product-allergens-pending")),
        "{declaration}"
    );
    assert!(!declaration.contains(&dutch("allergen-nuts")));
    assert!(!declaration.contains("Testmeel"));
    sqlx::query("UPDATE company SET may_contain_approved_by = (SELECT id FROM staff_user LIMIT 1), may_contain_approved_at = now()")
        .execute(&shop.pool).await.unwrap();
    let approved = browser.add(drop.day, round, "1", None).await;
    let declaration = oob(&approved.body, "div", &id);
    assert!(
        declaration.contains(&dutch("allergen-nuts")),
        "{declaration}"
    );
    assert!(declaration.contains("Testmeel"), "{declaration}");
    assert!(!declaration.contains(&dutch("product-allergens-pending")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f3_f4_cart_refreshes_the_variant_price_and_stock_after_a_rejected_add(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, tin) = recipe_variants(&shop).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, menu) = Browser::open(&shop, &path).await;
    let label = format!("variant-label-{}", round.get());
    let stock = format!("voorraad-{}", round.get());
    assert!(menu.body.contains(&format!("id=\"{label}\"")));
    assert!(menu.body.contains(&format!("id=\"{stock}\"")));
    let mut conn = shop.pool.acquire().await.unwrap();
    sqlx::query(
        "UPDATE product SET price_incl_cents = 625, name_nl = 'Rond brood', unit_weight_g = 750
         WHERE id = $1",
    )
    .bind(round.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    on_range(&mut conn, drop.day, round, Some(0)).await;
    let reply = browser.add(drop.day, round, "1", None).await;
    let choice = oob(&reply.body, "label", &label);
    assert!(choice.contains("€\u{a0}6,25"), "{choice}");
    assert!(choice.contains(&dutch("product-sold-out")));
    assert!(choice.contains("Rond brood") && choice.contains("750 g"));
    let name = oob(&reply.body, "h3", &format!("variant-name-{}", round.get()));
    let weight = oob(&reply.body, "p", &format!("variant-weight-{}", round.get()));
    assert!(name.contains("Rond brood"), "{name}");
    assert!(weight.contains("750 g"), "{weight}");
    assert!(oob(&reply.body, "p", &stock).contains(&dutch("product-sold-out")));
    assert!(!reply.body.contains(&format!("variant-label-{}", tin.get())));
    assert!(!reply.body.contains(&format!("variant-name-{}", tin.get())));
    assert!(
        !reply
            .body
            .contains(&format!("variant-weight-{}", tin.get()))
    );
    assert!(!reply.body.contains(&format!("voorraad-{}", tin.get())));
    assert!(oob(&reply.body, "div", &format!("melding-{}", round.get())).contains("alert-error"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f3_f4_order_again_refreshes_only_existing_variant_labels(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, tin) = recipe_variants(&shop).await;
    let mut conn = shop.pool.acquire().await.unwrap();
    let single = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, single, None).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    let single_added = browser.add(drop.day, single, "1", None).await;
    assert!(!single_added.body.contains("variant-label-"));
    browser.add(drop.day, round, "1", None).await;
    browser.add(drop.day, tin, "2", None).await;
    let checked = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(checked.status, StatusCode::SEE_OTHER, "{}", checked.body);
    shop.mollie.pay(&fake(1));
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    sqlx::query("UPDATE product SET name_nl = 'Busbrood klein', unit_weight_g = 600 WHERE id = $1")
        .bind(tin.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let reply = browser
        .post(&format!("{path}/opnieuw"), &[], true, true)
        .await;
    let sold = oob(
        &reply.body,
        "label",
        &format!("variant-label-{}", round.get()),
    );
    assert!(sold.contains(&dutch("product-sold-out")), "{sold}");
    let available = oob(
        &reply.body,
        "label",
        &format!("variant-label-{}", tin.get()),
    );
    assert!(!available.contains(&dutch("product-sold-out")));
    assert!(available.contains("Busbrood klein") && available.contains("600 g"));
    let name = oob(&reply.body, "h3", &format!("variant-name-{}", tin.get()));
    let weight = oob(&reply.body, "p", &format!("variant-weight-{}", tin.get()));
    assert!(name.contains("Busbrood klein"), "{name}");
    assert!(weight.contains("600 g"), "{weight}");
    let stock = oob(&reply.body, "p", &format!("voorraad-{}", tin.get()));
    assert!(
        stock.contains(&dutch_count("product-remaining", 3)),
        "{stock}"
    );
    for element in ["variant-label", "variant-name", "variant-weight"] {
        assert!(!reply.body.contains(&format!("{element}-{}", single.get())));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f3_f4_recipe_variants_keep_separate_basket_lines_and_stock(pool: PgPool) {
    let shop = shop(pool);
    let (drop, round, tin) = recipe_variants(&shop).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, round, "1", None).await;
    let added = browser.add(drop.day, tin, "2", None).await;
    let cart = panel(&added.body);
    let page = browser.get(&path).await;
    for (id, qty) in [(round.get(), 1), (tin.get(), 2)] {
        assert!(cart.contains(&format!("name=\"aantal-{id}\" value=\"0\"")));
        let form = variant_form(&page.body, id);
        assert!(
            form.contains(&dutch_count("product-in-cart", qty)),
            "{form}"
        );
    }
    assert!(cart.contains("€\u{a0}15,00"), "{cart}");
    let checked = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(checked.status, StatusCode::SEE_OTHER, "{}", checked.body);
    assert_eq!(shop.mollie.created()[0].amount, Money::from_cents(1500));

    let (_, menu) = Browser::open(&shop, &path).await;
    assert_eq!(
        menu.body.matches("<article class=\"product-tile").count(),
        1
    );
    assert!(menu.body.contains("data-variants"));
    assert!(menu.body.contains(&dutch("product-sold-out")));
    assert!(
        !menu
            .body
            .contains(&format!("name=\"aantal-{}\"", round.get()))
    );
    assert!(
        menu.body
            .contains(&format!("name=\"aantal-{}\"", tin.get()))
    );
}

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
