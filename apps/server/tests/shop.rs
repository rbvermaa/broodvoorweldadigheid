//! The webshop over HTTP, with a fake clock and a fake Mollie (F1a, F4, F4b, F4c, F5).
#![forbid(unsafe_code)]

use db::audit::Actor;
use domain::StaffUserId;
use std::cell::RefCell;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, Request, StatusCode};
use bakedays::{NewBakeDay, Schedule, days};
use domain::PaymentProvider;
use domain::{
    BakeDayId, CharityId, Money, OrderId, PaymentStatus, PickupLocationId, ProductId,
    ProviderPaymentId,
};
use i18n::{FluentArgs, Translator};
use jiff::{SignedDuration, Timestamp};
use orders::{OrderStatus, RefundReason};
use server::AppState;
use server::config::Config;
use sqlx::{PgConnection, PgPool};
use testkit::{FakeClock, FakePaymentProvider};
use tower::ServiceExt;

const PUBLIC_URL: &str = "https://shop.example.org";

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn dutch(id: &str) -> String {
    Translator::dutch().unwrap().t(id, None).unwrap()
}

fn dutch_with(id: &str, args: &[(&str, &str)]) -> String {
    let mut fluent = FluentArgs::new();
    for (key, value) in args {
        fluent.set(*key, (*value).to_owned());
    }
    Translator::dutch().unwrap().t(id, Some(&fluent)).unwrap()
}

struct Shop {
    app: Router,
    pool: PgPool,
    clock: Arc<FakeClock>,
    mollie: Arc<FakePaymentProvider>,
}

/// Wednesday 28 October 2026, before the deadline of Saturday's drop.
fn shop(pool: PgPool) -> Shop {
    shop_with_contact(pool, None)
}

/// The bakery's contact address is `contact` (`BAKERY_CONTACT_EMAIL`).
fn shop_with_contact(pool: PgPool, contact: Option<&str>) -> Shop {
    let contact = contact.map(str::to_owned);
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "PUBLIC_URL" => Some(PUBLIC_URL.to_string()),
        "BAKERY_CONTACT_EMAIL" => contact.clone(),
        _ => None,
    })
    .unwrap();
    let clock = Arc::new(FakeClock::new(ts("2026-10-28T12:00:00Z")));
    let mollie = Arc::new(FakePaymentProvider::new());
    let state = AppState::new(pool.clone(), Translator::dutch().unwrap(), config)
        .with_clock(clock.clone())
        .with_payments(mollie.clone());
    Shop {
        app: server::router(state),
        pool,
        clock,
        mollie,
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: impl axum::http::header::AsHeaderName) -> &str {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap())
            .unwrap_or_default()
    }
}

/// A browser: keeps the session cookie from the moment the shop sets one.
struct Browser<'a> {
    shop: &'a Shop,
    cookie: RefCell<String>,
}

async fn send(app: &Router, mut request: Request<Body>) -> Reply {
    request.extensions_mut().insert(ConnectInfo(
        "192.0.2.10:5000".parse::<SocketAddr>().unwrap(),
    ));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    Reply {
        status,
        headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={}", form_value(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn form_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b' ' => out.push('+'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b',' => {
                out.push(char::from(byte));
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

impl<'a> Browser<'a> {
    async fn open(shop: &'a Shop, path: &str) -> (Self, Reply) {
        let browser = Self {
            shop,
            cookie: RefCell::new(String::new()),
        };
        let reply = browser.get(path).await;
        assert!(browser.cookie().is_empty(), "{path} starts no session");
        (browser, reply)
    }

    fn cookie(&self) -> String {
        self.cookie.borrow().clone()
    }

    async fn send(&self, builder: axum::http::request::Builder, body: Body) -> Reply {
        let builder = match self.cookie() {
            cookie if cookie.is_empty() => builder,
            cookie => builder.header(COOKIE, cookie),
        };
        let reply = send(&self.shop.app, builder.body(body).unwrap()).await;
        if let Some(pair) = reply.header(SET_COOKIE).split(';').next()
            && !pair.is_empty()
        {
            *self.cookie.borrow_mut() = pair.to_owned();
        }
        reply
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(Request::get(path), Body::empty()).await
    }

    async fn htmx_get(&self, path: &str) -> Reply {
        self.send(
            Request::get(path).header("hx-request", "true"),
            Body::empty(),
        )
        .await
    }

    /// A form post as the browser sends it from one of the shop's own pages; with
    /// `own_page` false, as it arrives from anywhere else.
    async fn post(&self, path: &str, pairs: &[(&str, &str)], htmx: bool, own_page: bool) -> Reply {
        let mut builder =
            Request::post(path).header(CONTENT_TYPE, "application/x-www-form-urlencoded");
        if own_page {
            builder = builder.header("sec-fetch-site", "same-origin");
        }
        if htmx {
            builder = builder.header("hx-request", "true");
        }
        self.send(builder, Body::from(form(pairs))).await
    }

    async fn add(
        &self,
        day: BakeDayId,
        product: ProductId,
        qty: &str,
        price: Option<&str>,
    ) -> Reply {
        let qty_field = format!("aantal-{}", product.get());
        let price_field = format!("prijs-{}", product.get());
        let id = product.get().to_string();
        let mut pairs = vec![("product", id.as_str()), (qty_field.as_str(), qty)];
        if let Some(price) = price {
            pairs.push((price_field.as_str(), price));
        }
        self.post(&format!("/drops/{}/mandje", day.get()), &pairs, true, true)
            .await
    }

    async fn checkout(&self, day: BakeDayId, slot: &str) -> Reply {
        self.post(
            &format!("/drops/{}/bestellen", day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", "klant@example.org"),
                ("telefoon", ""),
                ("ophaalmoment", slot),
            ],
            false,
            true,
        )
        .await
    }
}

async fn webhook(shop: &Shop, body: &str) -> Reply {
    send(
        &shop.app,
        Request::post("/webhooks/mollie")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(body.to_owned()))
            .unwrap(),
    )
    .await
}

struct Drop {
    day: BakeDayId,
    slot: String,
}

fn saturday(charity: Option<CharityId>, online: bool) -> NewBakeDay {
    NewBakeDay {
        date: "2026-10-31".parse().unwrap(),
        location_id: PickupLocationId::new(1),
        online_ordering: online,
        charity_id: charity,
    }
}

/// When drops of [`open_drop`] open: [`on_range`] opens such a drop once it has
/// something to order; drops with another opening time stay planned.
const OPEN_DROP_OPENS: &str = "2026-10-01T00:00:00Z";

/// A drop opening on 1 October; [`on_range`] opens it once it has something to order.
async fn open_drop(conn: &mut PgConnection, input: &NewBakeDay) -> Drop {
    let day = days::create(conn, input).await.unwrap();
    days::update_schedule(
        conn,
        day.id,
        &Schedule {
            online_ordering: day.online_ordering,
            menu_publish_at: None,
            opens_at: Some(ts(OPEN_DROP_OPENS)),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap();
    let slot = days::list_slots(conn, day.id).await.unwrap()[0].id;
    Drop {
        day: day.id,
        slot: slot.get().to_string(),
    }
}

struct Spec<'a> {
    name: &'a str,
    price: i64,
    pwyw: Option<(i64, i64)>,
    allergens: &'a [&'a str],
    ingredients: &'a str,
    approved: bool,
    sold_online: bool,
}

const BREAD: Spec<'static> = Spec {
    name: "Desem",
    price: 450,
    pwyw: None,
    allergens: &["cereals_containing_gluten"],
    ingredients: "Tarwebloem, water, zout",
    approved: true,
    sold_online: true,
};

async fn product(conn: &mut PgConnection, spec: &Spec<'_>) -> ProductId {
    let allergens: Vec<String> = spec.allergens.iter().map(|a| (*a).to_owned()).collect();
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET address = 'Teststraat 1', kvk = '12345678',
            may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-10-01T10:00:00Z' WHERE may_contain_approved_by IS NULL)
         INSERT INTO product (name_nl, description_nl, price_incl_cents, vat_rate,
            pay_what_you_want, min_price_cents, max_price_cents, unit_weight_g,
            dough_g_per_piece, sold_online, allergens, ingredient_text,
            allergens_approved_by, allergens_approved_at)
         VALUES ($1, 'Lekker brood', $2, 9, $3, $4, $5, 800, 900, $6, $7, $8,
            CASE WHEN $9 THEN (SELECT id FROM baker) END, CASE WHEN $9 THEN timestamptz '2026-10-01T10:00:00Z' END)
         RETURNING id",
    )
    .bind(spec.name)
    .bind(spec.price)
    .bind(spec.pwyw.is_some())
    .bind(spec.pwyw.map(|p| p.0))
    .bind(spec.pwyw.map(|p| p.1))
    .bind(spec.sold_online)
    .bind(allergens)
    .bind(spec.ingredients)
    .bind(spec.approved)
    .fetch_one(conn)
    .await
    .unwrap();
    ProductId::new(id)
}

async fn on_range(conn: &mut PgConnection, day: BakeDayId, product: ProductId, max: Option<u32>) {
    bakedays::range::set_product(
        conn,
        day,
        &bakedays::BakeDayProduct {
            product_id: product,
            max_qty: max,
        },
    )
    .await
    .unwrap();
    let draft = days::get(conn, day).await.unwrap();
    if draft.status == bakedays::BakeDayStatus::Draft
        && let Some(opens_at) = draft.opens_at.filter(|at| *at == ts(OPEN_DROP_OPENS))
        && bakedays::ready::readiness(conn, day, opens_at)
            .await
            .unwrap()
            .ready()
    {
        days::open(conn, &FakeClock::new(opens_at), day, Actor::System("test"))
            .await
            .unwrap();
    }
}

async fn charity(conn: &mut PgConnection, name: &str) -> CharityId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO charity (name, description, url)
         VALUES ($1, 'Helpt mensen', 'https://example.org/doel') RETURNING id",
    )
    .bind(name)
    .fetch_one(conn)
    .await
    .unwrap();
    CharityId::new(id)
}

async fn company_details(conn: &mut PgConnection) {
    sqlx::query("UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'")
        .execute(conn)
        .await
        .unwrap();
}

#[derive(Debug, sqlx::FromRow)]
struct Queued {
    kind: String,
    to_address: String,
    subject: String,
    text_body: String,
    dedupe_key: Option<String>,
}

async fn outbox(pool: &PgPool) -> Vec<Queued> {
    sqlx::query_as(
        "SELECT kind, to_address, subject, text_body, dedupe_key FROM email_outbox ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn only_order(pool: &PgPool) -> orders::Order {
    let id: i64 = sqlx::query_scalar(r#"SELECT id FROM "order""#)
        .fetch_one(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    orders::order::get(&mut conn, OrderId::new(id))
        .await
        .unwrap()
}

async fn token_of(pool: &PgPool, order: OrderId) -> String {
    let mut conn = pool.acquire().await.unwrap();
    orders::order::status_token(&mut conn, order).await.unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_calendar_shows_public_drops_only(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let voedselbank = charity(&mut conn, "Voedselbank Drenthe").await;
    let charity_drop = open_drop(&mut conn, &saturday(Some(voedselbank), true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, charity_drop.day, bread, Some(10)).await;
    let normal = days::create(
        &mut conn,
        &NewBakeDay {
            date: "2026-11-07".parse().unwrap(),
            ..saturday(None, true)
        },
    )
    .await
    .unwrap();
    let production_only = days::create(
        &mut conn,
        &NewBakeDay {
            date: "2026-11-14".parse().unwrap(),
            ..saturday(None, false)
        },
    )
    .await
    .unwrap();

    let reply = send(
        &shop.app,
        Request::get("/drops").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let html = reply.body;
    assert!(
        html.contains(&format!("href=\"/drops/{}\"", charity_drop.day.get())),
        "{html}"
    );
    assert!(
        html.contains(&format!("href=\"/drops/{}\"", normal.id.get())),
        "{html}"
    );
    assert!(
        !html.contains(&format!("/drops/{}\"", production_only.id.get())),
        "{html}"
    );
    assert!(html.contains("Voedselbank Drenthe"), "{html}");
    assert!(!html.contains("Normale verkoop"), "{html}");
    assert!(html.contains(&dutch("drop-status-open")), "{html}");
    assert!(html.contains(">za 31 okt</time>"), "{html}");

    let reply = send(
        &shop.app,
        Request::get(format!("/drops/{}", production_only.id.get()))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_ical_feed_is_text_calendar(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let reply = send(
        &shop.app,
        Request::get("/drops.ics").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(CONTENT_TYPE), "text/calendar; charset=utf-8");
    assert!(
        reply.body.starts_with("BEGIN:VCALENDAR\r\n"),
        "{}",
        reply.body
    );
    assert!(
        reply
            .body
            .contains(&format!("UID:pickup-slot-{}@shop.example.org", drop.slot)),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_menu_shows_approved_allergens_only_and_hides_offline_products(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let unapproved = product(
        &mut conn,
        &Spec {
            name: "Eierkoek",
            allergens: &["eggs"],
            ingredients: "Geheime eieren",
            approved: false,
            ..BREAD
        },
    )
    .await;
    let frozen = product(
        &mut conn,
        &Spec {
            name: "Diepvriesbrood",
            sold_online: false,
            ..BREAD
        },
    )
    .await;
    for id in [bread, unapproved, frozen] {
        on_range(&mut conn, drop.day, id, Some(5)).await;
    }

    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert_eq!(reply.status, StatusCode::OK);
    let html = reply.body;
    assert!(html.contains("Desem"), "{html}");
    assert!(
        html.contains(&dutch("allergen-cereals_containing_gluten")),
        "{html}"
    );
    assert!(html.contains("Tarwebloem, water, zout"), "{html}");
    assert!(html.contains("Nog 5 over"), "{html}");
    assert!(
        html.contains(&format!("name=\"aantal-{}\"", bread.get())),
        "{html}"
    );

    assert!(html.contains("Eierkoek"), "{html}");
    assert!(html.contains(&dutch("product-allergens-pending")), "{html}");
    assert!(!html.contains(&dutch("allergen-eggs")), "{html}");
    assert!(!html.contains("Geheime eieren"), "{html}");
    assert!(
        !html.contains(&format!("name=\"aantal-{}\"", unapproved.get())),
        "{html}"
    );

    assert!(!html.contains("Diepvriesbrood"), "{html}");

    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let reply = browser.add(drop.day, unapproved, "1", None).await;
    assert!(
        reply.body.contains(&dutch("cart-error-unavailable")),
        "{}",
        reply.body
    );
    let reply = browser.add(drop.day, frozen, "1", None).await;
    assert!(
        reply.body.contains(&dutch("cart-error-unavailable")),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_product_shows_the_kitchen_may_contain_list_once_approved(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    for change in [
        "UPDATE company SET may_contain = '{cereals_containing_gluten,nuts}'",
        "UPDATE company SET may_contain_approved_by = (SELECT id FROM staff_user LIMIT 1),
            may_contain_approved_at = now()",
    ] {
        sqlx::query(change).execute(&mut *conn).await.unwrap();
    }

    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let html = reply.body;
    let may_contain = html
        .split(&dutch("allergen-may-contain"))
        .nth(1)
        .expect("a may-contain list");
    assert!(may_contain.contains(&dutch("allergen-nuts")), "{html}");
    assert!(
        !may_contain.contains(&dutch("allergen-cereals_containing_gluten")),
        "what the bread contains is not repeated: {html}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn nothing_can_be_ordered_while_the_kitchen_list_is_unapproved(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    sqlx::query("UPDATE company SET may_contain = '{nuts}'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let html = reply.body;
    assert!(html.contains(&dutch("product-allergens-pending")), "{html}");
    assert!(!html.contains(&dutch("allergen-nuts")), "{html}");
    assert!(
        !html.contains(&format!("name=\"aantal-{}\"", bread.get())),
        "{html}"
    );
    let reply = browser.add(drop.day, bread, "1", None).await;
    assert!(
        reply.body.contains(&dutch("cart-error-unavailable")),
        "{}",
        reply.body
    );

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-unavailable")),
        "{}",
        reply.body
    );
    assert!(shop.mollie.created().is_empty());
    let orders: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_change_blocks_checkout_until_the_baker_approves_again(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (recipe, v1) = recipes::recipes::create(
        &mut conn,
        &recipes::RecipeInput {
            name: "Desem".to_owned(),
            kind: recipes::RecipeKind::Dough,
        },
    )
    .await
    .unwrap();
    recipes::recipes::link_product(&mut conn, recipe.id, bread)
        .await
        .unwrap();
    let approve = async |conn: &mut PgConnection| {
        sqlx::query(
            "UPDATE product SET allergens_approved_by = (SELECT id FROM staff_user LIMIT 1),
                allergens_approved_at = now() WHERE id = $1",
        )
        .bind(bread.get())
        .execute(conn)
        .await
        .unwrap();
    };
    approve(&mut conn).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    recipes::recipes::freeze(&mut conn, recipe.id, v1.id, &*shop.clock)
        .await
        .unwrap();
    let v2 = recipes::recipes::new_version(&mut conn, recipe.id)
        .await
        .unwrap();
    recipes::recipes::set_current(
        &mut conn,
        &*shop.clock,
        recipe.id,
        v2.id,
        StaffUserId::new(1),
    )
    .await
    .unwrap();
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-unavailable")),
        "{}",
        reply.body
    );
    assert!(shop.mollie.created().is_empty());

    approve(&mut conn).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(shop.mollie.created().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn cart_and_checkout_need_the_csrf_token_but_the_webhook_does_not(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;

    let id = bread.get().to_string();
    let qty = format!("aantal-{id}");
    let reply = browser
        .post(
            &format!("/drops/{}/mandje", drop.day.get()),
            &[("product", &id), (&qty, "1")],
            true,
            false,
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("naam", "Test"),
                ("email", "a@example.org"),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            false,
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    let reply = webhook(&shop, "id=tr_unknown1").await;
    assert_eq!(reply.status, StatusCode::OK, "unknown ids are acknowledged");
    for bad in ["", "id=", "id=re_123", "id=tr_1&id=tr_2", "nonsense"] {
        assert_eq!(
            webhook(&shop, bad).await.status,
            StatusCode::BAD_REQUEST,
            "{bad:?}"
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_charity_order_goes_from_cart_through_mollie_to_paid(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    drop_alerts(&shop.pool, true).await;
    let voedselbank = charity(&mut conn, "Voedselbank").await;
    let drop = open_drop(&mut conn, &saturday(Some(voedselbank), true)).await;
    let loaf = product(
        &mut conn,
        &Spec {
            name: "Donatiebrood",
            price: 600,
            pwyw: Some((300, 1500)),
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, loaf, Some(10)).await;
    let (browser, page) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert!(
        page.body.contains("value=\"6,00\""),
        "suggested price prefilled"
    );

    let reply = browser.add(drop.day, loaf, "2", Some("20,00")).await;
    assert!(
        reply.body.contains(&dutch_with(
            "cart-error-price-high",
            &[("max", "€\u{a0}15,00")]
        )),
        "{}",
        reply.body
    );
    let reply = browser.add(drop.day, loaf, "11", Some("12,50")).await;
    assert!(
        reply.body.contains("Er zijn er nog maar 10 over."),
        "{}",
        reply.body
    );
    let reply = browser.add(drop.day, loaf, "2", Some("12,50")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(
        reply
            .body
            .trim_start()
            .starts_with("<section class=\"cart\" id=\"mandje\""),
        "{}",
        reply.body
    );
    assert!(reply.body.contains(&dutch("cart-added")), "{}", reply.body);
    assert!(reply.body.contains("€\u{a0}25,00"), "{}", reply.body);

    let form_page = browser
        .get(&format!("/drops/{}/afrekenen", drop.day.get()))
        .await;
    assert_eq!(form_page.status, StatusCode::OK);
    assert!(
        form_page.body.contains("Voedselbank"),
        "charity on checkout"
    );
    assert!(
        form_page
            .body
            .contains("name=\"nieuwsbrief\" value=\"ja\">"),
        "marketing unticked: {}",
        form_page.body
    );
    for expected in [
        "<main id=\"inhoud\" class=\"site-main site-main-bands\">",
        "<div class=\"panel\" data-tone=\"lilac\">",
        "<div class=\"split drop-split\">",
        "<form class=\"card form-stack\" id=\"afrekenen\" method=\"post\"",
        "<section class=\"card order-summary\" id=\"mandje\" aria-labelledby=\"mandje-titel\">",
        "<span>2 × Donatiebrood</span><span class=\"order-line-amount\">€\u{a0}25,00</span>",
        "<a class=\"site-nav-basket\" id=\"mandje-link\" href=\"#mandje\">",
        "id=\"naam\" name=\"naam\" value=\"\" required>",
        "id=\"email\" name=\"email\" value=\"\" aria-describedby=\"email-hint\" required>",
        "id=\"telefoon\" name=\"telefoon\" value=\"\" aria-describedby=\"telefoon-hint\">",
        "type=\"radio\" id=\"ophaalmoment-1\" name=\"ophaalmoment\"",
        "id=\"donatie\" name=\"donatie\" aria-describedby=\"donatie-hint\" required>",
        "<button type=\"submit\" class=\"button button-primary\" form=\"afrekenen\">",
    ] {
        assert!(
            form_page.body.contains(expected),
            "{expected}: {}",
            form_page.body
        );
    }
    for text in ["checkout-hold", "checkout-marketing"] {
        assert!(form_page.body.contains(&dutch(text)), "{text}");
    }
    let pay = dutch_with("checkout-pay", &[("amount", "€\u{a0}25,00")]);
    assert!(
        form_page
            .body
            .contains(&format!("<span class=\"button-label\">{pay}</span>")),
        "the pay button names what the chosen prices add up to: {}",
        form_page.body
    );
    assert!(
        !form_page.body.contains("split-aside-first") && !form_page.body.contains("hx-post"),
        "{}",
        form_page.body
    );

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(
        reply.header(LOCATION),
        "https://checkout.fake-mollie.test/tr_fake1"
    );
    let order = only_order(&shop.pool).await;
    assert_eq!(order.status, OrderStatus::PendingPayment);
    assert_eq!(order.total, Money::from_cents(2500));
    let token = token_of(&shop.pool, order.id).await;
    let created = shop.mollie.created();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].amount, Money::from_cents(2500));
    assert_eq!(created[0].order, order.id);
    assert_eq!(
        created[0].redirect_url,
        format!("{PUBLIC_URL}/bestelling/{token}")
    );
    assert_eq!(
        created[0].webhook_url,
        format!("{PUBLIC_URL}/webhooks/mollie")
    );
    assert_eq!(
        created[0]
            .idempotency_key
            .as_ref()
            .map(|k| k.as_str().to_owned()),
        Some(format!("order-{}-payment", order.id.get()))
    );
    assert!(!created[0].redirect_url.contains(&order.number.to_string()));

    let waiting = browser.htmx_get(&format!("/bestelling/{token}")).await;
    assert!(
        waiting
            .body
            .contains(&format!("hx-get=\"/bestelling/{token}\"")),
        "{}",
        waiting.body
    );
    assert!(waiting.body.contains(&dutch("order-status-waiting")));
    assert!(
        !waiting.body.contains("/betalen"),
        "no second payment while the customer may still be paying: {}",
        waiting.body
    );
    for expected in [
        format!(
            "<span class=\"pill pill-warn\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>{}</span>",
            dutch("account-status-pending_payment")
        ),
        "<span>2 × Donatiebrood</span><span class=\"order-line-amount\">€\u{a0}25,00</span>"
            .to_owned(),
        "<dl class=\"drop-facts\">".to_owned(),
    ] {
        assert!(
            waiting.body.contains(&expected),
            "{expected}: {}",
            waiting.body
        );
    }

    let id = ProviderPaymentId::new("tr_fake1").unwrap();
    shop.mollie.pay(&id);
    for _ in 0..2 {
        assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    }
    let paid = only_order(&shop.pool).await;
    assert_eq!(paid.status, OrderStatus::Paid);
    let allocations = orders::allocations(&mut conn, paid.id).await.unwrap();
    assert_eq!(
        allocations.len(),
        1,
        "the duplicate webhook changed nothing"
    );
    assert_eq!(allocations[0].charity_id, voedselbank);
    assert_eq!(allocations[0].amount, Money::from_cents(2500));

    let queued = outbox(&shop.pool).await;
    assert_eq!(
        queued.len(),
        1,
        "one confirmation for two webhooks: {queued:?}"
    );
    let confirmation = &queued[0];
    assert_eq!(confirmation.kind, "order_confirmation");
    assert_eq!(confirmation.to_address, "klant@example.org");
    assert_eq!(
        confirmation.dedupe_key.as_deref(),
        Some(format!("order-confirmation:{}", paid.id.get()).as_str())
    );
    assert!(confirmation.subject.contains(&paid.number.to_string()));
    for expected in [
        "Hoi Test Klant,",
        "2 × Donatiebrood: €\u{a0}25,00 (jouw prijs: €\u{a0}12,50 per stuk)",
        "Voedselbank",
        "BTW 9% over €\u{a0}22,94: €\u{a0}2,06",
        "De Proef",
        "KvK 12345678",
    ] {
        assert!(
            confirmation.text_body.contains(expected),
            "{expected}: {}",
            confirmation.text_body
        );
    }
    assert!(
        confirmation
            .text_body
            .contains(&format!("{PUBLIC_URL}/bestelling/{token}")),
        "status page link: {}",
        confirmation.text_body
    );

    let done = browser.get(&format!("/bestelling/{token}")).await;
    assert_eq!(done.status, StatusCode::OK);
    assert!(
        done.body.contains(&dutch("order-status-paid")),
        "{}",
        done.body
    );
    assert!(
        !done.body.contains("hx-get=\"/bestelling/"),
        "polling stops"
    );
    for expected in [
        "<main id=\"inhoud\" class=\"site-main site-main-bands\">".to_owned(),
        "<div class=\"panel\" data-tone=\"lilac\">".to_owned(),
        "<div class=\"card order-summary\">".to_owned(),
        dutch_with("order-number", &[("number", &paid.number.to_string())]),
        format!(
            "<span class=\"pill pill-ok\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>{}</span>",
            dutch("account-status-paid")
        ),
        "<span>2 × Donatiebrood</span><span class=\"order-line-amount\">€\u{a0}25,00</span>"
            .to_owned(),
        "<span class=\"price\">€\u{a0}25,00</span>".to_owned(),
        "11:00–12:00</time> De Proef</span>".to_owned(),
        "<span>Voedselbank</span>".to_owned(),
    ] {
        assert!(done.body.contains(&expected), "{expected}: {}", done.body);
    }
    let cart = browser.get(&format!("/drops/{}", drop.day.get())).await;
    assert!(
        cart.body.contains(&dutch("cart-empty")),
        "the cart is emptied"
    );

    let unknown = browser
        .get("/bestelling/00000000-0000-4000-8000-000000000000")
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let by_number = browser.get(&format!("/bestelling/{}", paid.number)).await;
    assert_eq!(by_number.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_payment_after_the_hold_is_recorded_as_refund_due(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let order = only_order(&shop.pool).await;
    let token = token_of(&shop.pool, order.id).await;

    shop.clock.advance(SignedDuration::from_mins(20));
    let expired = browser.htmx_get(&format!("/bestelling/{token}")).await;
    assert!(
        expired.body.contains(&dutch("order-status-expired")),
        "{}",
        expired.body
    );
    assert!(
        expired.body.contains(&format!(
            "<span class=\"pill pill-alert\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>{}</span>",
            dutch("account-status-cancelled")
        )),
        "{}",
        expired.body
    );
    assert!(expired.body.contains("<ul class=\"order-lines\">"));
    assert!(
        !expired.body.contains("drop-facts"),
        "no pickup facts for an order that is off: {}",
        expired.body
    );

    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    for _ in 0..2 {
        assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    }
    let order = only_order(&shop.pool).await;
    assert_eq!(order.status, OrderStatus::Cancelled);
    let due = orders::refunds_due(&mut conn).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].refund_reason, Some(RefundReason::HoldExpired));
    assert_eq!(due[0].provider_payment_id, "tr_fake1");

    let queued = outbox(&shop.pool).await;
    assert_eq!(
        queued.len(),
        1,
        "no confirmation, one cancellation: {queued:?}"
    );
    assert_eq!(queued[0].kind, "order_cancelled");
    assert_eq!(
        queued[0].dedupe_key.as_deref(),
        Some(format!("refund-due:{}", due[0].id.get()).as_str())
    );
    assert!(
        queued[0]
            .text_body
            .contains(&dutch_with("email-refund", &[("amount", "€\u{a0}4,50")])),
        "{}",
        queued[0].text_body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_kvk_details_the_payment_counts_but_no_email_is_queued(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    sqlx::query("UPDATE company SET kvk = NULL")
        .execute(&mut *conn)
        .await
        .unwrap();
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);
    assert!(outbox(&shop.pool).await.is_empty());
}

/// A browser that has ordered one loaf and was sent to Mollie (`tr_fake1`), with the
/// order and its status page. The hold runs until 13:15 in Amsterdam.
async fn ordered_one(shop: &Shop) -> (Browser<'_>, Drop, orders::Order, String) {
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let order = only_order(&shop.pool).await;
    let page = format!("/bestelling/{}", token_of(&shop.pool, order.id).await);
    (browser, drop, order, page)
}

fn fake(n: u32) -> ProviderPaymentId {
    ProviderPaymentId::new(format!("tr_fake{n}")).unwrap()
}

async fn report(shop: &Shop, n: u32) {
    let reply = webhook(shop, &format!("id=tr_fake{n}")).await;
    assert_eq!(reply.status, StatusCode::OK);
}

async fn pay_again(browser: &Browser<'_>, page: &str) -> Reply {
    browser
        .post(&format!("{page}/betalen"), &[], false, true)
        .await
}

fn pay_again_form(page: &str) -> String {
    format!("action=\"{page}/betalen\"")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_payment_is_paid_again_from_the_status_page(pool: PgPool) {
    let shop = shop(pool);
    let (browser, drop, order, page) = ordered_one(&shop).await;
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;

    let failed = browser.get(&page).await;
    for expected in [
        dutch_with("order-status-failed", &[("time", "13:15")]),
        pay_again_form(&page),
        dutch("order-pay-again"),
        dutch("account-status-pending_payment"),
        "<dl class=\"drop-facts\">".to_owned(),
    ] {
        assert!(
            failed.body.contains(&expected),
            "{expected}: {}",
            failed.body
        );
    }
    assert!(
        !failed
            .body
            .contains(&format!("href=\"/drops/{}\"", drop.day.get())),
        "the bread is still reserved, so no new order: {}",
        failed.body
    );
    assert_eq!(
        only_order(&shop.pool).await.status,
        OrderStatus::PendingPayment
    );

    shop.clock.advance(SignedDuration::from_mins(3));
    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(
        reply.header(LOCATION),
        "https://checkout.fake-mollie.test/tr_fake2"
    );
    let created = shop.mollie.created();
    assert_eq!(created.len(), 2);
    assert_eq!(created[1].order, order.id);
    assert_eq!(created[1].amount, order.total);
    assert_eq!(
        created[1]
            .idempotency_key
            .as_ref()
            .map(|k| k.as_str().to_owned()),
        Some(format!("order-{}-payment-2", order.id.get()))
    );
    assert_eq!(
        only_order(&shop.pool).await.hold_expires_at,
        order.hold_expires_at,
        "paying again does not extend the hold"
    );
    let paying = browser.htmx_get(&page).await;
    assert!(
        paying.body.contains(&dutch("order-status-waiting")),
        "{}",
        paying.body
    );
    assert!(!paying.body.contains(&pay_again_form(&page)));
    shop.clock.advance(orders::OPEN_GRACE);
    let open = browser.htmx_get(&page).await;
    assert!(
        open.body
            .contains(&dutch_with("order-status-open", &[("time", "13:15")])),
        "{}",
        open.body
    );
    assert!(open.body.contains(&pay_again_form(&page)));

    shop.mollie.pay(&fake(2));
    report(&shop, 2).await;
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);
    let queued = outbox(&shop.pool).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0].kind, "order_confirmation");

    let paid = browser.get(&page).await;
    for expected in [
        dutch("order-status-paid"),
        dutch("order-paid-cannot-come"),
        format!("<a href=\"/contact\">{}</a>", dutch("order-paid-contact")),
        dutch("order-paid-find-again"),
        format!(
            "<a href=\"/mijn-bestellingen\">{}</a>",
            dutch("order-paid-my-orders")
        ),
    ] {
        assert!(paid.body.contains(&expected), "{expected}: {}", paid.body);
    }
    assert!(!paid.body.contains(&pay_again_form(&page)));
    assert!(!paid.body.contains(&dutch("order-status-paid-twice")));

    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), page);
    assert_eq!(shop.mollie.created().len(), 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_closed_payment_tab_is_paid_again_and_the_first_paying_late_goes_back(pool: PgPool) {
    let shop = shop(pool);
    let (browser, _, order, page) = ordered_one(&shop).await;
    shop.clock.advance(orders::OPEN_GRACE);
    let open = browser.get(&page).await;
    assert!(
        open.body
            .contains(&dutch_with("order-status-open", &[("time", "13:15")])),
        "{}",
        open.body
    );
    assert!(open.body.contains(&pay_again_form(&page)));

    let reply = pay_again(&browser, &page).await;
    assert_eq!(
        reply.header(LOCATION),
        "https://checkout.fake-mollie.test/tr_fake2"
    );
    shop.mollie.pay(&fake(2));
    report(&shop, 2).await;
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);

    shop.mollie.pay(&fake(1));
    shop.clock.advance(SignedDuration::from_secs(30));
    let paid = browser.get(&page).await;
    assert!(
        paid.body.contains(&dutch("order-status-paid-twice")),
        "the page asked Mollie about the older payment too: {}",
        paid.body
    );
    let after = only_order(&shop.pool).await;
    assert_eq!(after.status, OrderStatus::Paid);
    let mut conn = shop.pool.acquire().await.unwrap();
    let due = orders::refunds_due(&mut conn).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].provider_payment_id, "tr_fake1");
    assert_eq!(due[0].refund_reason, Some(RefundReason::PaidTwice));
    report(&shop, 1).await;
    assert_eq!(orders::refunds_due(&mut conn).await.unwrap().len(), 1);
    assert_eq!(only_order(&shop.pool).await, after);
    let kinds: Vec<String> = outbox(&shop.pool)
        .await
        .into_iter()
        .map(|q| q.kind)
        .collect();
    assert_eq!(kinds, ["order_confirmation"]);
    assert_eq!(order.id, after.id);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn paying_twice_after_paying_again_tells_the_bakery_once_and_says_when_it_went_back(
    pool: PgPool,
) {
    let shop = shop_with_contact(pool, Some("bakkerij@bakkerij.test"));
    let (browser, _, order, page) = ordered_one(&shop).await;
    shop.clock.advance(orders::OPEN_GRACE);
    pay_again(&browser, &page).await;
    shop.mollie.pay(&fake(2));
    report(&shop, 2).await;
    shop.mollie.pay(&fake(1));
    shop.clock.advance(SignedDuration::from_secs(30));
    let due = browser.get(&page).await;
    assert!(
        due.body.contains(&dutch("order-status-paid-twice")),
        "{}",
        due.body
    );
    report(&shop, 1).await;
    let notices: Vec<Queued> = outbox(&shop.pool)
        .await
        .into_iter()
        .filter(|q| q.kind == "staff_refund_due")
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].to_address, "bakkerij@bakkerij.test");
    assert!(notices[0].text_body.contains(&order.number.to_string()));

    let mut conn = shop.pool.acquire().await.unwrap();
    let listed = orders::to_do(&mut conn, domain::Clock::now(shop.clock.as_ref()))
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].order_id, order.id);
    assert_eq!(listed[0].reason, Some(RefundReason::PaidTwice));
    let surplus = domain::PaymentId::new(
        sqlx::query_scalar("SELECT id FROM payment WHERE provider_payment_id = 'tr_fake1'")
            .fetch_one(&mut *conn)
            .await
            .unwrap(),
    );
    let refund = orders::refund_due_payment(
        &mut conn,
        shop.clock.as_ref(),
        order.id,
        surplus,
        domain::StaffUserId::new(1),
    )
    .await
    .unwrap();
    drop(conn);
    assert!(
        browser
            .get(&page)
            .await
            .body
            .contains(&dutch("order-status-paid-twice")),
        "asked for, not done yet"
    );
    let mut conn = shop.pool.acquire().await.unwrap();
    orders::issue(
        &mut conn,
        shop.mollie.as_ref(),
        shop.clock.as_ref(),
        refund.id,
        "Terugbetaling",
    )
    .await
    .unwrap();
    drop(conn);
    let back = browser.get(&page).await;
    assert!(
        back.body
            .contains(&dutch("order-status-paid-twice-refunded")),
        "{}",
        back.body
    );
    assert!(!back.body.contains(&dutch("order-status-paid-twice")));
}
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_late_report_that_the_first_payment_failed_changes_nothing(pool: PgPool) {
    let shop = shop(pool);
    let (browser, _, _, page) = ordered_one(&shop).await;
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;
    pay_again(&browser, &page).await;
    shop.mollie.pay(&fake(2));
    report(&shop, 2).await;
    let paid = only_order(&shop.pool).await;

    shop.mollie.notify_again(&fake(1));
    report(&shop, 1).await;
    assert_eq!(only_order(&shop.pool).await, paid);
    let page = browser.get(&page).await;
    assert!(
        page.body.contains(&dutch("order-status-paid")),
        "{}",
        page.body
    );
    assert_eq!(outbox(&shop.pool).await.len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_the_hold_the_page_says_the_bread_is_gone_and_paying_again_is_refused(pool: PgPool) {
    let shop = shop(pool);
    let (browser, drop, _, page) = ordered_one(&shop).await;
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;

    shop.clock.advance(orders::HOLD);
    let expired = browser.get(&page).await;
    assert!(
        expired.body.contains(&dutch("order-status-expired")),
        "{}",
        expired.body
    );
    assert!(
        expired
            .body
            .contains(&format!("href=\"/drops/{}\"", drop.day.get()))
    );
    assert!(!expired.body.contains(&pay_again_form(&page)));

    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), page);
    assert_eq!(shop.mollie.created().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_order_starts_at_most_four_payments(pool: PgPool) {
    let shop = shop(pool);
    let (browser, drop, _, page) = ordered_one(&shop).await;
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;
    for n in 2..=4 {
        let reply = pay_again(&browser, &page).await;
        assert_eq!(
            reply.header(LOCATION),
            format!("https://checkout.fake-mollie.test/tr_fake{n}")
        );
        shop.mollie.cancel(&fake(n));
        report(&shop, n).await;
    }
    let last = browser.get(&page).await;
    assert!(
        last.body.contains(&dutch_with(
            "order-status-failed-limit",
            &[("time", "13:15")]
        )),
        "{}",
        last.body
    );
    assert!(!last.body.contains(&pay_again_form(&page)));
    assert!(
        !last
            .body
            .contains(&format!("href=\"/drops/{}\"", drop.day.get())),
        "the bread is still held, so no new order yet"
    );
    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.header(LOCATION), page);
    assert_eq!(shop.mollie.created().len(), 4);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn paying_again_while_mollie_is_down_keeps_the_order_and_says_so(pool: PgPool) {
    let shop = shop(pool);
    let (browser, _, _, page) = ordered_one(&shop).await;
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;

    shop.mollie.set_down(true);
    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    for expected in [
        dutch("checkout-error-payment"),
        dutch_with("order-status-failed", &[("time", "13:15")]),
        pay_again_form(&page),
    ] {
        assert!(reply.body.contains(&expected), "{expected}: {}", reply.body);
    }
    assert_eq!(
        only_order(&shop.pool).await.status,
        OrderStatus::PendingPayment
    );

    shop.mollie.set_down(false);
    let reply = pay_again(&browser, &page).await;
    assert_eq!(
        reply.header(LOCATION),
        "https://checkout.fake-mollie.test/tr_fake2"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn paying_again_from_another_site_is_refused(pool: PgPool) {
    let shop = shop(pool);
    let (browser, _, _, page) = ordered_one(&shop).await;
    let reply = browser
        .post(&format!("{page}/betalen"), &[], false, false)
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(shop.mollie.created().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_signed_in_customer_pays_again_with_the_form_token(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    sqlx::query(
        "INSERT INTO customer (email, name, created_at) VALUES ('vaste@example.org', 'Vaste Klant', now())",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let (browser, token) = signed_in(&shop, "vaste@example.org").await;
    let product_id = bread.get().to_string();
    let qty = format!("aantal-{product_id}");
    browser
        .post(
            &format!("/drops/{}/mandje", drop.day.get()),
            &[
                ("_csrf", token.as_str()),
                ("product", product_id.as_str()),
                (qty.as_str(), "1"),
            ],
            true,
            true,
        )
        .await;
    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("_csrf", token.as_str()),
                ("naam", "Vaste Klant"),
                ("email", "vaste@example.org"),
                ("telefoon", ""),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let page = format!(
        "/bestelling/{}",
        token_of(&shop.pool, only_order(&shop.pool).await.id).await
    );
    shop.mollie.fail(&fake(1));
    report(&shop, 1).await;

    let failed = browser.get(&page).await;
    assert!(
        failed.body.contains(&format!(
            "<input type=\"hidden\" name=\"_csrf\" value=\"{token}\">"
        )),
        "{}",
        failed.body
    );
    let without = pay_again(&browser, &page).await;
    assert_eq!(without.status, StatusCode::FORBIDDEN);
    let reply = browser
        .post(
            &format!("{page}/betalen"),
            &[("_csrf", token.as_str())],
            false,
            true,
        )
        .await;
    assert_eq!(
        reply.header(LOCATION),
        "https://checkout.fake-mollie.test/tr_fake2"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_status_page_asks_mollie_when_the_webhook_is_late(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    let order = only_order(&shop.pool).await;
    let token = token_of(&shop.pool, order.id).await;

    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    let page = browser.get(&format!("/bestelling/{token}")).await;
    assert!(
        page.body.contains(&dutch("order-status-paid")),
        "{}",
        page.body
    );
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_after_the_deadline_is_refused_in_dutch(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    shop.clock.set(ts("2026-10-29T19:00:00Z"));
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-deadline")),
        "{}",
        reply.body
    );
    assert!(shop.mollie.created().is_empty());
    let orders: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_checks_the_form_and_survives_a_mollie_outage(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[("naam", " "), ("email", "geen-mail"), ("ophaalmoment", "")],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    for id in [
        "checkout-error-name",
        "checkout-error-email",
        "checkout-error-pickup",
    ] {
        assert!(reply.body.contains(&dutch(id)), "{id}: {}", reply.body);
    }

    shop.mollie.set_down(true);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        reply.body.contains(&dutch("checkout-error-payment")),
        "{}",
        reply.body
    );
    let cart = browser.get(&format!("/drops/{}", drop.day.get())).await;
    assert!(
        !cart.body.contains(&dutch("cart-empty")),
        "the cart is kept"
    );

    shop.mollie.set_down(false);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let orders: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 1, "no second order, no second hold");
    assert_eq!(
        shop.mollie.created()[0].order,
        only_order(&shop.pool).await.id
    );
    let cart = browser.get(&format!("/drops/{}", drop.day.get())).await;
    assert!(cart.body.contains(&dutch("cart-empty")), "{}", cart.body);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_is_rate_limited_per_client(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let path = format!("/drops/{}/bestellen", drop.day.get());
    for _ in 0..server::shop::CHECKOUT_BURST {
        let reply = browser.post(&path, &[], false, false).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    let reply = browser.post(&path, &[], false, false).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    let page = browser.get(&format!("/drops/{}", drop.day.get())).await;
    assert_eq!(page.status, StatusCode::OK, "only checkout is limited");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn removing_from_another_drop_keeps_the_cart(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let first = open_drop(&mut conn, &saturday(None, true)).await;
    let second = open_drop(
        &mut conn,
        &NewBakeDay {
            date: "2026-11-07".parse().unwrap(),
            ..saturday(None, true)
        },
    )
    .await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, first.day, bread, None).await;
    sliceable(&mut conn, bread).await;
    on_range(&mut conn, second.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", first.day.get())).await;
    let id = bread.get().to_string();
    let sliced = format!("gesneden-{id}");
    browser
        .post(
            &format!("/drops/{}/mandje", first.day.get()),
            &[
                ("product", id.as_str()),
                (&format!("aantal-{id}"), "2"),
                (sliced.as_str(), "ja"),
            ],
            true,
            true,
        )
        .await;
    browser.add(second.day, bread, "0", None).await;
    let page = browser.get(&format!("/drops/{}", first.day.get())).await;
    assert!(!page.body.contains(&dutch("cart-empty")), "{}", page.body);
    let checkout = browser
        .get(&format!("/drops/{}/afrekenen", first.day.get()))
        .await;
    assert!(
        checkout.body.contains("<span>2 × Desem, gesneden</span>"),
        "{}",
        checkout.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_payment_can_be_retried_when_its_hold_has_the_last_bread(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    shop.mollie.set_down(true);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);

    shop.mollie.set_down(false);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let orders: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 1);
    assert_eq!(
        shop.mollie.created()[0].order,
        only_order(&shop.pool).await.id
    );
}

/// Each page loads the session before it takes its own connection, so a full pool
/// cannot leave every request waiting for a second one.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn pages_with_a_session_work_with_a_single_connection(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    std::mem::drop(conn);
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(2))
        .connect_lazy_with((*pool.connect_options()).clone());
    let shop = shop(single);
    let menu = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &menu).await;
    browser.add(drop.day, bread, "1", None).await;
    for path in [menu.clone(), format!("{menu}/afrekenen")] {
        let reply = browser.get(&path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.body);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_cart_that_costs_nothing_is_refused_before_any_hold(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let sample = product(
        &mut conn,
        &Spec {
            name: "Proefstukje",
            price: 0,
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, sample, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, sample, "1", None).await;

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-free")),
        "{}",
        reply.body
    );
    let orders: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);
    assert!(shop.mollie.created().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_line_that_left_the_menu_stays_in_the_cart_as_unavailable(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let rye = product(
        &mut conn,
        &Spec {
            name: "Roggebrood",
            price: 500,
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, rye, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, rye, "1", None).await;
    sqlx::query("UPDATE product SET active = false WHERE id = $1")
        .bind(rye.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let panel = browser.add(drop.day, bread, "2", None).await;
    assert_eq!(panel.status, StatusCode::OK);
    assert!(panel.body.contains("Roggebrood"), "{}", panel.body);
    assert!(
        panel.body.contains(&dutch("cart-line-unavailable")),
        "{}",
        panel.body
    );
    assert!(
        panel
            .body
            .contains(&dutch_with("cart-remove", &[("product", "Roggebrood")])),
        "{}",
        panel.body
    );
    let page = browser.get(&format!("/drops/{}", drop.day.get())).await;
    for body in [&panel.body, &page.body] {
        assert!(body.contains("Roggebrood"), "{body}");
        assert!(body.contains(&dutch("cart-line-unavailable")), "{body}");
        assert!(
            !body.contains("14,00"),
            "the unavailable line is not in the total"
        );
        assert!(body.contains("9,00"), "{body}");
    }

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-unavailable")),
        "{}",
        reply.body
    );
}

/// Holds `create_payment` until the test lets it go, like a slow Mollie.
struct SlowMollie {
    inner: FakePaymentProvider,
    slow_methods: bool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl PaymentProvider for SlowMollie {
    fn payment_methods(
        &self,
        amount: Money,
    ) -> domain::ProviderFuture<'_, Vec<domain::PaymentMethod>> {
        if self.slow_methods {
            return Box::pin(std::future::pending());
        }
        self.inner.payment_methods(amount)
    }

    fn create_payment<'a>(
        &'a self,
        request: &'a domain::NewPayment,
    ) -> domain::ProviderFuture<'a, domain::CreatedPayment> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            self.inner.create_payment(request).await
        })
    }

    fn get_payment<'a>(
        &'a self,
        id: &'a ProviderPaymentId,
    ) -> domain::ProviderFuture<'a, domain::PaymentSnapshot> {
        self.inner.get_payment(id)
    }

    fn refund<'a>(
        &'a self,
        request: &'a domain::RefundRequest,
    ) -> domain::ProviderFuture<'a, domain::CreatedRefund> {
        self.inner.refund(request)
    }

    fn list_payment_fees<'a>(
        &'a self,
        cursor: Option<&'a domain::FeeCursor>,
    ) -> domain::ProviderFuture<'a, domain::FeePage> {
        self.inner.list_payment_fees(cursor)
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_slow_mollie_does_not_hold_a_database_connection(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = Arc::new(FakeClock::new(ts("2026-10-28T12:00:00Z")));
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    std::mem::drop(conn);
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(1))
        .connect_lazy_with((*pool.connect_options()).clone());
    let mollie = Arc::new(SlowMollie {
        inner: FakePaymentProvider::new(),
        slow_methods: false,
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "PUBLIC_URL" => Some(PUBLIC_URL.to_string()),
        _ => None,
    })
    .unwrap();
    let state = AppState::new(single.clone(), Translator::dutch().unwrap(), config)
        .with_clock(clock.clone())
        .with_payments(mollie.clone());
    let shop = Shop {
        app: server::router(state),
        pool: single,
        clock,
        mollie: Arc::new(FakePaymentProvider::new()),
    };
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    let (checkout, calendar) = tokio::join!(browser.checkout(drop.day, &drop.slot), async {
        mollie.entered.notified().await;
        let calendar = send(
            &shop.app,
            Request::get("/drops").body(Body::empty()).unwrap(),
        )
        .await;
        mollie.release.notify_one();
        calendar
    });
    assert_eq!(calendar.status, StatusCode::OK, "{}", calendar.body);
    assert_eq!(checkout.status, StatusCode::SEE_OTHER, "{}", checkout.body);
    assert_eq!(mollie.inner.created().len(), 1);
}

/// The deadline is Thursday 29 October 20:00 Amsterdam time (19:00 UTC).
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_payment_can_be_retried_past_the_deadline_while_its_hold_runs(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    shop.clock.set(ts("2026-10-29T18:59:30Z"));
    shop.mollie.set_down(true);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);

    shop.mollie.set_down(false);
    shop.clock.set(ts("2026-10-29T19:00:30Z"));
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(
        shop.mollie.created()[0].order,
        only_order(&shop.pool).await.id
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_payment_is_not_retried_after_its_hold(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;

    shop.clock.set(ts("2026-10-29T18:59:30Z"));
    shop.mollie.set_down(true);
    browser.checkout(drop.day, &drop.slot).await;

    shop.mollie.set_down(false);
    shop.clock.set(ts("2026-10-29T19:15:00Z"));
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-deadline")),
        "{}",
        reply.body
    );
    assert!(shop.mollie.created().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_status_page_finds_a_late_payment_after_the_hold(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    let order = only_order(&shop.pool).await;
    let token = token_of(&shop.pool, order.id).await;

    shop.clock.advance(SignedDuration::from_mins(20));
    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    let page = browser.get(&format!("/bestelling/{token}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains(&dutch("order-status-refund")),
        "{}",
        page.body
    );
    let due = orders::refunds_due(&mut conn).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].refund_reason, Some(RefundReason::HoldExpired));
    let queued = outbox(&shop.pool).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0].kind, "order_cancelled");

    let again = browser.get(&format!("/bestelling/{token}")).await;
    assert!(again.body.contains(&dutch("order-status-refund")));
    assert_eq!(outbox(&shop.pool).await.len(), 1);
}

async fn failed_first_payment(shop: &Shop, browser: &Browser<'_>, drop: &Drop) {
    shop.mollie.set_down(true);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    shop.mollie.set_down(false);
}

async fn order_statuses(pool: &PgPool) -> Vec<(String, Option<String>)> {
    sqlx::query_as(r#"SELECT status, cancel_reason FROM "order" ORDER BY id"#)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_changed_cart_replaces_the_unpaid_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(3)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    failed_first_payment(&shop, &browser, &drop).await;

    browser.add(drop.day, bread, "2", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(
        order_statuses(&shop.pool).await,
        vec![
            (
                "cancelled".to_owned(),
                Some("replaced_by_customer".to_owned())
            ),
            ("pending_payment".to_owned(), None),
        ]
    );
    let created = shop.mollie.created();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].amount, Money::from_cents(900));
    let left = bakedays::range::availability(
        &mut conn,
        drop.day,
        &orders::Orders::new(shop.clock.as_ref()),
    )
    .await
    .unwrap();
    assert_eq!(
        left[0].remaining,
        bakedays::capacity::Remaining::Pieces(1),
        "the replaced order's hold is free"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_changed_email_replaces_the_unpaid_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    failed_first_payment(&shop, &browser, &drop).await;

    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", "ander@example.org"),
                ("telefoon", ""),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let statuses = order_statuses(&shop.pool).await;
    assert_eq!(statuses.len(), 2);
    assert_eq!(statuses[0].1.as_deref(), Some("replaced_by_customer"));
    let email: String = sqlx::query_scalar(
        r#"SELECT c.email FROM "order" o JOIN customer c ON c.id = o.customer_id
        WHERE o.status = 'pending_payment'"#,
    )
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    assert_eq!(email, "ander@example.org");
    assert_eq!(shop.mollie.created().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unchanged_checkout_pays_the_same_unpaid_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    failed_first_payment(&shop, &browser, &drop).await;

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(
        order_statuses(&shop.pool).await,
        vec![("pending_payment".to_owned(), None)]
    );
    assert_eq!(
        shop.mollie.created()[0].order,
        only_order(&shop.pool).await.id
    );
}

/// The replaced order's Mollie payment exists but its link never reached the customer.
/// Should it be paid anyway, it is refunded with the usual cancellation email.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_late_payment_of_a_replaced_order_is_refunded(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    assert_eq!(
        browser.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );
    let replaced = only_order(&shop.pool).await;
    assert!(
        orders::cancel_pending(
            &mut conn,
            shop.clock.as_ref(),
            replaced.id,
            orders::CancelReason::ReplacedByCustomer
        )
        .await
        .unwrap()
    );

    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    let due = orders::refunds_due(&mut conn).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].refund_reason, Some(RefundReason::OrderCancelled));
    let queued = outbox(&shop.pool).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0].kind, "order_cancelled");
}

async fn checkout_as(browser: &Browser<'_>, drop: &Drop, email: &str) -> Reply {
    browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", email),
                ("telefoon", ""),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            true,
        )
        .await
}

async fn held_order_is_intact(shop: &Shop) {
    assert_eq!(
        order_statuses(&shop.pool).await,
        vec![("pending_payment".to_owned(), None)],
        "the held order stays"
    );
    assert!(shop.mollie.created().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_changed_retry_past_the_deadline_keeps_the_held_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    shop.clock.set(ts("2026-10-29T18:59:30Z"));
    failed_first_payment(&shop, &browser, &drop).await;

    shop.clock.set(ts("2026-10-29T19:00:30Z"));
    let reply = checkout_as(&browser, &drop, "ander@example.org").await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply
            .body
            .contains(&dutch("checkout-error-replace-deadline")),
        "{}",
        reply.body
    );
    held_order_is_intact(&shop).await;

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(
        reply.status,
        StatusCode::SEE_OTHER,
        "unchanged it still pays"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_changed_retry_with_an_invalid_email_keeps_the_held_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    failed_first_payment(&shop, &browser, &drop).await;

    let reply = checkout_as(&browser, &drop, "klant x@example.org").await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("checkout-error-email")),
        "{}",
        reply.body
    );
    held_order_is_intact(&shop).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_changed_retry_exceeding_stock_keeps_the_held_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let rye = product(
        &mut conn,
        &Spec {
            name: "Roggebrood",
            price: 500,
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, rye, Some(1)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    failed_first_payment(&shop, &browser, &drop).await;
    browser.add(drop.day, rye, "1", None).await;

    let (other, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    other.add(drop.day, rye, "1", None).await;
    assert_eq!(
        other.checkout(drop.day, &drop.slot).await.status,
        StatusCode::SEE_OTHER
    );

    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(
        reply.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        reply.body
    );
    let statuses = order_statuses(&shop.pool).await;
    assert_eq!(
        statuses[0],
        ("pending_payment".to_owned(), None),
        "the held order stays: {statuses:?}"
    );
    assert_eq!(statuses.len(), 2, "only the other customer's order is new");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_retry_after_paying_elsewhere_shows_the_paid_order(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    failed_first_payment(&shop, &browser, &drop).await;
    let order = only_order(&shop.pool).await;
    orders::mark_paid(
        &mut conn,
        shop.clock.as_ref(),
        order.id,
        &orders::PaymentReceived {
            reference: "tr_elsewhere".to_owned(),
            amount: order.total,
        },
    )
    .await
    .unwrap();

    let reply = checkout_as(&browser, &drop, "ander@example.org").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let token = token_of(&shop.pool, order.id).await;
    assert_eq!(reply.header(LOCATION), format!("/bestelling/{token}"));
    assert_eq!(order_statuses(&shop.pool).await.len(), 1);
    assert!(shop.mollie.created().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_status_page_asks_mollie_at_most_once_per_ten_seconds(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    let token = token_of(&shop.pool, only_order(&shop.pool).await.id).await;
    let page = format!("/bestelling/{token}");

    assert!(
        browser
            .get(&page)
            .await
            .body
            .contains(&dutch("order-status-waiting"))
    );
    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    shop.clock.advance(SignedDuration::from_secs(9));
    assert!(
        browser
            .get(&page)
            .await
            .body
            .contains(&dutch("order-status-waiting")),
        "no second lookup within ten seconds"
    );
    shop.clock.advance(SignedDuration::from_secs(1));
    assert!(
        browser
            .get(&page)
            .await
            .body
            .contains(&dutch("order-status-paid"))
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_payment_for_a_cancelled_day_gets_the_refund_email(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    days::cancel(
        &mut conn,
        shop.clock.as_ref(),
        drop.day,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .unwrap();

    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    let due = orders::refunds_due(&mut conn).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].refund_reason, Some(RefundReason::DayFinal));
    let queued = outbox(&shop.pool).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0].kind, "order_cancelled");
    let token = token_of(&shop.pool, only_order(&shop.pool).await.id).await;
    let page = browser.get(&format!("/bestelling/{token}")).await;
    assert!(
        page.body.contains(&dutch("order-status-refund")),
        "{}",
        page.body
    );
}

impl Browser<'_> {
    async fn checkout_with_donation(&self, day: BakeDayId, slot: &str, donation: &str) -> Reply {
        self.post(
            &format!("/drops/{}/bestellen", day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", "klant@example.org"),
                ("telefoon", ""),
                ("ophaalmoment", slot),
                ("donatie", donation),
            ],
            false,
            true,
        )
        .await
    }
}

async fn allocation(pool: &PgPool, order: OrderId) -> (String, Option<i64>) {
    sqlx::query_as("SELECT status, charity_id FROM donation_allocation WHERE order_id = $1")
        .bind(order.get())
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_recovering_a_missing_confirmation_issues_a_working_choice_link(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let charity = charity(&mut conn, "Hospice").await;
    let drop = open_drop(&mut conn, &saturday(Some(charity), true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser
        .checkout_with_donation(drop.day, &drop.slot, "bewaren")
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    sqlx::query("UPDATE company SET kvk=NULL")
        .execute(&mut *conn)
        .await
        .unwrap();
    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    assert!(outbox(&shop.pool).await.is_empty());
    let order = only_order(&shop.pool).await;
    company_details(&mut conn).await;
    let mail = jobs::OrderEmails::new(Arc::new(Translator::dutch().unwrap()), PUBLIC_URL);
    assert!(
        jobs::operations::retry(
            &mut conn,
            shop.clock.as_ref(),
            &mail,
            order.id,
            db::audit::Actor::Staff(domain::StaffUserId::new(1))
        )
        .await
        .unwrap()
    );
    let queued = outbox(&shop.pool).await;
    assert_eq!(queued.len(), 1);
    let text = &queued[0].text_body;
    let start = text.find(&format!("{PUBLIC_URL}/donatie/kies/")).unwrap() + PUBLIC_URL.len();
    let link = &text[start..start + "/donatie/kies/".len() + 43];
    let (_, page) = Browser::open(&shop, link).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&dutch("donation-choose-title")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_donation_saved_at_checkout_is_chosen_later_through_its_link(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let voedselbank = charity(&mut conn, "Voedselbank").await;
    let hospice = charity(&mut conn, "Hospice").await;
    let archived = charity(&mut conn, "Oud doel").await;
    sqlx::query("UPDATE charity SET archived_at = now() WHERE id = $1")
        .bind(archived.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let drop = open_drop(&mut conn, &saturday(Some(voedselbank), true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;

    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "2", None).await;
    let form_page = browser
        .get(&format!("/drops/{}/afrekenen", drop.day.get()))
        .await;
    assert!(
        form_page.body.contains("name=\"donatie\""),
        "{}",
        form_page.body
    );
    assert!(form_page.body.contains("<option value=\"drop\" selected>"));
    assert!(form_page.body.contains(&format!(
        "<option value=\"{}\">Hospice</option>",
        hospice.get()
    )));
    assert!(form_page.body.contains("<option value=\"bewaren\">"));
    assert!(
        !form_page.body.contains("Oud doel"),
        "archived charities are not offered"
    );
    assert!(
        form_page.body.contains("3 maanden"),
        "the customer is told up front"
    );

    let refused = browser
        .checkout_with_donation(drop.day, &drop.slot, &archived.get().to_string())
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused.body.contains(&dutch("checkout-error-donation")));
    assert!(
        sqlx::query_scalar::<_, i64>(r#"SELECT count(*) FROM "order""#)
            .fetch_one(&shop.pool)
            .await
            .unwrap()
            == 0,
        "no order and no hold for a refused choice"
    );

    let reply = browser
        .checkout_with_donation(drop.day, &drop.slot, "bewaren")
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    let order = only_order(&shop.pool).await;
    assert_eq!(
        allocation(&shop.pool, order.id).await,
        ("saved".to_owned(), None)
    );

    let queued = outbox(&shop.pool).await;
    let text = &queued[0].text_body;
    let start = text
        .find(&format!("{PUBLIC_URL}/donatie/kies/"))
        .expect("choose link")
        + PUBLIC_URL.len();
    let link = text[start..start + "/donatie/kies/".len() + 43].to_owned();

    let (chooser, page) = Browser::open(&shop, &link).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(
        page.header(axum::http::header::CACHE_CONTROL),
        "private, no-store"
    );
    assert!(page.body.contains(&dutch("donation-choose-title")));
    assert!(page.body.contains(&order.number.to_string()));
    assert!(page.body.contains(&format!(
        "<option value=\"{}\">Hospice</option>",
        hospice.get()
    )));

    let hospice_id = hospice.get().to_string();
    let forged = chooser
        .post(&link, &[("goed-doel", &hospice_id)], false, false)
        .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(
        allocation(&shop.pool, order.id).await,
        ("saved".to_owned(), None)
    );

    let unknown = chooser
        .post(&link, &[("goed-doel", "nee")], false, true)
        .await;
    assert_eq!(unknown.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(unknown.body.contains(&dutch("donation-choose-error")));

    let chosen = chooser
        .post(&link, &[("goed-doel", &hospice_id)], false, true)
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.body);
    assert!(chosen.body.contains(&dutch("donation-chosen-title")));
    assert_eq!(
        allocation(&shop.pool, order.id).await,
        ("earmarked".to_owned(), Some(hospice.get()))
    );

    let used = chooser.get(&link).await;
    assert_eq!(used.status, StatusCode::NOT_FOUND);
    assert!(used.body.contains(&dutch("donation-link-failed-title")));
    let junk = chooser.get("/donatie/kies/kapot").await;
    assert_eq!(junk.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_normal_sale_asks_nothing_about_donations(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let page = browser
        .get(&format!("/drops/{}/afrekenen", drop.day.get()))
        .await;
    assert!(!page.body.contains("name=\"donatie\""));
    let reply = browser
        .checkout_with_donation(drop.day, &drop.slot, "bewaren")
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "the field is ignored");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_computed_ingredient_list_shows_allergens_in_bold(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    for change in [
        "UPDATE product SET ingredient_names = '{tarwebloem,water,zout}',
            ingredient_emphasis = '{t,f,f}', ingredient_text = 'tarwebloem, water, zout'",
        "UPDATE product SET allergens_approved_by = (SELECT id FROM staff_user LIMIT 1),
            allergens_approved_at = now()",
    ] {
        sqlx::query(change).execute(&mut *conn).await.unwrap();
    }
    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert!(
        reply
            .body
            .contains("<strong>tarwebloem</strong>, water, zout"),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_compound_ingredient_shows_its_parts_in_brackets(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    for change in [
        "UPDATE product SET ingredient_names = '{tarwebloem,vulling,suiker,boter,zout}',
            ingredient_emphasis = '{t,f,f,t,f}', ingredient_depth = '{0,0,1,1,0}',
            ingredient_text = 'tarwebloem, vulling (suiker, boter), zout'",
        "UPDATE product SET allergens_approved_by = (SELECT id FROM staff_user LIMIT 1),
            allergens_approved_at = now()",
    ] {
        sqlx::query(change).execute(&mut *conn).await.unwrap();
    }
    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert!(
        reply.body.contains(
            "<strong>tarwebloem</strong>, vulling (suiker, <strong>boter</strong>), zout"
        ),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_drop_page_is_titled_bread_drop_and_its_date(pool: PgPool) {
    let shop = shop(pool);
    let drop = {
        let mut conn = shop.pool.acquire().await.unwrap();
        open_drop(&mut conn, &saturday(None, true)).await
    };
    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert!(
        reply
            .body
            .contains("<title>Bread Drop zaterdag 31 oktober 2026 ·"),
        "{}",
        reply.body
    );
    assert!(
        reply
            .body
            .contains("<h1>Bread Drop zaterdag 31 oktober 2026</h1>"),
        "{}",
        reply.body
    );
}

/// The markup of the product card that holds `name`.
fn tile_of<'a>(html: &'a str, name: &str) -> &'a str {
    let at = html
        .find(&format!("<h3 class=\"product-name\">{name}</h3>"))
        .unwrap_or_else(|| panic!("{name} missing:\n{html}"));
    let start = html[..at].rfind("<article").expect("card start");
    let end = html[at..].find("</article>").expect("card end") + at;
    &html[start..end]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_menu_is_a_grid_of_cards_with_a_stepper_and_the_cart_beside_it(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let free = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            pwyw: Some((300, 900)),
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, Some(5)).await;
    on_range(&mut conn, drop.day, free, None).await;

    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let html = reply.body;
    assert!(
        html.contains("<main id=\"inhoud\" class=\"site-main site-main-bands\">"),
        "{html}"
    );
    assert!(
        html.contains("<div class=\"panel\" data-tone=\"peach\">"),
        "{html}"
    );
    let header = &html[..html.find("</header>").expect("header")];
    assert!(
        header.contains("<a class=\"site-nav-basket\" id=\"mandje-link\" href=\"#mandje\">"),
        "{header}"
    );
    assert!(header.contains(&dutch("site-nav-basket")), "{header}");

    let grid = html.find("<div class=\"product-grid\">").expect("grid");
    let cart = html
        .find("<section class=\"cart\" id=\"mandje\"")
        .expect("cart");
    let split = html
        .find("<div class=\"split drop-split\">")
        .expect("split");
    assert!(split < grid && grid < cart, "{html}");

    let tile = tile_of(&html, "Desem");
    let id = bread.get();
    assert!(
        tile.starts_with(&format!(
            "<article class=\"product-tile\" id=\"product-{id}\">"
        )),
        "{tile}"
    );
    assert!(
        tile.contains("<div class=\"product-photo\" aria-hidden=\"true\">"),
        "{tile}"
    );
    assert!(
        tile.contains(&format!(
            "<input class=\"stepper-value\" type=\"number\" inputmode=\"numeric\" id=\"aantal-{id}\" name=\"aantal-{id}\" value=\"1\" min=\"0\" max=\"5\">"
        )),
        "{tile}"
    );
    for (step, label) in [("down", "stepper-less"), ("up", "stepper-more")] {
        assert!(
            tile.contains(&format!(
                "<button type=\"button\" class=\"stepper-button\" data-step=\"{step}\" aria-label=\"{}: Desem\">",
                dutch(label),
            )),
            "{tile}"
        );
    }
    let buy = &tile[tile.find("<div class=\"product-buy\">").expect("buy row")..];
    assert!(
        buy.contains("<span class=\"price\">€\u{a0}4,50</span>"),
        "{buy}"
    );
    assert!(buy.contains("class=\"stepper\""), "{buy}");
    assert!(
        tile.contains(&format!(
            "<form class=\"product-order\" id=\"bestel-{id}\" method=\"post\""
        )),
        "{tile}"
    );
    assert!(
        tile.contains(&format!(
            "<button type=\"submit\" class=\"button button-primary\" id=\"knop-{id}\"><span class=\"button-label\">{}</span></button>",
            dutch("product-add")
        )),
        "{tile}"
    );
    assert!(tile.contains("Nog 5 over"), "{tile}");
    assert!(tile.contains(&dutch("allergen-contains")), "{tile}");
    assert!(
        tile.contains(&dutch("allergen-cereals_containing_gluten")),
        "{tile}"
    );
    assert!(tile.contains("Tarwebloem, water, zout"), "{tile}");

    let tile = tile_of(&html, "Rogge");
    let id = free.get();
    assert!(
        tile.contains(&format!(
            "id=\"aantal-{id}\" name=\"aantal-{id}\" value=\"1\" min=\"0\" max=\"12\">"
        )),
        "{tile}"
    );
    assert!(tile.contains(&format!("name=\"prijs-{id}\"")), "{tile}");
    assert!(!tile.contains(" over<"), "{tile}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_sold_out_product_shows_a_pill_and_cannot_be_ordered(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let other = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    on_range(&mut conn, drop.day, other, Some(5)).await;

    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);

    let (_, reply) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let tile = tile_of(&reply.body, "Desem");
    assert!(
        tile.starts_with(&format!(
            "<article class=\"product-tile product-tile-sold-out\" id=\"product-{}\">",
            bread.get()
        )),
        "{tile}"
    );
    assert!(
        tile.contains(&format!(
            "<span class=\"pill pill-alert\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>{}</span>",
            dutch("product-sold-out")
        )),
        "{tile}"
    );
    assert!(!tile.contains("name=\"aantal-"), "{tile}");
    assert!(!tile.contains("class=\"stepper\""), "{tile}");
    assert!(tile.contains(" disabled>"), "{tile}");
    assert!(tile.contains(&dutch("allergen-contains")), "{tile}");
    assert!(tile.contains("Tarwebloem, water, zout"), "{tile}");
    assert!(
        tile_of(&reply.body, "Rogge").contains("class=\"stepper\""),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_home_page_shows_the_menu_of_the_open_drop_to_look_at(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let unapproved = product(
        &mut conn,
        &Spec {
            name: "Eierkoek",
            allergens: &["eggs"],
            ingredients: "Geheime eieren",
            approved: false,
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, Some(5)).await;
    on_range(&mut conn, drop.day, unapproved, None).await;

    let (_, reply) = Browser::open(&shop, "/").await;
    assert_eq!(reply.status, StatusCode::OK);
    let html = reply.body;
    let link = format!("href=\"/drops/{}\"", drop.day.get());
    let card = &html[html
        .find("<div class=\"card drop-feature\">")
        .expect("card")..];
    let card = &card[..card.find("<div class=\"product-grid\">").expect("menu")];
    assert!(card.contains("<dl class=\"drop-facts\">"), "{card}");
    assert!(
        card.contains(">za 31 okt 11:00–12:00</time> De Proef"),
        "{card}"
    );
    assert!(card.contains(&dutch("drop-label-order-until")), "{card}");
    assert!(card.contains(&dutch("drop-status-open")), "{card}");
    assert!(
        card.contains(&format!(
            "<a class=\"button button-primary\" {link}>{}</a>",
            dutch("drop-order-button")
        )),
        "{card}"
    );
    assert_eq!(html.matches(&link).count(), 2, "{html}");
    let after_menu = &html[html.rfind("</article>").expect("menu")..];
    assert!(
        after_menu.starts_with(&format!(
            "</article>\n\n</div>\n<p><a class=\"button button-primary\" {link}>{}</a></p>",
            dutch("drop-order-button")
        )),
        "{after_menu}"
    );

    let tile = tile_of(&html, "Desem");
    assert!(
        tile.contains("<div class=\"product-photo\" aria-hidden=\"true\">"),
        "{tile}"
    );
    assert!(tile.contains("Lekker brood"), "{tile}");
    assert!(
        tile.contains("<span class=\"price\">€\u{a0}4,50</span>"),
        "{tile}"
    );
    assert!(tile.contains("Nog 5 over"), "{tile}");
    assert!(tile.contains(&dutch("allergen-contains")), "{tile}");
    assert!(
        tile.contains(&dutch("allergen-cereals_containing_gluten")),
        "{tile}"
    );
    assert!(tile.contains("Tarwebloem, water, zout"), "{tile}");
    for absent in ["<form", "<button", "<input", "stepper"] {
        assert!(!tile.contains(absent), "{absent} in {tile}");
    }

    let tile = tile_of(&html, "Eierkoek");
    assert!(tile.contains(&dutch("product-allergens-pending")), "{tile}");
    assert!(!html.contains(&dutch("allergen-eggs")), "{html}");
    assert!(!html.contains("Geheime eieren"), "{html}");

    assert!(!html.contains("id=\"mandje\""), "{html}");
    assert!(!html.contains("site-nav-basket"), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_card_shows_what_is_in_the_cart(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let loaf = product(
        &mut conn,
        &Spec {
            pwyw: Some((300, 900)),
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, loaf, Some(5)).await;

    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, loaf, "2", Some("7,50")).await;
    let html = browser.get(&path).await.body;
    let tile = tile_of(&html, "Desem");
    let id = loaf.get();
    assert!(
        tile.contains(&format!(
            "id=\"aantal-{id}\" name=\"aantal-{id}\" value=\"2\" min=\"0\" max=\"5\">"
        )),
        "{tile}"
    );
    assert!(
        tile.contains(&format!("name=\"prijs-{id}\" value=\"7,50\"")),
        "{tile}"
    );
}

async fn drop_alerts(pool: &PgPool, on: bool) {
    sqlx::query("UPDATE company SET drop_alerts = $1")
        .bind(on)
        .execute(pool)
        .await
        .unwrap();
}

async fn checkout_asking_for_alerts(pool: PgPool, on: bool) -> (Reply, orders::Order) {
    let shop = shop(pool);
    drop_alerts(&shop.pool, on).await;
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(3)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let form_page = browser
        .get(&format!("/drops/{}/afrekenen", drop.day.get()))
        .await;
    assert_eq!(form_page.status, StatusCode::OK);
    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", "klant@example.nl"),
                ("telefoon", ""),
                ("ophaalmoment", &drop.slot),
                ("nieuwsbrief", "ja"),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    (form_page, only_order(&shop.pool).await)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_offers_drop_alerts_only_while_the_shop_sends_them(pool: PgPool) {
    let (form_page, order) = checkout_asking_for_alerts(pool.clone(), false).await;
    assert!(
        !form_page.body.contains("nieuwsbrief"),
        "{}",
        form_page.body
    );
    assert!(!form_page.body.contains(&dutch("checkout-marketing")));
    assert!(!order.marketing_opt_in, "a posted wish is not kept");
    let subscribers: i64 = sqlx::query_scalar("SELECT count(*) FROM subscriber")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(subscribers, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_keeps_the_wish_for_drop_alerts_while_the_shop_sends_them(pool: PgPool) {
    let (form_page, order) = checkout_asking_for_alerts(pool, true).await;
    assert!(
        form_page
            .body
            .contains("name=\"nieuwsbrief\" value=\"ja\">"),
        "{}",
        form_page.body
    );
    assert!(order.marketing_opt_in);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn switching_alerts_off_keeps_the_retry_of_a_held_order(pool: PgPool) {
    let shop = shop(pool);
    drop_alerts(&shop.pool, true).await;
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let path = format!("/drops/{}/bestellen", drop.day.get());
    let fields = [
        ("naam", "Test Klant"),
        ("email", "klant@example.nl"),
        ("telefoon", ""),
        ("ophaalmoment", drop.slot.as_str()),
    ];
    let mut asking = fields.to_vec();
    asking.push(("nieuwsbrief", "ja"));
    shop.clock.set(ts("2026-10-29T18:59:30Z"));
    shop.mollie.set_down(true);
    let reply = browser.post(&path, &asking, false, true).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    shop.mollie.set_down(false);

    drop_alerts(&shop.pool, false).await;
    shop.clock.set(ts("2026-10-29T19:00:30Z"));
    let reply = browser.post(&path, &fields, false, true).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(
        order_statuses(&shop.pool).await,
        vec![("pending_payment".to_owned(), None)],
        "the held order is paid for, not replaced"
    );
    assert_eq!(shop.mollie.created().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_card_says_when_its_price_is_a_suggestion(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let fixed = product(&mut conn, &BREAD).await;
    let free = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            price: 600,
            pwyw: Some((300, 900)),
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, fixed, None).await;
    on_range(&mut conn, drop.day, free, None).await;
    let suggested = format!(
        "<p class=\"price-suggested\"><span class=\"price-note\">{}</span> <span class=\"price\">€\u{a0}6,00</span>",
        dutch("product-price-suggested")
    );
    let choose = format!(
        " <span class=\"price-note\">{}</span></p>",
        dutch("product-price-choose")
    );

    let (_, home) = Browser::open(&shop, "/").await;
    let tile = tile_of(&home.body, "Rogge");
    assert!(tile.contains(&format!("{suggested}{choose}")), "{tile}");
    let tile = tile_of(&home.body, "Desem");
    assert!(
        tile.contains("<span class=\"price\">€\u{a0}4,50</span>"),
        "{tile}"
    );
    for gone in ["price-suggested", "price-note"] {
        assert!(!tile.contains(gone), "{gone} in {tile}");
    }

    let (_, page) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let tile = tile_of(&page.body, "Rogge");
    assert!(tile.contains(&format!("{suggested}</p>")), "{tile}");
    assert!(tile.contains(&dutch("product-your-price")), "{tile}");
    assert_eq!(tile.matches("price-note").count(), 1, "{tile}");
    let tile = tile_of(&page.body, "Desem");
    assert!(!tile.contains("price-suggested"), "{tile}");
    assert!(
        tile.contains("<span class=\"price\">€\u{a0}4,50</span>"),
        "{tile}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_is_opt_in_for_one_sold_out_product_and_separate_from_drop_alerts(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let path = format!("/drops/{}", drop.day.get());
    let signup = format!("{path}/wachtlijst/{}", bread.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    assert!(!browser.get(&path).await.body.contains(&signup));
    sqlx::query("UPDATE company SET waitlist_enabled = true")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(browser.get(&path).await.body.contains(&signup));
    let page = browser.get(&signup).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Desem"));
    let token = csrf_of(&page.body);
    let fields = [
        ("_csrf", token.as_str()),
        ("email", "bakker@example.org"),
        ("shown", "1"),
    ];
    assert_eq!(
        browser.post(&signup, &fields, false, true).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut consent = fields.to_vec();
    consent.push(("consent", "ja"));
    for _ in 0..2 {
        assert_eq!(
            browser.post(&signup, &consent, false, true).await.status,
            StatusCode::OK
        );
    }
    let confirmations = "SELECT text_body FROM email_outbox WHERE kind = 'waitlist_confirmation'";
    let mails: Vec<String> = sqlx::query_scalar(confirmations)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert_eq!(mails.len(), 1);
    let link = |mail: &str, prefix: &str| {
        let (_, tail) = mail.split_once(prefix).unwrap();
        format!("{prefix}{}", &tail[..43])
    };
    let old_leave = link(&mails[0], "/wachtlijst/afmelden/");
    shop.clock.advance(notify::subscribers::RESEND_AFTER);
    assert_eq!(
        browser.post(&signup, &consent, false, true).await.status,
        StatusCode::OK
    );
    let mails: Vec<String> = sqlx::query_scalar(confirmations)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    assert_eq!(mails.len(), 2);
    let latest = mails
        .iter()
        .find(|mail| !mail.contains(&old_leave))
        .unwrap();
    let confirm = link(latest, "/wachtlijst/bevestig/");
    let leave = link(latest, "/wachtlijst/afmelden/");
    let page = browser.get(&confirm).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&dutch("waitlist-confirm-submit")));
    let confirmed = "SELECT confirmed_at IS NOT NULL FROM waitlist";
    let active: bool = sqlx::query_scalar(confirmed)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert!(!active, "a mail scanner opening the link must not opt in");
    let token = csrf_of(&page.body);
    let reply = browser
        .post(&confirm, &[("_csrf", &token)], false, true)
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(&dutch("waitlist-confirmed")));
    let page = browser.get(&old_leave).await;
    let token = csrf_of(&page.body);
    let reply = browser
        .post(&old_leave, &[("_csrf", &token)], false, true)
        .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert!(reply.body.contains(&dutch("waitlist-leave-expired")));
    assert!(!reply.body.contains(&dutch("waitlist-left")));
    let active: bool = sqlx::query_scalar(confirmed)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert!(active);
    let page = browser.get(&leave).await;
    assert_eq!(page.status, StatusCode::OK);
    let token = csrf_of(&page.body);
    assert_eq!(
        browser
            .post(&leave, &[("_csrf", &token)], false, true)
            .await
            .status,
        StatusCode::OK
    );
    let counts: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM waitlist), (SELECT count(*) FROM subscriber)")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(counts, (0, 0));
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    assert!(!browser.get(&path).await.body.contains(&signup));
    assert_eq!(browser.get(&signup).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_checks_stock_again_before_sending_and_stops_at_cutoff(pool: PgPool) {
    let shop = shop(pool);
    let clock = shop.clock.as_ref();
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    browser.checkout(drop.day, &drop.slot).await;
    sqlx::query("UPDATE company SET waitlist_enabled = true")
        .execute(&mut *conn)
        .await
        .unwrap();
    let links = notify::subscribers::Links::new(PUBLIC_URL);
    let dutch = Translator::dutch().unwrap();
    let composer = notify::Company::load(&mut conn).await.unwrap();
    let composer = notify::Composer::new(&dutch, &composer);
    let mut first_leave = String::new();
    for email in ["skip@example.org", "first@example.org", "next@example.org"] {
        notify::waitlist::subscribe(&mut conn, clock, &composer, &links, drop.day, bread, email)
            .await
            .unwrap();
        if email.starts_with("skip") {
            continue;
        }
        let body: String = sqlx::query_scalar(
            "SELECT text_body FROM email_outbox WHERE kind = 'waitlist_confirmation' AND to_address = $1")
            .bind(email).fetch_one(&mut *conn).await.unwrap();
        let token = &body.split_once("/wachtlijst/bevestig/").unwrap().1[..43];
        if email == "first@example.org" {
            first_leave = body.split_once("/wachtlijst/afmelden/").unwrap().1[..43].to_owned();
        }
        assert!(
            notify::waitlist::confirm(&mut conn, clock, token)
                .await
                .unwrap()
        );
    }
    let sender = testkit::FakeEmailSender::new();
    notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    let notices = || {
        sender
            .sent()
            .into_iter()
            .filter(|m| m.email.kind == notify::EmailKind::WaitlistNotice)
            .map(|m| m.email.to)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
    clock.advance(orders::HOLD);
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
    on_range(&mut conn, drop.day, bread, Some(0)).await;
    notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert!(notices().is_empty());
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        1
    );
    notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert_eq!(notices(), ["first@example.org"]);
    assert!(
        notify::waitlist::unsubscribe(&mut conn, &first_leave)
            .await
            .unwrap()
    );
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        1
    );
    clock.set(ts("2026-10-29T19:00:00Z"));
    notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert_eq!(notices(), ["first@example.org"]);
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM waitlist")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_retry_uses_the_extended_deadline_only_for_stock_notices(pool: PgPool) {
    let shop = shop(pool);
    let clock = shop.clock.as_ref();
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    on_range(&mut conn, drop.day, bread, Some(0)).await;
    catalog::company::set_waitlist_enabled(&mut conn, true)
        .await
        .unwrap();
    let links = notify::subscribers::Links::new(PUBLIC_URL);
    let dutch = Translator::dutch().unwrap();
    let company = notify::Company::load(&mut conn).await.unwrap();
    let composer = notify::Composer::new(&dutch, &company);
    let sender = testkit::FakeEmailSender::new();
    let mut late_token = String::new();
    for email in [
        "first@example.org",
        "late@example.org",
        "pending@example.org",
    ] {
        notify::waitlist::subscribe(&mut conn, clock, &composer, &links, drop.day, bread, email)
            .await
            .unwrap();
        if email == "late@example.org" {
            notify::send_pending(&mut conn, &sender, clock, 10)
                .await
                .unwrap();
            let sent = sender.sent();
            late_token = sent[1]
                .email
                .text
                .split_once("/wachtlijst/bevestig/")
                .unwrap()
                .1[..43]
                .to_owned();
        }
        if email == "first@example.org" {
            notify::send_pending(&mut conn, &sender, clock, 10)
                .await
                .unwrap();
            let sent = sender.sent();
            let body = &sent[0].email.text;
            let token = &body.split_once("/wachtlijst/bevestig/").unwrap().1[..43];
            assert!(
                notify::waitlist::confirm(&mut conn, clock, token)
                    .await
                    .unwrap()
            );
            clock.set(ts("2026-10-29T18:59:30Z"));
        }
    }
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        1
    );
    for _ in 0..2 {
        sender.fail_next(notify::SendError::Transient("timeout".to_owned()));
    }
    let first = notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert_eq!(first.retrying, 2);
    days::update_schedule(
        &mut conn,
        drop.day,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts(OPEN_DROP_OPENS)),
            cutoff_at: Some(ts("2026-10-29T20:00:00Z")),
        },
    )
    .await
    .unwrap();
    clock.set(ts("2026-10-29T19:00:30Z"));
    assert!(
        !notify::waitlist::confirm(&mut conn, clock, &late_token)
            .await
            .unwrap()
    );
    let retry = notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert_eq!((retry.sent, retry.failed), (1, 1));
    let sent = sender.sent();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2].email.kind, notify::EmailKind::WaitlistNotice);
    assert_eq!(sent[2].email.to, "first@example.org");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_released_order_opens_one_place_but_a_cancelled_drop_sends_nothing(pool: PgPool) {
    let shop = shop(pool);
    let clock = shop.clock.as_ref();
    let (_, drop, order, _) = ordered_one(&shop).await;
    let mut conn = shop.pool.acquire().await.unwrap();
    let bread = bakedays::range::list_products(&mut conn, drop.day)
        .await
        .unwrap()[0]
        .product_id;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    sqlx::query("UPDATE company SET waitlist_enabled = true")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO waitlist (bake_day_id, product_id, email, created_at, confirmed_at, leave_hash)
        SELECT bake_day_id, product_id, 'wait@example.org', '2026-10-28T11:00:00Z',
            '2026-10-28T11:05:00Z', 'secret' FROM bake_day_product")
        .execute(&mut *conn).await.unwrap();
    let links = notify::subscribers::Links::new(PUBLIC_URL);
    let dutch = Translator::dutch().unwrap();
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
    sqlx::query(
        r#"UPDATE "order" SET status = 'cancelled', cancel_reason = 'customer' WHERE id = $1"#,
    )
    .bind(order.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let mut other = shop.pool.acquire().await.unwrap();
    let (a, b) = tokio::join!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links),
        notify::waitlist::tick(&mut other, clock, &dutch, &links)
    );
    assert_eq!(a.unwrap() + b.unwrap(), 1);
    days::cancel(&mut conn, clock, drop.day, "Ziek", Actor::System("test"))
        .await
        .unwrap();
    let sender = testkit::FakeEmailSender::new();
    notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert!(
        !sender
            .sent()
            .iter()
            .any(|m| m.email.kind == notify::EmailKind::WaitlistNotice)
    );
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM waitlist")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_shares_pickup_capacity_across_products_at_queue_and_delivery(pool: PgPool) {
    let shop = shop(pool);
    let clock = shop.clock.as_ref();
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let links = notify::subscribers::Links::new(PUBLIC_URL);
    let dutch = Translator::dutch().unwrap();
    catalog::company::set_waitlist_enabled(&mut conn, true)
        .await
        .unwrap();
    for (name, email) in [
        ("Desem", "first@example.org"),
        ("Rogge", "next@example.org"),
    ] {
        let bread = product(&mut conn, &Spec { name, ..BREAD }).await;
        on_range(&mut conn, drop.day, bread, Some(1)).await;
        sqlx::query(
            "INSERT INTO waitlist (bake_day_id, product_id, email, created_at, confirmed_at, leave_hash)
             VALUES ($1, $2, $3, '2026-10-28T11:00:00Z', '2026-10-28T11:05:00Z', convert_to($3, 'UTF8'))")
            .bind(drop.day.get()).bind(bread.get()).bind(email)
            .execute(&mut *conn).await.unwrap();
    }
    for (slots, expected) in [(1_i32, 1), (1, 0), (2, 1), (1, 0)] {
        sqlx::query("UPDATE pickup_slot SET max_orders = $1")
            .bind(slots)
            .execute(&mut *conn)
            .await
            .unwrap();
        assert_eq!(
            notify::waitlist::tick(&mut conn, clock, &dutch, &links)
                .await
                .unwrap(),
            expected
        );
    }
    let sender = testkit::FakeEmailSender::new();
    notify::send_pending(&mut conn, &sender, clock, 10)
        .await
        .unwrap();
    assert_eq!(sender.sent().len(), 1);
    assert_eq!(sender.sent()[0].email.to, "first@example.org");
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_turning_off_removes_signups_and_pending_mail_before_switching_on_again(
    pool: PgPool,
) {
    let shop = shop(pool);
    let clock = shop.clock.as_ref();
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    on_range(&mut conn, drop.day, bread, Some(0)).await;
    let links = notify::subscribers::Links::new(PUBLIC_URL);
    let dutch = Translator::dutch().unwrap();
    let company = notify::Company::load(&mut conn).await.unwrap();
    let composer = notify::Composer::new(&dutch, &company);
    catalog::company::set_waitlist_enabled(&mut conn, true)
        .await
        .unwrap();
    for email in ["first@example.org", "next@example.org"] {
        notify::waitlist::subscribe(&mut conn, clock, &composer, &links, drop.day, bread, email)
            .await
            .unwrap();
    }
    sqlx::query(
        "UPDATE waitlist SET confirmed_at = created_at, confirm_hash = NULL
        WHERE email = 'first@example.org'",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    assert_eq!(
        notify::waitlist::tick(&mut conn, clock, &dutch, &links)
            .await
            .unwrap(),
        1
    );
    on_range(&mut conn, drop.day, bread, Some(0)).await;
    let mut other = shop.pool.acquire().await.unwrap();
    let (a, b) = tokio::join!(
        notify::waitlist::subscribe(
            &mut other,
            clock,
            &composer,
            &links,
            drop.day,
            bread,
            "last@example.org"
        ),
        catalog::company::set_waitlist_enabled(&mut conn, false)
    );
    a.unwrap();
    b.unwrap();
    catalog::company::set_waitlist_enabled(&mut conn, true)
        .await
        .unwrap();
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM waitlist), (SELECT count(*) FROM email_outbox
            WHERE kind LIKE 'waitlist_%' AND status = 'pending')",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_sold_out_drop_says_so_in_one_line_and_has_no_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(1)).await;
    let path = format!("/drops/{}", drop.day.get());

    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);

    let (_, reply) = Browser::open(&shop, &path).await;
    let html = reply.body;
    assert_eq!(
        html.matches("<div class=\"alert alert-info\"").count(),
        1,
        "{html}"
    );
    assert!(
        html.contains(&format!(
            "<p class=\"alert-text\">{}</p>",
            dutch("drop-state-sold-out")
        )),
        "{html}"
    );
    for gone in ["id=\"mandje\"", "site-nav-basket", "drop-split"] {
        assert!(!html.contains(gone), "{gone} in {html}");
    }
    assert!(
        tile_of(&html, "Desem").contains(&dutch("product-sold-out")),
        "{html}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_cart_from_before_the_deadline_stays_visible_after_it(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let path = format!("/drops/{}", drop.day.get());

    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, bread, "2", None).await;
    shop.clock.set(ts("2026-10-29T19:00:00Z"));

    let html = browser.get(&path).await.body;
    assert!(
        html.contains(&dutch("drop-state-deadline-passed")),
        "{html}"
    );
    let cart = &html[html
        .find("<section class=\"cart\" id=\"mandje\"")
        .expect("cart")..];
    assert!(cart.contains("Desem"), "{cart}");
    assert!(!cart.contains("/afrekenen"), "{cart}");
    assert!(cart.contains("name=\"aantal-"), "{cart}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_drop_with_a_menu_that_is_not_open_yet_says_when_it_opens(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = days::create(&mut conn, &saturday(None, true))
        .await
        .unwrap();
    days::update_schedule(
        &mut conn,
        day.id,
        &Schedule {
            online_ordering: true,
            menu_publish_at: Some(ts("2026-10-01T00:00:00Z")),
            opens_at: Some(ts("2026-10-28T17:00:00Z")),
            cutoff_at: day.cutoff_at,
        },
    )
    .await
    .unwrap();
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, day.id, bread, None).await;
    let path = format!("/drops/{}", day.id.get());

    let (browser, reply) = Browser::open(&shop, &path).await;
    let html = reply.body;
    assert_eq!(
        html.matches("<div class=\"alert alert-info\"").count(),
        1,
        "{html}"
    );
    assert!(
        html.contains(&format!(
            "<p class=\"alert-text\">{}</p>",
            dutch_with("drop-state-opens", &[("when", "wo 28 okt 18:00")])
        )),
        "{html}"
    );
    let tile = tile_of(&html, "Desem");
    assert!(!tile.contains("<form"), "{tile}");
    assert!(tile.contains(" disabled>"), "{tile}");
    for gone in ["id=\"mandje\"", "site-nav-basket", "drop-split"] {
        assert!(!html.contains(gone), "{gone} in {html}");
    }

    let id = bread.get().to_string();
    let qty = format!("aantal-{id}");
    let reply = browser
        .post(
            &format!("{path}/mandje"),
            &[("product", id.as_str()), (qty.as_str(), "1")],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        reply.body.matches("<div class=\"alert ").count(),
        1,
        "{}",
        reply.body
    );
    assert!(!reply.body.contains("id=\"mandje\""), "{}", reply.body);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_webhook_asks_mollie_only_about_payments_we_started(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let order = only_order(&shop.pool).await;
    let recorded: Vec<(String, String)> =
        sqlx::query_as("SELECT provider_payment_id, status FROM payment")
            .fetch_all(&shop.pool)
            .await
            .unwrap();
    assert_eq!(
        recorded,
        [("tr_fake1".to_owned(), "open".to_owned())],
        "the payment is recorded before the customer gets the pay link"
    );

    let stranger = shop
        .mollie
        .create_payment(&domain::NewPayment {
            amount: order.total,
            description: "Bestelling".into(),
            redirect_url: format!("{PUBLIC_URL}/bestelling"),
            webhook_url: format!("{PUBLIC_URL}/webhooks/mollie"),
            order: order.id,
            methods: Vec::new(),
            idempotency_key: None,
        })
        .await
        .unwrap();
    shop.mollie.pay(&stranger.id);
    for body in [format!("id={}", stranger.id), "id=tr_madeup1".to_owned()] {
        let reply = webhook(&shop, &body).await;
        assert_eq!(reply.status, StatusCode::OK, "{body}");
    }
    assert_eq!(shop.mollie.lookups(), 0);
    assert_eq!(
        only_order(&shop.pool).await.status,
        OrderStatus::PendingPayment
    );

    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    let reply = webhook(&shop, "id=tr_fake1").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(shop.mollie.lookups(), 1);
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_webhook_is_rate_limited_per_client(pool: PgPool) {
    let shop = shop(pool);
    assert_eq!(server::shop::WEBHOOK_BURST, 120);
    // Malformed bodies never reach the database, so the burst is over well within the
    // second it takes the limiter to give one call back.
    for n in 0..server::shop::WEBHOOK_BURST {
        let reply = webhook(&shop, "id=").await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "call {n}");
    }
    let reply = webhook(&shop, "id=tr_madeup").await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(reply.headers.contains_key("retry-after"));
    let mut other = Request::post("/webhooks/mollie")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("id=tr_madeup"))
        .unwrap();
    other.extensions_mut().insert(ConnectInfo(
        "192.0.2.11:5000".parse::<SocketAddr>().unwrap(),
    ));
    let response = shop.app.clone().oneshot(other).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "another address");
    assert_eq!(shop.mollie.lookups(), 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_shop_takes_at_most_twelve_pieces_of_a_product(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let buns = product(
        &mut conn,
        &Spec {
            name: "Bolletjes",
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, buns, Some(5)).await;
    let (browser, page) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert!(page.body.contains(" max=\"12\""), "{}", page.body);
    assert!(page.body.contains(" max=\"5\""), "{}", page.body);

    let reply = browser.add(drop.day, bread, "13", None).await;
    assert!(
        reply
            .body
            .contains(&dutch_with("cart-error-qty", &[("max", "12")])),
        "{}",
        reply.body
    );
    let reply = browser.add(drop.day, bread, "12", None).await;
    assert!(
        !reply
            .body
            .contains(&dutch_with("cart-error-qty", &[("max", "12")])),
        "{}",
        reply.body
    );
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(only_order(&shop.pool).await.lines[0].qty, 12);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_third_unpaid_order_from_one_email_must_wait_for_an_earlier_payment(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    for _ in 0..2 {
        browser.add(drop.day, bread, "1", None).await;
        let reply = browser.checkout(drop.day, &drop.slot).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    }

    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply
            .body
            .contains(&dutch_with("checkout-error-holds", &[("minutes", "15")])),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("value=\"Test Klant\""),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("value=\"klant@example.org\""),
        "{}",
        reply.body
    );
    assert_eq!(order_statuses(&shop.pool).await.len(), 2);
    let second: i64 = sqlx::query_scalar(r#"SELECT max(id) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    let own = format!(
        "<a href=\"/bestelling/{}\">{}</a>",
        token_of(&shop.pool, OrderId::new(second)).await,
        dutch("checkout-error-holds-link")
    );
    assert!(reply.body.contains(&own), "{}", reply.body);

    let (stranger, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    stranger.add(drop.day, bread, "1", None).await;
    let refused = stranger.checkout(drop.day, &drop.slot).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        refused
            .body
            .contains(&dutch_with("checkout-error-holds", &[("minutes", "15")])),
        "{}",
        refused.body
    );
    assert!(
        !refused.body.contains("/bestelling/"),
        "another browser with the same email gets no link: {}",
        refused.body
    );

    shop.mollie
        .pay(&ProviderPaymentId::new("tr_fake1").unwrap());
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(order_statuses(&shop.pool).await.len(), 3);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_fifth_unpaid_order_from_one_address_must_wait(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    for n in 1..=4 {
        browser.add(drop.day, bread, "1", None).await;
        let reply = checkout_as(&browser, &drop, &format!("klant{n}@example.org")).await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    }
    let stored: Vec<String> = sqlx::query_scalar("SELECT DISTINCT client FROM order_hold_client")
        .fetch_all(&shop.pool)
        .await
        .unwrap();
    assert_eq!(stored, ["192.0.2.10"]);

    browser.add(drop.day, bread, "1", None).await;
    let reply = checkout_as(&browser, &drop, "klant5@example.org").await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply
            .body
            .contains(&dutch_with("checkout-error-holds", &[("minutes", "15")])),
        "{}",
        reply.body
    );
    assert_eq!(order_statuses(&shop.pool).await.len(), 4);
}

/// The page's CSRF token; empty on a page for a visitor who is not signed in.
fn csrf_of(body: &str) -> String {
    let marker = "name=\"_csrf\" value=\"";
    let Some(start) = body.find(marker).map(|at| at + marker.len()) else {
        return String::new();
    };
    let end = start + body[start..].find('"').unwrap();
    body[start..end].to_owned()
}

/// A browser signed in as the customer with `email` through the emailed link, and its
/// CSRF token.
async fn signed_in<'a>(shop: &'a Shop, email: &str) -> (Browser<'a>, String) {
    let (browser, _) = Browser::open(shop, "/inloggen").await;
    browser
        .post("/inloggen", &[("email", email)], false, true)
        .await;
    let text: String = sqlx::query_scalar(
        "SELECT text_body FROM email_outbox WHERE kind = 'login_link' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    let start = text.find(&format!("{PUBLIC_URL}/inloggen/")).expect("link") + PUBLIC_URL.len();
    let link = text[start..start + "/inloggen/".len() + 43].to_owned();
    browser.get(&link).await;
    let reply = browser.post(&link, &[], false, true).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let token = csrf_of(&browser.get("/mijn-bestellingen").await.body);
    assert!(!token.is_empty(), "signed in");
    (browser, token)
}

fn checkout_path(drop: &Drop) -> String {
    format!("/drops/{}/afrekenen", drop.day.get())
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_checkout_form_helps_the_browser_and_names_the_amount(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "2", None).await;

    let page = browser.get(&checkout_path(&drop)).await;
    assert_eq!(page.status, StatusCode::OK);
    let pay = dutch_with("checkout-pay", &[("amount", "€\u{a0}9,00")]);
    let methods = dutch_with(
        "checkout-pay-methods",
        &[("rest", "iDEAL, Wero, creditcard"), ("last", "Bancontact")],
    );
    for expected in [
        "type=\"text\" autocomplete=\"name\" id=\"naam\" name=\"naam\"".to_owned(),
        "type=\"email\" autocomplete=\"email\" id=\"email\" name=\"email\"".to_owned(),
        "type=\"tel\" autocomplete=\"tel\" id=\"telefoon\" name=\"telefoon\"".to_owned(),
        format!(
            "{} <span class=\"field-required\">({})</span></label>",
            dutch("checkout-phone"),
            dutch("field-optional")
        ),
        format!("<span class=\"button-label\">{pay}</span>"),
        dutch_with("checkout-pay-note", &[("methods", &methods)]),
        "novalidate data-submit-once>".to_owned(),
        format!("<a href=\"/privacy\">{}</a>", dutch("privacy-page-link")),
    ] {
        assert!(page.body.contains(&expected), "{expected}: {}", page.body);
    }
    assert_eq!(pay, "Betaal €\u{a0}9,00");
    assert!(
        dutch_with("checkout-pay-note", &[("methods", &methods)])
            .contains("iDEAL, Wero, creditcard of Bancontact"),
        "the methods start_payment offers"
    );
    assert!(!page.body.contains("autofocus"), "{}", page.body);
    assert!(!page.body.contains(&dutch("checkout-remembered")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_a_failed_submit_the_alert_links_the_fields_and_the_first_gets_focus(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let submit = format!("/drops/{}/bestellen", drop.day.get());

    let reply = browser
        .post(
            &submit,
            &[("naam", " "), ("email", "geen-mail"), ("ophaalmoment", "")],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let links = format!(
        "{} <a href=\"#ophaalmoment-1\">{}</a>, <a href=\"#naam\">{}</a>, <a href=\"#email\">{}</a></p>",
        dutch("checkout-error-form"),
        dutch("checkout-pickup-short"),
        dutch("checkout-name"),
        dutch("checkout-email"),
    );
    for expected in [
        "role=\"alert\"".to_owned(),
        links,
        dutch("checkout-error-name"),
        "id=\"ophaalmoment-1\" name=\"ophaalmoment\"".to_owned(),
    ] {
        assert!(reply.body.contains(&expected), "{expected}: {}", reply.body);
    }
    let radio = &reply.body[reply.body.find("id=\"ophaalmoment-1\"").unwrap()..];
    assert!(
        radio[..radio.find('>').unwrap()].contains(" autofocus"),
        "{radio}"
    );
    assert_eq!(reply.body.matches("autofocus").count(), 1, "{}", reply.body);

    let reply = browser
        .post(
            &submit,
            &[
                ("naam", "Test Klant"),
                ("email", "geen-mail"),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    for expected in [
        format!(
            "{} <a href=\"#email\">{}</a></p>",
            dutch("checkout-error-form"),
            dutch("checkout-email")
        ),
        "id=\"email\" name=\"email\" value=\"geen-mail\" autofocus".to_owned(),
        "id=\"naam\" name=\"naam\" value=\"Test Klant\" required>".to_owned(),
    ] {
        assert!(reply.body.contains(&expected), "{expected}: {}", reply.body);
    }
    assert_eq!(reply.body.matches("autofocus").count(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_returning_guest_finds_the_form_filled_in_and_can_clear_it(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let page = browser.get(&checkout_path(&drop)).await;
    assert!(page.body.contains("id=\"naam\" name=\"naam\" value=\"\""));
    assert!(!page.body.contains(&dutch("checkout-remembered")));

    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("naam", "Gast Klant"),
                ("email", "Gast@Example.org"),
                ("telefoon", "06 3333 4444"),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);

    browser.add(drop.day, bread, "1", None).await;
    let page = browser.get(&checkout_path(&drop)).await;
    let forget = format!("{}/wissen", checkout_path(&drop));
    for expected in [
        "id=\"naam\" name=\"naam\" value=\"Gast Klant\"".to_owned(),
        "id=\"email\" name=\"email\" value=\"gast@example.org\"".to_owned(),
        "id=\"telefoon\" name=\"telefoon\" value=\"06 3333 4444\"".to_owned(),
        dutch("checkout-remembered"),
        format!("<form method=\"post\" action=\"{forget}\">"),
        dutch("checkout-forget"),
    ] {
        assert!(page.body.contains(&expected), "{expected}: {}", page.body);
    }
    let session: Vec<u8> = sqlx::query_scalar("SELECT data FROM http_session")
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&session).contains("Gast"),
        "the session keeps only the order id"
    );
    let edited = browser
        .post(
            &checkout_path(&drop),
            &[
                ("naam", "Gast Klant"),
                ("email", "gast@example.org"),
                ("telefoon", "06 3333 4444"),
                ("wijzig", &format!("{}:2", bread.get())),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(edited.status, StatusCode::OK);
    assert!(edited.body.contains(&dutch("checkout-forget")));
    assert!(edited.body.contains("value=\"06 3333 4444\""));

    let reply = browser.post(&forget, &[], false, true).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), checkout_path(&drop));
    let page = browser.get(&checkout_path(&drop)).await;
    assert!(
        page.body.contains("id=\"naam\" name=\"naam\" value=\"\""),
        "{}",
        page.body
    );
    assert!(!page.body.contains(&dutch("checkout-remembered")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn erasing_the_customer_ends_the_remembered_details(pool: PgPool) {
    use domain::Clock as _;
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    browser.add(drop.day, bread, "1", None).await;
    let page = browser.get(&checkout_path(&drop)).await;
    assert!(page.body.contains("value=\"Test Klant\""), "{}", page.body);

    let order = only_order(&shop.pool).await;
    sqlx::query(
        "UPDATE \"order\" SET status = 'cancelled', cancel_reason = 'hold_expired' WHERE id = $1",
    )
    .bind(order.id.get())
    .execute(&mut *conn)
    .await
    .unwrap();
    let erased = orders::privacy::erase(
        &mut conn,
        order.customer_id,
        Actor::System("test"),
        shop.clock.now(),
    )
    .await
    .unwrap();
    assert!(matches!(erased, orders::privacy::Erase::Erased { .. }));

    let page = browser.get(&checkout_path(&drop)).await;
    assert!(
        page.body.contains("id=\"naam\" name=\"naam\" value=\"\""),
        "{}",
        page.body
    );
    assert!(!page.body.contains("klant@example.org"));
    assert!(!page.body.contains(&dutch("checkout-remembered")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_signed_in_customer_finds_their_record_filled_in(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    sqlx::query(
        "INSERT INTO customer (email, name, phone, created_at)
        VALUES ('vaste@example.org', 'Vaste Klant', '06 1111 2222', now())",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let (browser, token) = signed_in(&shop, "vaste@example.org").await;
    let product_id = bread.get().to_string();
    let qty = format!("aantal-{product_id}");
    let cart_path = format!("/drops/{}/mandje", drop.day.get());
    let pairs = [
        ("_csrf", token.as_str()),
        ("product", product_id.as_str()),
        (qty.as_str(), "1"),
    ];
    let add = || browser.post(&cart_path, &pairs, true, true);
    assert_eq!(add().await.status, StatusCode::OK);

    let page = browser.get(&checkout_path(&drop)).await;
    for expected in [
        "id=\"naam\" name=\"naam\" value=\"Vaste Klant\"",
        "id=\"email\" name=\"email\" value=\"vaste@example.org\"",
        "id=\"telefoon\" name=\"telefoon\" value=\"06 1111 2222\"",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    assert!(!page.body.contains(&dutch("checkout-remembered")));

    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("_csrf", token.as_str()),
                ("naam", "Zus van Vaste Klant"),
                ("email", "vaste@example.org"),
                ("telefoon", ""),
                ("ophaalmoment", &drop.slot),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let order = only_order(&shop.pool).await;
    assert_eq!(order.customer_name, "Zus van Vaste Klant");
    assert_eq!(order.customer_phone, None);
    let record: (String, Option<String>) =
        sqlx::query_as("SELECT name, phone FROM customer WHERE email = 'vaste@example.org'")
            .fetch_one(&shop.pool)
            .await
            .unwrap();
    assert_eq!(
        record,
        ("Vaste Klant".to_owned(), Some("06 1111 2222".to_owned())),
        "checkout changes only the order"
    );
    assert_eq!(add().await.status, StatusCode::OK);
    let page = browser.get(&checkout_path(&drop)).await;
    assert!(page.body.contains("value=\"Vaste Klant\""), "{}", page.body);

    let reply = browser
        .post("/uitloggen", &[("_csrf", token.as_str())], false, true)
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let page = browser.get(&checkout_path(&drop)).await;
    assert_eq!(page.status, StatusCode::OK, "the cart stays");
    assert!(
        page.body.contains("id=\"naam\" name=\"naam\" value=\"\""),
        "a signed-in order is not remembered for the next guest: {}",
        page.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn signing_in_forgets_the_guest_details_and_no_checkout_is_cached(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    sqlx::query(
        "INSERT INTO customer (email, name, created_at)
        VALUES ('vaste@example.org', 'Vaste Klant', now())",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let (browser, token) = signed_in(&shop, "vaste@example.org").await;
    let reply = browser
        .post("/uitloggen", &[("_csrf", token.as_str())], false, true)
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    browser.add(drop.day, bread, "1", None).await;
    let reply = browser.checkout(drop.day, &drop.slot).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    browser.add(drop.day, bread, "1", None).await;
    let page = browser.get(&checkout_path(&drop)).await;
    assert!(page.body.contains("value=\"Test Klant\""), "{}", page.body);
    assert_eq!(page.header(CACHE_CONTROL), "private, no-store");

    browser
        .post("/inloggen", &[("email", "vaste@example.org")], false, true)
        .await;
    let text: String = sqlx::query_scalar(
        "SELECT text_body FROM email_outbox WHERE kind = 'login_link' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&shop.pool)
    .await
    .unwrap();
    let start = text.find(&format!("{PUBLIC_URL}/inloggen/")).expect("link") + PUBLIC_URL.len();
    let link = text[start..start + "/inloggen/".len() + 43].to_owned();
    let reply = browser.post(&link, &[], false, true).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    sqlx::query("DELETE FROM customer_login")
        .execute(&shop.pool)
        .await
        .unwrap();
    let page = browser.get(&checkout_path(&drop)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains("id=\"naam\" name=\"naam\" value=\"\""),
        "the guest's details went with the sign-in, also when the login ends without a sign-out: {}",
        page.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn paying_again_first_asks_mollie_about_the_open_payment(pool: PgPool) {
    let shop = shop(pool);
    let (browser, _, _, page) = ordered_one(&shop).await;
    shop.clock.advance(orders::OPEN_GRACE);
    shop.mollie.set_status(&fake(1), PaymentStatus::Pending);
    shop.mollie.take_notifications();
    let reply = pay_again(&browser, &page).await;
    assert_eq!(
        reply.header(LOCATION),
        page,
        "Mollie sends no webhook for pending"
    );
    assert_eq!(shop.mollie.created().len(), 1);
    let waiting = browser.htmx_get(&page).await;
    assert!(waiting.body.contains(&dutch("order-status-waiting")));
    assert!(!waiting.body.contains(&pay_again_form(&page)));

    shop.mollie.pay(&fake(1));
    shop.mollie.take_notifications();
    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.header(LOCATION), page);
    assert_eq!(only_order(&shop.pool).await.status, OrderStatus::Paid);
    assert_eq!(shop.mollie.created().len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_payment_created_after_the_hold_ran_out_is_not_handed_out(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let clock = Arc::new(FakeClock::new(ts("2026-10-28T12:00:00Z")));
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    std::mem::drop(conn);
    let mollie = Arc::new(SlowMollie {
        inner: FakePaymentProvider::new(),
        slow_methods: false,
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "PUBLIC_URL" => Some(PUBLIC_URL.to_string()),
        _ => None,
    })
    .unwrap();
    let state = AppState::new(pool.clone(), Translator::dutch().unwrap(), config)
        .with_clock(clock.clone())
        .with_payments(mollie.clone());
    let shop = Shop {
        app: server::router(state),
        pool,
        clock,
        mollie: Arc::new(FakePaymentProvider::new()),
    };
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let (checkout, ()) = tokio::join!(browser.checkout(drop.day, &drop.slot), async {
        mollie.entered.notified().await;
        mollie.release.notify_one();
    });
    assert_eq!(checkout.status, StatusCode::SEE_OTHER, "{}", checkout.body);
    let page = format!(
        "/bestelling/{}",
        token_of(&shop.pool, only_order(&shop.pool).await.id).await
    );
    mollie.inner.fail(&fake(1));
    report(&shop, 1).await;

    let (reply, ()) = tokio::join!(pay_again(&browser, &page), async {
        mollie.entered.notified().await;
        shop.clock.advance(orders::HOLD);
        mollie.release.notify_one();
    });
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(
        reply.header(LOCATION),
        page,
        "not sent to pay after the hold"
    );
    assert_eq!(mollie.inner.created().len(), 2);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn checkout_and_paying_again_share_one_rate_limit(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let (browser, _) = Browser::open(&shop, "/drops").await;
    let checkout = format!("/drops/{}/bestellen", drop.day.get());
    let path = "/bestelling/0b5e7c2a-1111-4222-8333-944455556666/betalen";
    for _ in 0..2 {
        let reply = browser.post(&checkout, &[], false, false).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }
    for _ in 2..server::shop::CHECKOUT_BURST {
        let reply = browser.post(path, &[], false, true).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    let reply = browser.post(path, &[], false, true).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_new_payment_while_mollie_cannot_say_how_the_open_one_stands(pool: PgPool) {
    let shop = shop(pool);
    let (browser, _, _, page) = ordered_one(&shop).await;
    shop.clock.advance(orders::OPEN_GRACE);
    let open = browser.get(&page).await;
    assert!(open.body.contains("id=\"betaal-opnieuw\""), "{}", open.body);

    shop.mollie.set_down(true);
    let reply = pay_again(&browser, &page).await;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(reply.body.contains(&dutch("checkout-error-payment")));
    shop.mollie.set_down(false);
    assert_eq!(shop.mollie.created().len(), 1);
}

fn dutch_count(id: &str, n: i64) -> String {
    let mut fluent = FluentArgs::new();
    fluent.set("n", n);
    Translator::dutch().unwrap().t(id, Some(&fluent)).unwrap()
}

/// The part of an htmx answer that htmx swaps in out of band at the element `id`.
fn oob<'a>(body: &'a str, tag: &str, id: &str) -> &'a str {
    let at = body
        .match_indices(&format!("<{tag} "))
        .map(|(at, _)| at)
        .find(|at| {
            let open = &body[*at..*at + body[*at..].find('>').unwrap()];
            open.contains(&format!(" id=\"{id}\"")) && open.contains("hx-swap-oob=")
        })
        .unwrap_or_else(|| panic!("no out-of-band {tag}#{id}:\n{body}"));
    let end = body[at..].find(&format!("</{tag}>")).expect("closed") + at;
    &body[at..end]
}

/// The cart panel at the start of an htmx answer.
fn panel(body: &str) -> &str {
    let body = body.trim_start();
    assert!(
        body.starts_with("<section class=\"cart\" id=\"mandje\""),
        "{body}"
    );
    &body[..body.find("</section>").expect("panel end")]
}

/// Removes `product` with the panel's own button.
async fn remove_in_panel(
    browser: &Browser<'_>,
    day: BakeDayId,
    product: ProductId,
    htmx: bool,
) -> Reply {
    let id = product.get().to_string();
    let qty = format!("aantal-{id}");
    browser
        .post(
            &format!("/drops/{}/mandje", day.get()),
            &[
                ("product", id.as_str()),
                (qty.as_str(), "0"),
                ("bron", "mandje"),
            ],
            htmx,
            true,
        )
        .await
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_htmx_add_answers_in_the_tile_the_pill_and_the_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let id = bread.get();

    let reply = browser.add(drop.day, bread, "2", None).await;
    assert_eq!(reply.status, StatusCode::OK);
    let cart = panel(&reply.body);
    assert!(cart.contains("Desem"), "{cart}");
    assert!(
        !cart.contains(&dutch("cart-added")),
        "said once, in the tile: {cart}"
    );
    assert!(
        !cart.contains("autofocus"),
        "focus stays at the tile: {cart}"
    );

    let note = oob(&reply.body, "div", &format!("melding-{id}"));
    assert!(note.contains("hx-swap-oob=\"innerHTML\""), "{note}");
    assert!(note.contains(&dutch("cart-added")), "{note}");
    assert!(
        !note.contains("role=\"status\"") && !note.contains("role=\"alert\""),
        "the tile's own region announces it: {note}"
    );

    let form = oob(&reply.body, "form", &format!("bestel-{id}"));
    assert!(form.contains("hx-swap-oob=\"true\""), "{form}");
    assert!(
        form.contains(&format!(
            "<span class=\"pill pill-ok\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>{}</span>",
            dutch_count("product-in-cart", 2)
        )),
        "{form}"
    );
    assert!(
        form.contains(&format!(
            "<button type=\"submit\" class=\"button button-primary\" id=\"knop-{id}\"><span class=\"button-label\">{}</span></button>",
            dutch("product-update")
        )),
        "{form}"
    );
    assert!(
        form.contains(&format!("name=\"aantal-{id}\" value=\"2\"")),
        "{form}"
    );

    let pill = oob(&reply.body, "a", "mandje-link");
    assert!(pill.contains("href=\"#mandje\""), "{pill}");
    assert!(
        pill.contains("<span class=\"site-nav-count\" aria-hidden=\"true\">2</span>"),
        "{pill}"
    );
    assert!(
        pill.contains(&dutch_count("site-nav-basket-count", 2)),
        "{pill}"
    );

    let reply = browser.add(drop.day, bread, "2", None).await;
    let note = oob(&reply.body, "div", &format!("melding-{id}"));
    assert!(note.contains(&dutch("cart-unchanged")), "{note}");
    let reply = browser.add(drop.day, bread, "3", None).await;
    let note = oob(&reply.body, "div", &format!("melding-{id}"));
    assert!(note.contains(&dutch("cart-updated")), "{note}");
    assert!(
        oob(&reply.body, "a", "mandje-link").contains(">3</span>"),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_cart_error_lands_in_the_tile_with_what_was_typed(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let loaf = product(
        &mut conn,
        &Spec {
            pwyw: Some((300, 900)),
            ..BREAD
        },
    )
    .await;
    let bread = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, loaf, None).await;
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;

    for (product, qty, price, error) in [
        (
            loaf,
            "1",
            Some("2,00"),
            dutch_with("cart-error-price-low", &[("min", "€\u{a0}3,00")]),
        ),
        (bread, "3", None, "Er zijn er nog maar 2 over.".to_owned()),
        (
            bread,
            "13",
            None,
            dutch_with("cart-error-qty", &[("max", "12")]),
        ),
    ] {
        let id = product.get();
        let reply = browser.add(drop.day, product, qty, price).await;
        let cart = panel(&reply.body);
        assert!(!cart.contains(&error), "{cart}");
        let note = oob(&reply.body, "div", &format!("melding-{id}"));
        assert!(note.contains(&error), "{error}: {note}");
        assert!(note.contains("alert-error"), "{note}");
        let form = oob(&reply.body, "form", &format!("bestel-{id}"));
        assert!(
            form.contains(&format!("name=\"aantal-{id}\" value=\"{qty}\"")),
            "{form}"
        );
        if let Some(price) = price {
            assert!(
                form.contains(&format!("name=\"prijs-{id}\" value=\"{price}\"")),
                "{form}"
            );
        }
        assert!(form.contains(&dutch("product-add")), "{form}");
        assert!(
            !form.contains("pill-ok"),
            "nothing in the basket yet: {form}"
        );
    }
    assert!(
        browser.cookie().is_empty(),
        "a refused add starts no session"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_tile_shows_on_load_that_its_bread_is_in_the_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let other = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, other, None).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, page) = Browser::open(&shop, &path).await;
    let header = &page.body[..page.body.find("</header>").expect("header")];
    assert!(
        header.contains("<a class=\"site-nav-basket\" id=\"mandje-link\" href=\"#mandje\">"),
        "{header}"
    );
    assert!(!header.contains("site-nav-count"), "{header}");

    browser.add(drop.day, bread, "2", None).await;
    let html = browser.get(&path).await.body;
    let id = bread.get();
    let tile = tile_of(&html, "Desem");
    assert!(
        tile.starts_with(&format!(
            "<article class=\"product-tile\" id=\"product-{id}\">"
        )),
        "{tile}"
    );
    assert!(tile.contains(&dutch_count("product-in-cart", 2)), "{tile}");
    assert!(tile.contains(&dutch("product-update")), "{tile}");
    assert!(
        tile.contains(&format!(
            "<div class=\"product-feedback\" id=\"melding-{id}\" role=\"status\"></div>"
        )),
        "{tile}"
    );
    assert!(
        tile.contains(&format!(
            "action=\"{path}/mandje#product-{id}\" hx-post=\"{path}/mandje\" hx-target=\"#mandje\" hx-swap=\"outerHTML\" hx-sync=\"this:replace\""
        )),
        "{tile}"
    );
    let tile = tile_of(&html, "Rogge");
    assert!(!tile.contains("pill-ok"), "{tile}");
    assert!(tile.contains(&dutch("product-add")), "{tile}");
    assert!(!tile.contains(&dutch("product-update")), "{tile}");

    let header = &html[..html.find("</header>").expect("header")];
    assert!(
        header.contains("<span class=\"site-nav-count\" aria-hidden=\"true\">2</span>"),
        "{header}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_javascript_the_answer_lands_at_the_tile(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, Some(2)).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    let id = bread.get().to_string();
    let qty = format!("aantal-{id}");

    let reply = browser
        .post(
            &format!("{path}/mandje"),
            &[("product", id.as_str()), (qty.as_str(), "5")],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let error = "Er zijn er nog maar 2 over.";
    let tile = tile_of(&reply.body, "Desem");
    let note = &tile[tile
        .find(&format!("id=\"melding-{id}\" role=\"status\">"))
        .expect("region")..];
    assert!(note.contains(error), "{tile}");
    assert!(
        tile.contains(&format!("name=\"{qty}\" value=\"5\"")),
        "{tile}"
    );
    assert_eq!(reply.body.matches(error).count(), 1, "{}", reply.body);

    let reply = browser
        .post(
            &format!("{path}/mandje"),
            &[("product", id.as_str()), (qty.as_str(), "2")],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), format!("{path}#product-{id}"));
    let reply = remove_in_panel(&browser, drop.day, bread, false).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), format!("{path}#mandje"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pill_follows_the_basket_to_every_page(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;

    for path in ["/faq", "/contact", "/", "/drops"] {
        let (_, reply) = Browser::open(&shop, path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert!(
            !reply.body.contains("site-nav-basket"),
            "{path}: {}",
            reply.body
        );
    }

    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "3", None).await;
    for path in ["/faq", "/contact", "/", "/drops"] {
        let reply = browser.get(path).await;
        let header = &reply.body[..reply.body.find("</header>").expect("header")];
        assert!(
            header.contains(&format!(
                "<a class=\"site-nav-basket\" id=\"mandje-link\" href=\"/drops/{}#mandje\">",
                drop.day.get()
            )),
            "{path}: {header}"
        );
        assert!(
            header.contains("<span class=\"site-nav-count\" aria-hidden=\"true\">3</span>"),
            "{path}: {header}"
        );
    }

    remove_in_panel(&browser, drop.day, bread, true).await;
    let reply = browser.get("/faq").await;
    assert!(!reply.body.contains("site-nav-basket"), "{}", reply.body);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn removing_in_the_basket_moves_focus_to_its_heading(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, page) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    assert!(!page.body.contains("autofocus"), "{}", page.body);
    browser.add(drop.day, bread, "2", None).await;
    let page = browser.get(&format!("/drops/{}", drop.day.get())).await;
    let cart = &page.body[page.body.find("<section class=\"cart\"").expect("cart")..];
    assert!(
        cart.contains("<input type=\"hidden\" name=\"bron\" value=\"mandje\">"),
        "{cart}"
    );
    assert!(!page.body.contains("autofocus"), "{}", page.body);

    let reply = remove_in_panel(&browser, drop.day, bread, true).await;
    assert_eq!(reply.status, StatusCode::OK);
    let cart = panel(&reply.body);
    assert!(
        cart.contains("<h2 class=\"cart-title\" id=\"mandje-titel\" tabindex=\"-1\" aria-describedby=\"mandje-melding\" autofocus>"),
        "{cart}"
    );
    assert!(cart.contains(&dutch("cart-removed")), "{cart}");
    let id = bread.get();
    let note = oob(&reply.body, "div", &format!("melding-{id}"));
    assert!(!note.contains("alert"), "the tile's old note goes: {note}");
    let form = oob(&reply.body, "form", &format!("bestel-{id}"));
    assert!(form.contains(&dutch("product-add")), "{form}");
    assert!(!form.contains("pill-ok"), "{form}");
    let pill = oob(&reply.body, "a", "mandje-link");
    assert!(!pill.contains("site-nav-count"), "{pill}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn removing_the_last_line_on_a_closed_drop_reloads_without_the_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let other = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            ..BREAD
        },
    )
    .await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, other, None).await;
    let path = format!("/drops/{}", drop.day.get());
    let (browser, _) = Browser::open(&shop, &path).await;
    browser.add(drop.day, bread, "2", None).await;
    browser.add(drop.day, other, "1", None).await;
    shop.clock.set(ts("2026-10-29T19:00:00Z"));

    let reply = remove_in_panel(&browser, drop.day, other, true).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.header("hx-redirect").is_empty());
    let cart = panel(&reply.body);
    assert!(cart.contains("Desem"), "{cart}");
    assert!(cart.contains("autofocus"), "{cart}");

    let reply = remove_in_panel(&browser, drop.day, bread, true).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("hx-redirect"), path);
    assert!(!reply.body.contains("id=\"mandje\""), "{}", reply.body);
    let html = browser.get(&path).await.body;
    for gone in ["id=\"mandje\"", "site-nav-basket", "drop-split"] {
        assert!(!html.contains(gone), "{gone} in {html}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn another_drops_page_keeps_the_pill_on_the_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let first = open_drop(&mut conn, &saturday(None, true)).await;
    let second = open_drop(
        &mut conn,
        &NewBakeDay {
            date: "2026-11-07".parse().unwrap(),
            ..saturday(None, true)
        },
    )
    .await;
    let bread = product(&mut conn, &BREAD).await;
    let other = product(
        &mut conn,
        &Spec {
            name: "Rogge",
            ..BREAD
        },
    )
    .await;
    for day in [first.day, second.day] {
        on_range(&mut conn, day, bread, None).await;
        on_range(&mut conn, day, other, None).await;
    }
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", first.day.get())).await;
    browser.add(first.day, bread, "2", None).await;
    let reply = browser.add(first.day, other, "1", None).await;
    let cleared = oob(&reply.body, "div", &format!("melding-{}", bread.get()));
    assert!(
        !cleared.contains("alert"),
        "the earlier note goes: {cleared}"
    );

    let link = format!(
        "<a class=\"site-nav-basket\" id=\"mandje-link\" href=\"/drops/{}#mandje\">",
        first.day.get()
    );
    let page = browser.get(&format!("/drops/{}", second.day.get())).await;
    let header = &page.body[..page.body.find("</header>").expect("header")];
    assert!(header.contains(&link), "{header}");
    assert!(header.contains(">3</span>"), "{header}");

    let reply = browser.add(second.day, bread, "0", None).await;
    let note = oob(&reply.body, "div", &format!("melding-{}", bread.get()));
    assert!(note.contains(&dutch("cart-unchanged")), "{note}");
    let pill = oob(&reply.body, "a", "mandje-link");
    assert!(
        pill.contains(&format!("href=\"/drops/{}#mandje\"", first.day.get())),
        "{pill}"
    );
    assert!(pill.contains(">3</span>"), "{pill}");
}

async fn sliceable(conn: &mut PgConnection, product: ProductId) {
    sqlx::query("UPDATE product SET sliceable = true WHERE id = $1")
        .bind(product.get())
        .execute(conn)
        .await
        .unwrap();
}

const COOKIES: Spec<'static> = Spec {
    name: "Koekjes",
    price: 395,
    ..BREAD
};

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_and_a_sliced_bread_reach_the_order_page_and_the_email(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let cookies = product(&mut conn, &COOKIES).await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, cookies, None).await;
    sliceable(&mut conn, bread).await;
    let (browser, menu) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    let bread_box = format!("name=\"gesneden-{}\"", bread.get());
    assert!(menu.body.contains(&bread_box), "{}", menu.body);
    assert!(
        !menu
            .body
            .contains(&format!("name=\"gesneden-{}\"", cookies.get())),
        "no box for a product the baker does not slice"
    );

    let day = drop.day.get();
    let reply = browser
        .post(
            &format!("/drops/{day}/mandje"),
            &[
                ("product", &bread.get().to_string()),
                (&format!("aantal-{}", bread.get()), "2"),
                (&format!("gesneden-{}", bread.get()), "ja"),
            ],
            true,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.body.contains("Desem, gesneden"), "{}", reply.body);
    assert!(
        reply.body.contains(&format!(
            "id=\"mandje-gesneden-{}\" name=\"mandje-gesneden-{}\" value=\"ja\" checked",
            bread.get(),
            bread.get()
        )),
        "{}",
        reply.body
    );
    let forged = browser
        .post(
            &format!("/drops/{day}/mandje"),
            &[
                ("product", &cookies.get().to_string()),
                (&format!("aantal-{}", cookies.get()), "1"),
                (&format!("gesneden-{}", cookies.get()), "ja"),
            ],
            true,
            true,
        )
        .await;
    assert!(
        !forged.body.contains("Koekjes, gesneden"),
        "{}",
        forged.body
    );

    let form_page = browser.get(&format!("/drops/{day}/afrekenen")).await;
    for expected in [
        "<span>2 × Desem, gesneden</span>",
        "<span>1 × Koekjes</span>",
        "name=\"opmerking\" rows=\"3\" maxlength=\"300\"",
    ] {
        assert!(
            form_page.body.contains(expected),
            "{expected}: {}",
            form_page.body
        );
    }
    let reply = browser
        .post(
            &format!("/drops/{day}/bestellen"),
            &[
                ("naam", "Test Klant"),
                ("email", "klant@example.org"),
                ("ophaalmoment", &drop.slot),
                (
                    "opmerking",
                    "  <script>alert(1)</script> & graag\r\nik kom iets later  ",
                ),
                (&format!("gesneden-{}", cookies.get()), "ja"),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let order = only_order(&shop.pool).await;
    assert_eq!(
        order.note.as_deref(),
        Some("<script>alert(1)</script> & graag\nik kom iets later")
    );
    let sliced: Vec<_> = order
        .lines
        .iter()
        .map(|l| (l.product_id, l.qty, l.sliced))
        .collect();
    assert_eq!(sliced, [(bread, 2, true), (cookies, 1, false)]);
    assert_eq!(order.total, Money::from_cents(2 * 450 + 395));

    let token = token_of(&shop.pool, order.id).await;
    let page = browser.get(&format!("/bestelling/{token}")).await;
    for expected in [
        "<span>2 × Desem, gesneden</span>",
        "&#60;script&#62;alert(1)&#60;/script&#62; &#38; graag<br>ik kom iets later",
    ] {
        assert!(page.body.contains(expected), "{expected}: {}", page.body);
    }
    assert!(!page.body.contains("<script>alert"), "{}", page.body);

    let id = ProviderPaymentId::new("tr_fake1").unwrap();
    shop.mollie.pay(&id);
    assert_eq!(webhook(&shop, "id=tr_fake1").await.status, StatusCode::OK);
    let queued = outbox(&shop.pool).await;
    assert_eq!(queued[0].kind, "order_confirmation");
    for expected in [
        "2 × Desem, gesneden: €\u{a0}9,00",
        "> <script>alert(1)</script> & graag\n> ik kom iets later",
    ] {
        assert!(
            queued[0].text_body.contains(expected),
            "{expected}: {}",
            queued[0].text_body
        );
    }
    let html: String = sqlx::query_scalar("SELECT html_body FROM email_outbox")
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert!(html.contains("&#60;script&#62;"), "{html}");
    assert!(!html.contains("<script>alert"), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_that_is_too_long_keeps_what_was_typed(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    on_range(&mut conn, drop.day, bread, None).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "1", None).await;
    let long = format!("  {}  ", "é".repeat(301));

    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", drop.day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", "klant@example.org"),
                ("telefoon", "0600000000"),
                ("ophaalmoment", &drop.slot),
                ("opmerking", &long),
            ],
            false,
            true,
        )
        .await;

    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    let error = dutch_with("checkout-error-note", &[("chars", "301"), ("max", "300")]);
    for expected in [
        "<p class=\"field-error\" id=\"opmerking-error\">".to_owned(),
        error,
        "maxlength=\"300\" autofocus aria-describedby=\"opmerking-hint opmerking-error\" aria-invalid=\"true\">"
            .to_owned(),
        format!(">{long}</textarea>"),
        "<a href=\"#opmerking\">Opmerking</a>".to_owned(),
        "value=\"Test Klant\"".to_owned(),
        "value=\"0600000000\"".to_owned(),
    ] {
        assert!(reply.body.contains(&expected), "{expected}: {}", reply.body);
    }
    let orders: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "order""#)
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(orders, 0);
    assert!(shop.mollie.created().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn slicing_is_switched_in_the_basket_without_javascript(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let drop = open_drop(&mut conn, &saturday(None, true)).await;
    let bread = product(&mut conn, &BREAD).await;
    let cookies = product(&mut conn, &COOKIES).await;
    on_range(&mut conn, drop.day, bread, None).await;
    on_range(&mut conn, drop.day, cookies, None).await;
    sliceable(&mut conn, bread).await;
    let (browser, _) = Browser::open(&shop, &format!("/drops/{}", drop.day.get())).await;
    browser.add(drop.day, bread, "3", None).await;
    browser.add(drop.day, cookies, "1", None).await;
    let day = drop.day.get();
    let switch = |product: ProductId, on: bool| {
        let mut pairs = vec![
            ("product".to_owned(), product.get().to_string()),
            ("snijden".to_owned(), "ja".to_owned()),
            ("bron".to_owned(), "mandje".to_owned()),
        ];
        if on {
            pairs.push((
                format!("mandje-gesneden-{}", product.get()),
                "ja".to_owned(),
            ));
        }
        pairs
    };
    let post = |pairs: Vec<(String, String)>| {
        let browser = &browser;
        async move {
            let pairs: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            browser
                .post(&format!("/drops/{day}/mandje"), &pairs, false, true)
                .await
        }
    };

    let page = browser.get(&format!("/drops/{day}")).await;
    assert!(
        page.body
            .contains(&format!("name=\"mandje-gesneden-{}\"", bread.get())),
        "{}",
        page.body
    );
    assert!(
        !page
            .body
            .contains(&format!("name=\"mandje-gesneden-{}\"", cookies.get())),
        "{}",
        page.body
    );
    let reply = post(switch(bread, true)).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(reply.header(LOCATION), format!("/drops/{day}#mandje"));
    post(switch(cookies, true)).await;
    let checkout = browser.get(&format!("/drops/{day}/afrekenen")).await;
    assert!(
        checkout.body.contains("<span>3 × Desem, gesneden</span>"),
        "the pieces stay: {}",
        checkout.body
    );
    assert!(
        checkout.body.contains("<span>1 × Koekjes</span>"),
        "{}",
        checkout.body
    );

    post(switch(bread, false)).await;
    let checkout = browser.get(&format!("/drops/{day}/afrekenen")).await;
    assert!(
        checkout.body.contains("<span>3 × Desem</span>"),
        "{}",
        checkout.body
    );
}

#[path = "shop/payment_recovery.rs"]
mod payment_recovery;

#[path = "shop/buying.rs"]
mod buying;
