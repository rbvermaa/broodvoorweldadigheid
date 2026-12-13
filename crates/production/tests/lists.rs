#![forbid(unsafe_code)]

use std::fmt::Write as _;

use bakedays::{
    BakeDayProduct, BakeDayStatus, ExtraInput, NewBakeDay, PickupSlotInput, Purpose, Schedule,
    days, extras, range,
};
use domain::{
    BakeDayId, IngredientId, PickupLocationId, PickupSlotId, ProductId, RecipeId, RecipeVersionId,
    StaffUserId,
};
use jiff::Timestamp;
use orders::audit::Actor;
use orders::{Cart, CustomerInput, Order, OrderedBy, Orders, PaymentReceived};
use production::batches::{self, Adjustment};
use production::needs::Basis;
use production::{
    IngredientNeeds, PickupList, ProductionList, ingredient_needs, pickup_list, production_list,
};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, RecipeInput, RecipeKind,
    ingredients, recipes as store,
};
use sqlx::PgConnection;
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use testkit::FakeClock;

const DE_PROEF: PickupLocationId = PickupLocationId::new(1);
const BAKER: StaffUserId = StaffUserId::new(3);

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

struct Shop {
    day: BakeDayId,
    first: PickupSlotId,
    second: PickupSlotId,
}

/// Saturday 31 October 2026, opening on 1 October once [`on_range`] gives it something
/// to order, with a second slot 12:00–13:00.
async fn shop(conn: &mut PgConnection, date: &str) -> Shop {
    let date: jiff::civil::Date = date.parse().unwrap();
    let day = days::create(
        conn,
        &NewBakeDay {
            date,
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap();
    days::update_schedule(
        conn,
        day.id,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-10-01T00:00:00Z")),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap();
    let first = days::list_slots(conn, day.id).await.unwrap()[0];
    let second = days::add_slot(
        conn,
        day.id,
        DE_PROEF,
        &PickupSlotInput {
            starts_at: first.ends_at,
            ends_at: first.ends_at + jiff::SignedDuration::from_hours(1),
            max_orders: None,
        },
    )
    .await
    .unwrap();
    Shop {
        day: day.id,
        first: first.id,
        second,
    }
}

async fn unapproved(conn: &mut PgConnection, name: &str, sold_online: bool) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ($1, 450, 9, 800, 900, $2) RETURNING id",
    )
    .bind(name)
    .bind(sold_online)
    .fetch_one(conn)
    .await
    .unwrap();
    ProductId::new(id)
}

async fn product(conn: &mut PgConnection, name: &str, sold_online: bool) -> ProductId {
    let id = unapproved(conn, name, sold_online).await;
    approve(conn, id).await;
    id
}

/// Links the recipe first: linking clears an approval (ADR 0037).
async fn linked_product(
    conn: &mut PgConnection,
    name: &str,
    sold_online: bool,
    recipe: RecipeId,
) -> ProductId {
    let id = unapproved(conn, name, sold_online).await;
    store::link_product(conn, recipe, id).await.unwrap();
    approve(conn, id).await;
    id
}

async fn approve(conn: &mut PgConnection, id: ProductId) {
    sqlx::query(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
            may_contain_approved_at = '2026-08-01T10:00:00Z')
         UPDATE product SET allergens_approved_by = (SELECT id FROM baker),
            allergens_approved_at = '2026-10-01T10:00:00Z'
         WHERE id = $1",
    )
    .bind(id.get())
    .execute(conn)
    .await
    .unwrap();
}

async fn on_range(conn: &mut PgConnection, day: BakeDayId, product_id: ProductId) {
    range::set_product(
        conn,
        day,
        &BakeDayProduct {
            product_id,
            max_qty: None,
        },
    )
    .await
    .unwrap();
    open_when_ready(conn, day).await;
}

async fn order(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &Shop,
    slot: PickupSlotId,
    name: &str,
    phone: Option<&str>,
    lines: &[(ProductId, u32)],
) -> Order {
    let mut cart = Cart::new(shop.day);
    for &(product, qty) in lines {
        cart.set(product, qty, None).unwrap();
    }
    let customer = CustomerInput {
        email: format!("{}@example.org", name.to_lowercase().replace(' ', ".")),
        name: name.to_owned(),
        phone: phone.map(str::to_owned),
        marketing_opt_in: false,
    };
    orders::checkout(conn, clock, &cart, &customer, slot, OrderedBy::Guest)
        .await
        .unwrap()
}

async fn paid(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &Shop,
    slot: PickupSlotId,
    name: &str,
    phone: Option<&str>,
    lines: &[(ProductId, u32)],
) -> Order {
    let order = order(conn, clock, shop, slot, name, phone, lines).await;
    let payment = PaymentReceived {
        reference: format!("tr_{}", order.id.get()),
        amount: order.total,
    };
    orders::mark_paid(conn, clock, order.id, &payment)
        .await
        .unwrap();
    order
}

async fn extra(
    conn: &mut PgConnection,
    clock: &FakeClock,
    shop: &Shop,
    product: ProductId,
    qty: u32,
    purpose: Purpose,
) {
    extras::add(
        conn,
        shop.day,
        product,
        &ExtraInput {
            qty,
            purpose,
            note: None,
        },
        &Orders::new(clock),
    )
    .await
    .unwrap();
}

fn production_table(list: &ProductionList) -> String {
    let mut out = format!("{}\n", list.day.date);
    for p in &list.products {
        let e = p.extras;
        writeln!(
            out,
            "{}: ordered {} freezer {} sumup {} samples {} other {} -> bake {}",
            p.name,
            p.ordered,
            e.freezer,
            e.sumup,
            e.samples,
            e.other,
            p.to_bake()
        )
        .unwrap();
    }
    out
}

fn pickup_table(list: &PickupList) -> String {
    let mut out = format!("{}\n", list.day.date);
    for slot in &list.slots {
        writeln!(
            out,
            "{} – {} {}",
            slot.slot.starts_at, slot.slot.ends_at, slot.location
        )
        .unwrap();
        for o in &slot.orders {
            let lines: Vec<String> = o
                .lines
                .iter()
                .map(|l| format!("{}x {}", l.qty, l.name))
                .collect();
            writeln!(
                out,
                "  [{}] {} {} {} {} {}: {}",
                if o.picked_up { "x" } else { " " },
                o.number,
                o.customer_name,
                o.customer_phone.as_deref().unwrap_or("-"),
                o.status,
                o.payment_mode,
                lines.join(", ")
            )
            .unwrap();
        }
    }
    out
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_production_list_counts_firm_orders_and_extras(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let other_day = self::shop(&mut conn, "2026-11-07").await;
    let desem = product(&mut conn, "Desem", true).await;
    let koekjes = product(&mut conn, "koekjes", true).await;
    let spelt = product(&mut conn, "Spelt", true).await;
    let granola = product(&mut conn, "Granola", false).await;
    on_range(&mut conn, shop.day, desem).await;
    on_range(&mut conn, shop.day, koekjes).await;
    on_range(&mut conn, shop.day, spelt).await;
    on_range(&mut conn, other_day.day, desem).await;

    paid(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Anna Test",
        None,
        &[(desem, 2), (koekjes, 3)],
    )
    .await;
    let picked = paid(
        &mut conn,
        &clock,
        &shop,
        shop.second,
        "Bob Test",
        None,
        &[(desem, 1)],
    )
    .await;
    orders::mark_picked_up(&mut conn, &clock, picked.id, BAKER)
        .await
        .unwrap();
    order(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Held Test",
        None,
        &[(desem, 5), (spelt, 1)],
    )
    .await;
    paid(
        &mut conn,
        &clock,
        &other_day,
        other_day.first,
        "Later Test",
        None,
        &[(desem, 7)],
    )
    .await;
    extra(&mut conn, &clock, &shop, desem, 4, Purpose::Freezer).await;
    extra(&mut conn, &clock, &shop, desem, 2, Purpose::Samples).await;
    extra(&mut conn, &clock, &shop, desem, 1, Purpose::Samples).await;
    extra(&mut conn, &clock, &shop, granola, 12, Purpose::SumUp).await;

    let list = production_list(&mut conn, shop.day).await.unwrap();
    insta::assert_snapshot!(production_table(&list), @r"
    2026-10-31
    Desem: ordered 3 freezer 4 sumup 0 samples 3 other 0 -> bake 10
    Granola: ordered 0 freezer 0 sumup 12 samples 0 other 0 -> bake 12
    koekjes: ordered 3 freezer 0 sumup 0 samples 0 other 0 -> bake 3
    ");

    clock.advance(orders::HOLD);
    orders::release_expired_holds(&mut conn, &clock)
        .await
        .unwrap();
    assert_eq!(production_list(&mut conn, shop.day).await.unwrap(), list);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_empty_day_has_an_empty_production_list(mut conn: PoolConnection<Postgres>) {
    let shop = shop(&mut conn, "2026-10-31").await;
    let list = production_list(&mut conn, shop.day).await.unwrap();
    assert!(list.products.is_empty());
    assert!(matches!(
        production_list(&mut conn, BakeDayId::new(999_999)).await,
        Err(production::Error::BakeDays(bakedays::Error::NotFound))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn closing_waits_for_the_last_payment_hold(mut conn: PoolConnection<Postgres>) {
    let first = shop(&mut conn, "2026-10-31").await;
    let mut schedule = days::get(&mut conn, first.day).await.unwrap();
    schedule.cutoff_at = Some(schedule.bake_starts_at);
    days::update_schedule(
        &mut conn,
        first.day,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: schedule.opens_at,
            cutoff_at: schedule.cutoff_at,
        },
    )
    .await
    .unwrap();
    let bread = product(&mut conn, "Desem", true).await;
    on_range(&mut conn, first.day, bread).await;
    let clock = FakeClock::new(ts("2026-10-31T03:59:00Z"));
    order(
        &mut conn,
        &clock,
        &first,
        first.first,
        "Test One",
        None,
        &[(bread, 1)],
    )
    .await;
    clock.set(schedule.bake_starts_at);
    days::close(&mut conn, &clock, first.day, Actor::Staff(BAKER))
        .await
        .unwrap();
    assert!(matches!(
        production::closing::finish(&mut conn, &clock, first.day, BAKER).await,
        Err(production::Error::Invalid("paying"))
    ));
    assert_eq!(
        days::get(&mut conn, first.day).await.unwrap().status,
        BakeDayStatus::Closed
    );
    clock.set(ts("2026-10-31T04:14:00Z"));
    production::closing::finish(&mut conn, &clock, first.day, BAKER)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn closing_records_actual_leftovers_and_keeps_missed_pickups(
    mut conn: PoolConnection<Postgres>,
) {
    use production::closing::{self, Leftovers};
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let first = shop(&mut conn, "2026-10-31").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let (formula, _) = recipe(
        &mut conn,
        "Wit",
        RecipeKind::Dough,
        &[(LinePart::Ingredient(flour), 100)],
    )
    .await;
    let bread = linked_product(&mut conn, "Desem", true, formula).await;
    on_range(&mut conn, first.day, bread).await;
    let collected = paid(
        &mut conn,
        &clock,
        &first,
        first.first,
        "Test One",
        None,
        &[(bread, 2)],
    )
    .await;
    let waiting = paid(
        &mut conn,
        &clock,
        &first,
        first.second,
        "Test Two",
        None,
        &[(bread, 1)],
    )
    .await;
    extra(&mut conn, &clock, &first, bread, 2, Purpose::Spare).await;
    let by = Actor::Staff(BAKER);
    days::close(&mut conn, &clock, first.day, by).await.unwrap();
    let id = batches::start_manual(&mut conn, first.day, bread, 5, by, &clock)
        .await
        .unwrap();
    clock.set(ts("2026-10-31T14:00:00Z"));
    assert!(
        closing::finish(&mut conn, &clock, first.day, BAKER)
            .await
            .is_err()
    );
    batches::mark_mixed(&mut conn, id, by, &clock)
        .await
        .unwrap();
    batches::record_actuals(
        &mut conn,
        id,
        &[batches::Actual {
            product_id: bread,
            pieces: 5,
            waste: 1,
        }],
        by,
        &clock,
    )
    .await
    .unwrap();
    orders::mark_picked_up(&mut conn, &clock, collected.id, BAKER)
        .await
        .unwrap();
    let summary = closing::summary(&mut conn, first.day).await.unwrap();
    let p = &summary.products[0];
    assert_eq!(
        (
            p.counts.ordered,
            p.collected,
            p.uncollected(),
            p.counts.extras
        ),
        (3, 2, 1, 2)
    );
    assert_eq!(
        (p.counts.baked, p.counts.rejected, p.left()),
        (5, 1, Some(2))
    );
    let mut record = summary.record;
    record.note = "More water next time".into();
    record.destinations.insert(
        bread,
        Leftovers {
            freezer: 3,
            ..Default::default()
        },
    );
    assert!(
        closing::save(&mut conn, &clock, first.day, BAKER, &record)
            .await
            .is_err()
    );
    record.destinations.get_mut(&bread).unwrap().freezer = 2;
    closing::save(&mut conn, &clock, first.day, BAKER, &record)
        .await
        .unwrap();
    closing::finish(&mut conn, &clock, first.day, BAKER)
        .await
        .unwrap();
    closing::finish(&mut conn, &clock, first.day, BAKER)
        .await
        .unwrap();
    assert_eq!(
        days::get(&mut conn, first.day).await.unwrap().status,
        BakeDayStatus::Done
    );
    assert_eq!(
        orders::order::get(&mut conn, waiting.id)
            .await
            .unwrap()
            .status,
        orders::OrderStatus::Paid
    );
    record.note = "Less water next time".into();
    closing::save(&mut conn, &clock, first.day, BAKER, &record)
        .await
        .unwrap();
    closing::save(&mut conn, &clock, first.day, BAKER, &record)
        .await
        .unwrap();
    let changes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE entity = 'drop_closing'")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(changes, 2);
    let next = shop(&mut conn, "2026-11-07").await;
    on_range(&mut conn, next.day, bread).await;
    let previous = closing::previous(&mut conn, next.day).await.unwrap();
    assert_eq!(previous.note, record.note);
    assert_eq!(previous.products[0].ordered, 3);
    assert_eq!(previous.products[0].usable(), Some(4));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn pickup_checks_keep_the_approved_product_and_kitchen_snapshot(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let day = shop(&mut conn, "2026-10-31").await;
    let bread = product(&mut conn, "Desem", true).await;
    on_range(&mut conn, day.day, bread).await;
    paid(
        &mut conn,
        &clock,
        &day,
        day.first,
        "Test One",
        None,
        &[(bread, 1)],
    )
    .await;
    let before = pickup_list(&mut conn, day.day).await.unwrap();
    sqlx::query("UPDATE product SET allergens = ARRAY['milk'] WHERE id = $1")
        .bind(bread.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("UPDATE company SET may_contain = ARRAY['nuts']")
        .execute(&mut *conn)
        .await
        .unwrap();
    let pending = pickup_list(&mut conn, day.day).await.unwrap();
    approve(&mut conn, bread).await;
    let after = pickup_list(&mut conn, day.day).await.unwrap();

    let (product, kitchen) = before.checks.approved(bread).unwrap();
    let shown = product.published_allergens(kitchen).unwrap();
    assert!(shown.contains.is_empty());
    assert!(shown.may_contain.is_empty());
    assert!(pending.checks.approved(bread).is_none());
    assert!(pending.checks.pending.contains(&bread));
    let (product, kitchen) = after.checks.approved(bread).unwrap();
    let shown = product.published_allergens(kitchen).unwrap();
    assert!(shown.contains.contains(&domain::Allergen::Milk));
    assert!(shown.may_contain.contains(&domain::Allergen::Nuts));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn overnight_pickup_is_on_both_local_days(mut conn: PoolConnection<Postgres>) {
    let shop = shop(&mut conn, "2026-10-31").await;
    days::update_slot(
        &mut conn,
        shop.first,
        &PickupSlotInput {
            starts_at: ts("2026-10-31T22:30:00Z"),
            ends_at: ts("2026-10-31T23:30:00Z"),
            max_orders: None,
        },
    )
    .await
    .unwrap();
    for (date, n) in [("2026-10-31", 2), ("2026-11-01", 1), ("2026-11-02", 0)] {
        let windows = production::pickup::windows_on(&mut conn, date.parse().unwrap())
            .await
            .unwrap();
        assert_eq!(windows.len(), n);
        assert_eq!(windows.iter().any(|w| w.slot == shop.first), n > 0);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pickup_list_groups_by_slot_and_sorts_by_name(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let desem = product(&mut conn, "Desem", true).await;
    let koekjes = product(&mut conn, "Koekjes", true).await;
    on_range(&mut conn, shop.day, desem).await;
    on_range(&mut conn, shop.day, koekjes).await;

    paid(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Piet Test",
        None,
        &[(desem, 1)],
    )
    .await;
    paid(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "anna Test",
        Some("0600000000"),
        &[(desem, 2), (koekjes, 1)],
    )
    .await;
    let picked = paid(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Piet Test",
        None,
        &[(koekjes, 2)],
    )
    .await;
    orders::mark_picked_up(&mut conn, &clock, picked.id, BAKER)
        .await
        .unwrap();
    order(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Held Test",
        None,
        &[(desem, 1)],
    )
    .await;
    paid(
        &mut conn,
        &clock,
        &shop,
        shop.second,
        "Zoë Test",
        None,
        &[(desem, 1)],
    )
    .await;
    let late = order(
        &mut conn,
        &clock,
        &shop,
        shop.second,
        "Late Test",
        None,
        &[(desem, 1)],
    )
    .await;
    clock.advance(orders::HOLD);
    orders::release_expired_holds(&mut conn, &clock)
        .await
        .unwrap();
    assert_eq!(
        orders::order::get(&mut conn, late.id).await.unwrap().status,
        orders::OrderStatus::Cancelled
    );

    let list = pickup_list(&mut conn, shop.day).await.unwrap();
    insta::assert_snapshot!(pickup_table(&list), @r"
    2026-10-31
    2026-10-31T10:00:00Z – 2026-10-31T11:00:00Z De Proef
      [ ] 2026-0002 anna Test 0600000000 paid online: 2x Desem, 1x Koekjes
      [ ] 2026-0001 Piet Test - paid online: 1x Desem
      [x] 2026-0003 Piet Test - picked_up online: 2x Koekjes
    2026-10-31T11:00:00Z – 2026-10-31T12:00:00Z De Proef
      [ ] 2026-0005 Zoë Test - paid online: 1x Desem
    ");

    let undone = orders::undo_picked_up(&mut conn, &clock, picked.id, BAKER)
        .await
        .unwrap();
    let list = pickup_list(&mut conn, shop.day).await.unwrap();
    let ticked = &list.slots[0].orders[2];
    assert_eq!(ticked.order_id, undone.id);
    assert!(!ticked.picked_up);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_day_without_orders_still_lists_its_slots(mut conn: PoolConnection<Postgres>) {
    let shop = shop(&mut conn, "2026-10-31").await;
    let list = pickup_list(&mut conn, shop.day).await.unwrap();
    assert_eq!(list.slots.len(), 2);
    assert!(list.slots.iter().all(|s| s.orders.is_empty()));
    assert!(matches!(
        pickup_list(&mut conn, BakeDayId::new(999_999)).await,
        Err(production::Error::BakeDays(bakedays::Error::NotFound))
    ));
}

fn pct(percent: u32) -> recipes::Pct {
    recipes::Pct::from_thousandths(percent * 1000)
}

async fn ingredient(conn: &mut PgConnection, name: &str, role: IngredientRole) -> IngredientId {
    ingredients::create(
        conn,
        &IngredientInput {
            name: name.to_owned(),
            label_name: String::new(),
            role,
            hydration: None,
            supplier_name: String::new(),
            allergens: std::collections::BTreeSet::new(),
        },
    )
    .await
    .unwrap()
    .id
}

/// A recipe whose version 1 has these lines and is in use.
async fn recipe(
    conn: &mut PgConnection,
    name: &str,
    kind: RecipeKind,
    lines: &[(LinePart, u32)],
) -> (RecipeId, RecipeVersionId) {
    let (recipe, version) = store::create(
        conn,
        &RecipeInput {
            name: name.to_owned(),
            kind,
        },
    )
    .await
    .unwrap();
    store::save_draft(
        conn,
        version.id,
        &DraftInput {
            lines: lines
                .iter()
                .map(|&(part, percent)| LineInput {
                    pct: pct(percent),
                    part,
                })
                .collect(),
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    (recipe.id, version.id)
}

async fn dough_weight(conn: &mut PgConnection, product: ProductId, grams: i32) {
    sqlx::query("UPDATE product SET dough_g_per_piece = $2 WHERE id = $1")
        .bind(product.get())
        .bind(grams)
        .execute(conn)
        .await
        .unwrap();
}

fn needs_table(needs: &IngredientNeeds) -> String {
    let mut out = format!("{}\n", needs.day.date);
    for need in &needs.ingredients {
        writeln!(
            out,
            "{}: {} g {:?}",
            need.ingredient.name, need.grams, need.parts
        )
        .unwrap();
    }
    for dough in &needs.doughs {
        let products: Vec<String> = dough
            .products
            .iter()
            .map(|p| format!("{}x {} à {} g", p.pieces, p.name, p.dough_g_per_piece))
            .collect();
        let batch = dough
            .batch
            .map(|code| format!("batch {code} "))
            .unwrap_or_default();
        writeln!(
            out,
            "dough {batch}{} v{} {} g: {}",
            dough.recipe,
            dough.version,
            dough.grams.total(),
            products.join(", ")
        )
        .unwrap();
    }
    for missing in &needs.missing {
        writeln!(
            out,
            "missing {} {}x {:?}",
            missing.name, missing.pieces, missing.reason
        )
        .unwrap();
    }
    out
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ingredient_needs_scale_the_recipe_in_use_for_orders_and_extras(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let rye = ingredient(&mut conn, "Roggemeel", IngredientRole::Flour).await;
    let water = ingredient(&mut conn, "Water", IngredientRole::Water).await;
    let salt = ingredient(&mut conn, "Zeezout", IngredientRole::Other).await;
    let (_, levain) = recipe(
        &mut conn,
        "Levain",
        RecipeKind::Preferment,
        &[
            (LinePart::Ingredient(rye), 100),
            (LinePart::Ingredient(water), 100),
        ],
    )
    .await;
    let (desem_recipe, _) = recipe(
        &mut conn,
        "Desem",
        RecipeKind::Dough,
        &[
            (LinePart::Ingredient(flour), 90),
            (LinePart::Ingredient(water), 65),
            (LinePart::Ingredient(salt), 2),
            (LinePart::Sub(levain), 20),
        ],
    )
    .await;
    let (empty_recipe, _) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Leeg".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .map(|(recipe, version)| (recipe.id, version.id))
    .unwrap();
    let (unused_recipe, _) = recipe(
        &mut conn,
        "Zonder versie",
        RecipeKind::Dough,
        &[(LinePart::Ingredient(flour), 100)],
    )
    .await;
    sqlx::query("UPDATE recipe SET current_version_id = NULL WHERE id = $1")
        .bind(unused_recipe.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let desem = linked_product(&mut conn, "Desem", true, desem_recipe).await;
    let klein = linked_product(&mut conn, "Desem klein", true, desem_recipe).await;
    let granola = product(&mut conn, "Granola", false).await;
    let spelt = linked_product(&mut conn, "Spelt", true, empty_recipe).await;
    let rogge = linked_product(&mut conn, "Rogge", true, unused_recipe).await;
    let koekjes = linked_product(&mut conn, "Koekjes", true, desem_recipe).await;
    dough_weight(&mut conn, klein, 450).await;
    dough_weight(&mut conn, koekjes, 0).await;
    for product in [desem, spelt, rogge, koekjes] {
        on_range(&mut conn, shop.day, product).await;
    }

    paid(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Anna Test",
        None,
        &[(desem, 2), (spelt, 1), (koekjes, 3)],
    )
    .await;
    order(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Held Test",
        None,
        &[(desem, 5), (rogge, 1)],
    )
    .await;
    extra(&mut conn, &clock, &shop, desem, 4, Purpose::Freezer).await;
    extra(&mut conn, &clock, &shop, klein, 2, Purpose::Samples).await;
    extra(&mut conn, &clock, &shop, granola, 12, Purpose::SumUp).await;
    extra(&mut conn, &clock, &shop, rogge, 1, Purpose::Other).await;

    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    // Desem: 6 × 900 g + 2 × 450 g = 6300 g at 177%; the levain line gets 712 g.
    insta::assert_snapshot!(needs_table(&needs), @r"
    2026-10-31
    Roggemeel: 356 g [(0, 356)]
    Tarwebloem: 3203 g [(0, 3203)]
    Water: 2670 g [(0, 2670)]
    Zeezout: 71 g [(0, 71)]
    dough Desem v1 6300 g: 6x Desem à 900 g, 2x Desem klein à 450 g
    missing Granola 12x NoRecipe
    missing Koekjes 3x NoDoughWeight
    missing Rogge 1x NoVersion
    missing Spelt 1x EmptyRecipe
    ");
    let total: u64 = needs.ingredients.iter().map(|n| n.grams).sum();
    assert_eq!(total, 6300);
    assert!(matches!(
        ingredient_needs(&mut conn, BakeDayId::new(999_999), &clock).await,
        Err(production::Error::BakeDays(bakedays::Error::NotFound))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ingredient_needs_follow_the_version_in_use(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(&mut conn, "Water", IngredientRole::Water).await;
    let (recipe_id, first) = recipe(
        &mut conn,
        "Wit",
        RecipeKind::Dough,
        &[
            (LinePart::Ingredient(flour), 100),
            (LinePart::Ingredient(water), 80),
        ],
    )
    .await;
    store::freeze(&mut conn, recipe_id, first, &clock)
        .await
        .unwrap();
    let second = store::new_version(&mut conn, recipe_id).await.unwrap();
    store::save_draft(
        &mut conn,
        second.id,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: pct(100),
                    part: LinePart::Ingredient(flour),
                },
                LineInput {
                    pct: pct(50),
                    part: LinePart::Ingredient(water),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let wit = linked_product(&mut conn, "Wit", true, recipe_id).await;
    extra(&mut conn, &clock, &shop, wit, 2, Purpose::Freezer).await;

    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    assert_eq!(needs.doughs[0].version, 1);
    assert_eq!(needs.ingredients[1].grams, 800);

    store::set_current(&mut conn, &clock, recipe_id, second.id, StaffUserId::new(1))
        .await
        .unwrap();
    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    assert_eq!(needs.doughs[0].version, 2);
    assert_eq!(
        needs
            .ingredients
            .iter()
            .map(|n| (n.ingredient.name.as_str(), n.grams))
            .collect::<Vec<_>>(),
        vec![("Tarwebloem", 1200), ("Water", 600)]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_the_deadline_ingredient_needs_come_from_the_batches(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(&mut conn, "Water", IngredientRole::Water).await;
    let (recipe_id, _) = recipe(
        &mut conn,
        "Wit",
        RecipeKind::Dough,
        &[
            (LinePart::Ingredient(flour), 100),
            (LinePart::Ingredient(water), 80),
        ],
    )
    .await;
    let wit = linked_product(&mut conn, "Wit", true, recipe_id).await;
    extra(&mut conn, &clock, &shop, wit, 5, Purpose::Freezer).await;
    let id = batches::start_manual(&mut conn, shop.day, wit, 3, Actor::Staff(BAKER), &clock)
        .await
        .unwrap();
    let batch = batches::get(&mut conn, id).await.unwrap();
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            lines: vec![(batch.lines[1].id, pct(70))],
            ..Adjustment::default()
        },
        Actor::Staff(BAKER),
        &clock,
    )
    .await
    .unwrap();

    let before = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    assert_eq!(before.basis, Basis::Recipes);
    insta::assert_snapshot!(needs_table(&before), @r"
    2026-10-31
    Tarwebloem: 2500 g [(0, 2500)]
    Water: 2000 g [(0, 2000)]
    dough Wit v1 4500 g: 5x Wit à 900 g
    ");

    let cutoff = before.day.cutoff_at.expect("deadline");
    clock.set(cutoff);
    let after = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    assert_eq!(after.basis, Basis::Batches);
    // The batch: 2700 g at 170%; the 2 pieces in no batch still come from the recipe.
    insta::assert_snapshot!(needs_table(&after), @r"
    2026-10-31
    Tarwebloem: 2588 g [(0, 1588), (1, 1000)]
    Water: 1912 g [(0, 1112), (1, 800)]
    dough batch 261031-1 Wit v1 2700 g: 3x Wit à 900 g
    dough Wit v1 1800 g: 2x Wit à 900 g
    ");
    let total: u64 = after.ingredients.iter().map(|n| n.grams).sum();
    assert_eq!(total, 5 * 900);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_the_deadline_a_day_without_batches_uses_the_recipes(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let day = days::get(&mut conn, shop.day).await.unwrap();
    clock.set(day.cutoff_at.expect("deadline"));
    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    assert_eq!(needs.basis, Basis::Recipes);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_batch_with_no_pieces_adds_nothing(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let (recipe_id, _) = recipe(
        &mut conn,
        "Wit",
        RecipeKind::Dough,
        &[(LinePart::Ingredient(flour), 100)],
    )
    .await;
    let wit = linked_product(&mut conn, "Wit", true, recipe_id).await;
    let id = batches::start_manual(&mut conn, shop.day, wit, 3, Actor::Staff(BAKER), &clock)
        .await
        .unwrap();
    batches::adjust(
        &mut conn,
        id,
        &Adjustment {
            pieces: vec![(wit, 0)],
            ..Adjustment::default()
        },
        Actor::Staff(BAKER),
        &clock,
    )
    .await
    .unwrap();
    let day = days::get(&mut conn, shop.day).await.unwrap();
    clock.set(day.cutoff_at.expect("deadline"));
    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    assert_eq!(needs.basis, Basis::Batches);
    assert!(needs.doughs.is_empty(), "{:?}", needs.doughs);
    assert!(needs.ingredients.is_empty());
    assert!(needs.missing.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_day_without_a_deadline_takes_its_batches_at_once(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let day = days::create(
        &mut conn,
        &NewBakeDay {
            date: "2026-10-31".parse().unwrap(),
            location_id: DE_PROEF,
            online_ordering: false,
            charity_id: None,
        },
    )
    .await
    .unwrap();
    days::update_schedule(
        &mut conn,
        day.id,
        &Schedule {
            online_ordering: false,
            menu_publish_at: None,
            opens_at: None,
            cutoff_at: None,
        },
    )
    .await
    .unwrap();
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let (recipe_id, _) = recipe(
        &mut conn,
        "Wit",
        RecipeKind::Dough,
        &[(LinePart::Ingredient(flour), 100)],
    )
    .await;
    let wit = linked_product(&mut conn, "Wit", false, recipe_id).await;
    batches::start_manual(&mut conn, day.id, wit, 2, Actor::Staff(BAKER), &clock)
        .await
        .unwrap();
    let needs = ingredient_needs(&mut conn, day.id, &clock).await.unwrap();
    assert_eq!(needs.day.cutoff_at, None);
    assert_eq!(needs.basis, Basis::Batches);
    assert_eq!(needs.ingredients[0].grams, 1800);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_fed_with_a_flour_is_on_the_shopping_list_as_that_flour(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let flour = ingredient(&mut conn, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(&mut conn, "Water", IngredientRole::Water).await;
    let salt = ingredient(&mut conn, "Zeezout", IngredientRole::Other).await;
    let starter = ingredients::create(
        &mut conn,
        &IngredientInput {
            name: "Desem".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: Some(pct(100)),
            supplier_name: String::new(),
            allergens: std::collections::BTreeSet::new(),
        },
    )
    .await
    .unwrap()
    .id;
    let (recipe_id, _) = recipe(
        &mut conn,
        "Desembrood",
        RecipeKind::Dough,
        &[
            (LinePart::Ingredient(flour), 100),
            (LinePart::Ingredient(water), 72),
            (LinePart::Ingredient(salt), 2),
            (LinePart::Ingredient(starter), 20),
        ],
    )
    .await;
    let bread = linked_product(&mut conn, "Desembrood", true, recipe_id).await;
    extra(&mut conn, &clock, &shop, bread, 20, Purpose::Freezer).await;

    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    insta::assert_snapshot!(needs_table(&needs), @r"
    2026-10-31
    Desem: 1856 g [(0, 1856)]
    Tarwebloem: 9278 g [(0, 9278)]
    Water: 6680 g [(0, 6680)]
    Zeezout: 186 g [(0, 186)]
    dough Desembrood v1 18000 g: 20x Desembrood à 900 g
    ");

    ingredients::set_starter_flour(&mut conn, starter, Some(flour))
        .await
        .unwrap();
    let needs = ingredient_needs(&mut conn, shop.day, &clock).await.unwrap();
    insta::assert_snapshot!(needs_table(&needs), @r"
    2026-10-31
    Tarwebloem: 10206 g [(0, 10206)]
    Water: 6680 g [(0, 6680)]
    Zeezout: 186 g [(0, 186)]
    Desem: 928 g [(0, 928)]
    dough Desembrood v1 18000 g: 20x Desembrood à 900 g
    ");
    assert!(needs.ingredients[3].starter_water);
    assert_eq!(needs.ingredients[0].starters[0].1, 1856);
    assert_eq!(
        needs.doughs[0].grams.total(),
        18_000,
        "the weigh sheet is the same"
    );
}

/// Opens a draft at its opening time once nothing on its checklist blocks it.
async fn open_when_ready(conn: &mut PgConnection, day: BakeDayId) {
    let draft = days::get(conn, day).await.unwrap();
    let Some(opens_at) = draft.opens_at else {
        return;
    };
    if draft.status == BakeDayStatus::Draft
        && bakedays::ready::readiness(conn, day, opens_at)
            .await
            .unwrap()
            .ready()
    {
        let clock = FakeClock::new(opens_at);
        days::open(conn, &clock, day, Actor::System("test"))
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_lists_show_what_to_slice_and_the_note(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new(ts("2026-10-28T12:00:00Z"));
    let shop = shop(&mut conn, "2026-10-31").await;
    let desem = product(&mut conn, "Desem", true).await;
    on_range(&mut conn, shop.day, desem).await;
    sqlx::query("UPDATE product SET sliceable = true WHERE id = $1")
        .bind(desem.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let mut cart = Cart::new(shop.day);
    cart.set(desem, 2, None).unwrap();
    cart.set_sliced(desem, true);
    let note = domain::OrderNote::parse("Ophalen door de buurman")
        .unwrap()
        .unwrap();
    let sliced = orders::checkout_in_shop(
        &mut conn,
        &clock,
        &cart,
        &CustomerInput {
            email: "anna.test@example.org".to_owned(),
            name: "Anna Test".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        shop.first,
        orders::InShop {
            replaces: None,
            client: std::net::IpAddr::from([192, 0, 2, 1]),
            note: Some(&note),
        },
    )
    .await
    .unwrap();
    orders::mark_paid(
        &mut conn,
        &clock,
        sliced.id,
        &PaymentReceived {
            reference: "tr_sliced".to_owned(),
            amount: sliced.total,
        },
    )
    .await
    .unwrap();
    paid(
        &mut conn,
        &clock,
        &shop,
        shop.first,
        "Bob Test",
        None,
        &[(desem, 3)],
    )
    .await;

    let production = production_list(&mut conn, shop.day).await.unwrap();
    assert_eq!(
        production
            .products
            .iter()
            .map(|p| (p.name.as_str(), p.ordered, p.sliced))
            .collect::<Vec<_>>(),
        [("Desem", 5, 2)]
    );
    let pickups = pickup_list(&mut conn, shop.day).await.unwrap();
    let orders = &pickups.slots[0].orders;
    assert_eq!(orders[0].customer_name, "Anna Test");
    assert_eq!(orders[0].note.as_deref(), Some("Ophalen door de buurman"));
    assert!(orders[0].lines[0].sliced);
    assert_eq!(orders[1].note, None);
    assert!(!orders[1].lines[0].sliced);
}
