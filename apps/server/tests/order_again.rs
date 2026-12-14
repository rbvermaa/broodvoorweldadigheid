//! "Bestel hetzelfde" over HTTP: the last order as the basket of an open drop, for a
//! returning guest and a signed-in customer only (F4, F4b; ADR 0015).
#![forbid(unsafe_code)]

mod visitor;

use std::cell::RefCell;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, Request, StatusCode};
use bakedays::{NewBakeDay, Schedule, days};
use db::audit::Actor;
use domain::{BakeDayId, CharityId, OrderId, PickupLocationId, ProductId, ProviderPaymentId};
use i18n::{FluentArgs, Translator};
use jiff::Timestamp;
use server::config::Config;
use server::{AppState, router};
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

/// Wednesday 28 October 2026, before the deadlines of both drops.
fn shop(pool: PgPool) -> Shop {
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "PUBLIC_URL" => Some(PUBLIC_URL.to_string()),
        _ => None,
    })
    .unwrap();
    let clock = Arc::new(FakeClock::new(ts("2026-10-28T12:00:00Z")));
    let mollie = Arc::new(FakePaymentProvider::new());
    let state = AppState::new(pool.clone(), Translator::dutch().unwrap(), config)
        .with_clock(clock.clone())
        .with_payments(mollie.clone());
    Shop {
        app: router(state),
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
        .map(|(k, v)| format!("{k}={}", v.replace('@', "%40").replace(' ', "+")))
        .collect::<Vec<_>>()
        .join("&")
}

/// A browser: keeps the session cookie from the moment the shop sets one.
struct Browser<'a> {
    shop: &'a Shop,
    cookie: RefCell<String>,
    csrf: RefCell<String>,
}

impl<'a> Browser<'a> {
    fn new(shop: &'a Shop) -> Self {
        Self {
            shop,
            cookie: RefCell::new(String::new()),
            csrf: RefCell::new(String::new()),
        }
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

    /// A form post from one of the shop's own pages, with the CSRF token of a signed-in
    /// browser; with `own_page` false, as it arrives from another site.
    async fn post(&self, path: &str, pairs: &[(&str, &str)], htmx: bool, own_page: bool) -> Reply {
        let mut builder =
            Request::post(path).header(CONTENT_TYPE, "application/x-www-form-urlencoded");
        if own_page {
            builder = builder.header("sec-fetch-site", "same-origin");
        }
        if htmx {
            builder = builder.header("hx-request", "true");
        }
        let token = self.csrf.borrow().clone();
        let mut pairs = pairs.to_vec();
        if own_page && !token.is_empty() {
            pairs.push(("_csrf", token.as_str()));
        }
        self.send(builder, Body::from(form(&pairs))).await
    }

    async fn add(&self, day: BakeDayId, product: ProductId, qty: &str, price: Option<&str>) {
        let qty_field = format!("aantal-{}", product.get());
        let price_field = format!("prijs-{}", product.get());
        let id = product.get().to_string();
        let mut pairs = vec![("product", id.as_str()), (qty_field.as_str(), qty)];
        if let Some(price) = price {
            pairs.push((price_field.as_str(), price));
        }
        let reply = self
            .post(&format!("/drops/{}/mandje", day.get()), &pairs, true, true)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    }

    async fn checkout(&self, drop: &Drop, email: &str) -> Reply {
        self.post(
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

    async fn again(&self, drop: &Drop, order: Option<OrderId>, htmx: bool) -> Reply {
        let id = order.map(|o| o.get().to_string()).unwrap_or_default();
        let pairs: Vec<(&str, &str)> = if order.is_some() {
            vec![("bestelling", id.as_str())]
        } else {
            Vec::new()
        };
        self.post(&again_path(drop), &pairs, htmx, true).await
    }
}

fn again_path(drop: &Drop) -> String {
    format!("/drops/{}/opnieuw", drop.day.get())
}

fn drop_path(drop: &Drop) -> String {
    format!("/drops/{}", drop.day.get())
}

struct Drop {
    day: BakeDayId,
    slot: String,
}

fn saturday(date: &str, charity: Option<CharityId>) -> NewBakeDay {
    NewBakeDay {
        date: date.parse().unwrap(),
        location_id: PickupLocationId::new(1),
        online_ordering: true,
        charity_id: charity,
    }
}

/// When drops of [`open_drop`] open: [`on_range`] opens such a drop once it has
/// something to order; drops with another opening time stay planned.
const OPEN_DROP_OPENS: &str = "2026-10-01T00:00:00Z";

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

/// A product with approved allergens; `pwyw` is (minimum, maximum) around `price`.
async fn product(
    conn: &mut PgConnection,
    name: &str,
    price: i64,
    pwyw: Option<(i64, i64)>,
) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-10-01T10:00:00Z' WHERE may_contain_approved_by IS NULL)
         INSERT INTO product (name_nl, description_nl, price_incl_cents, vat_rate,
            pay_what_you_want, min_price_cents, max_price_cents, unit_weight_g,
            dough_g_per_piece, sold_online, allergens, ingredient_text,
            allergens_approved_by, allergens_approved_at)
         VALUES ($1, 'Lekker brood', $2, 9, $3, $4, $5, 800, 900, true,
            ARRAY['cereals_containing_gluten'], 'Tarwebloem, water, zout',
            (SELECT id FROM baker), timestamptz '2026-10-01T10:00:00Z')
         RETURNING id",
    )
    .bind(name)
    .bind(price)
    .bind(pwyw.is_some())
    .bind(pwyw.map(|p| p.0))
    .bind(pwyw.map(|p| p.1))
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

async fn company_details(conn: &mut PgConnection) {
    sqlx::query("UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'")
        .execute(conn)
        .await
        .unwrap();
}

async fn newest_order(pool: &PgPool) -> OrderId {
    OrderId::new(
        sqlx::query_scalar(r#"SELECT max(id) FROM "order""#)
            .fetch_one(pool)
            .await
            .unwrap(),
    )
}

/// Pays the newest order through the fake Mollie and its webhook.
async fn pay_newest(shop: &Shop) -> OrderId {
    let created = shop.mollie.created().len();
    let id = ProviderPaymentId::new(format!("tr_fake{created}")).unwrap();
    shop.mollie.pay(&id);
    let reply = send(
        &shop.app,
        Request::post("/webhooks/mollie")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("id={}", id.as_str())))
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let order = newest_order(&shop.pool).await;
    let status: String = sqlx::query_scalar(r#"SELECT status FROM "order" WHERE id = $1"#)
        .bind(order.get())
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert_eq!(status, "paid");
    order
}

/// The bakery: last week's drop with Landbrood (pay what you want, € 4 to € 15) and
/// Rozijnenbrood (€ 4,50), and next week's drop with Landbrood only.
struct Bakery {
    last: Drop,
    next: Drop,
    landbrood: ProductId,
    rozijnen: ProductId,
}

async fn bakery(shop: &Shop) -> Bakery {
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let last = open_drop(&mut conn, &saturday("2026-10-31", None)).await;
    let next = open_drop(&mut conn, &saturday("2026-11-07", None)).await;
    let landbrood = product(&mut conn, "Landbrood", 600, Some((400, 1500))).await;
    let rozijnen = product(&mut conn, "Rozijnenbrood", 450, None).await;
    on_range(&mut conn, last.day, landbrood, None).await;
    on_range(&mut conn, last.day, rozijnen, None).await;
    on_range(&mut conn, next.day, landbrood, None).await;
    Bakery {
        last,
        next,
        landbrood,
        rozijnen,
    }
}

/// A guest buys 2 Landbrood at € 8 and 1 Rozijnenbrood on last week's drop and pays.
async fn bought_as_guest<'a>(
    shop: &'a Shop,
    bakery: &Bakery,
    email: &str,
) -> (Browser<'a>, OrderId) {
    let browser = Browser::new(shop);
    browser.get(&drop_path(&bakery.last)).await;
    browser
        .add(bakery.last.day, bakery.landbrood, "2", Some("8,00"))
        .await;
    browser
        .add(bakery.last.day, bakery.rozijnen, "1", None)
        .await;
    let reply = browser.checkout(&bakery.last, email).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let order = pay_newest(shop).await;
    (browser, order)
}

fn summary() -> String {
    dutch_with(
        "again-summary",
        &[("lines", "2 × Landbrood, 1 × Rozijnenbrood")],
    )
}

fn shows_block(body: &str) -> bool {
    body.contains("id=\"bestel-hetzelfde\"")
}

/// The CSRF token on a page; empty for a visitor who is not signed in.
fn csrf_of(body: &str) -> String {
    let marker = "name=\"_csrf\" value=\"";
    let Some(start) = body.find(marker).map(|at| at + marker.len()) else {
        return String::new();
    };
    let end = start + body[start..].find('"').unwrap();
    body[start..end].to_owned()
}

/// A browser signed in through the emailed link as the customer with `email`.
async fn signed_in<'a>(shop: &'a Shop, email: &str) -> Browser<'a> {
    let browser = Browser::new(shop);
    browser.get("/inloggen").await;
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
    *browser.csrf.borrow_mut() = token;
    browser
}

fn cart_panel(body: &str) -> &str {
    let start = body
        .find("<section class=\"cart\" id=\"mandje\"")
        .expect("cart panel");
    let end = start + body[start..].find("</section>").expect("end of panel");
    &body[start..end]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_returning_guest_fills_the_basket_with_the_last_order(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;

    let page = browser.get(&drop_path(&bakery.next)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(shows_block(&page.body), "{}", page.body);
    for expected in [
        summary(),
        dutch("again-button"),
        dutch("again-hint"),
        format!("action=\"{}\"", again_path(&bakery.next)),
        format!("name=\"bestelling\" value=\"{}\"", order.get()),
    ] {
        assert!(page.body.contains(&expected), "{expected}: {}", page.body);
    }

    let reply = browser.again(&bakery.next, Some(order), true).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let panel = cart_panel(&reply.body);
    for expected in [
        dutch("again-filled"),
        dutch_with("again-not-baked", &[("product", "Rozijnenbrood")]),
        "€\u{a0}16,00".to_owned(),
        "autofocus".to_owned(),
    ] {
        assert!(panel.contains(&expected), "{expected}: {panel}");
    }
    assert!(panel.contains("alert-warning"), "{panel}");
    for expected in [
        "<div id=\"bestel-hetzelfde\" hx-swap-oob=\"true\"></div>".to_owned(),
        format!("id=\"bestel-{}\"", bakery.landbrood.get()),
        format!("name=\"prijs-{}\"", bakery.landbrood.get()),
        "value=\"8,00\"".to_owned(),
        "id=\"mandje-link\"".to_owned(),
        "site-nav-count".to_owned(),
    ] {
        assert!(reply.body.contains(&expected), "{expected}: {}", reply.body);
    }

    let page = browser.get(&drop_path(&bakery.next)).await;
    assert!(!shows_block(&page.body), "a filled basket hides the block");
    let again = browser.again(&bakery.next, Some(order), false).await;
    assert_eq!(again.status, StatusCode::SEE_OTHER);
    assert_eq!(
        again.header(LOCATION),
        format!("{}#mandje", drop_path(&bakery.next))
    );

    let checkout = browser
        .get(&format!("/drops/{}/afrekenen", bakery.next.day.get()))
        .await;
    assert!(
        checkout
            .body
            .contains(&format!("value=\"{}\" checked", bakery.next.slot)),
        "the same pickup moment is chosen: {}",
        checkout.body
    );
    assert!(checkout.body.contains("Landbrood"), "{}", checkout.body);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_javascript_the_page_comes_back_with_the_message(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let mut conn = shop.pool.acquire().await.unwrap();
    on_range(&mut conn, bakery.next.day, bakery.rozijnen, None).await;
    sqlx::query("UPDATE product SET price_incl_cents = 1000, min_price_cents = 900 WHERE id = $1")
        .bind(bakery.landbrood.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let reply = browser.again(&bakery.next, Some(order), false).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let panel = cart_panel(&reply.body);
    for expected in [
        dutch("again-filled"),
        dutch_with(
            "again-price-changed",
            &[
                ("product", "Landbrood"),
                ("was", "€\u{a0}8,00"),
                ("now", "€\u{a0}10,00"),
            ],
        ),
        "€\u{a0}24,50".to_owned(),
    ] {
        assert!(panel.contains(&expected), "{expected}: {panel}");
    }
    assert!(!shows_block(&reply.body), "{}", reply.body);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn quantities_are_capped_by_what_is_left(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let mut conn = shop.pool.acquire().await.unwrap();
    on_range(&mut conn, bakery.next.day, bakery.landbrood, Some(1)).await;

    let reply = browser.again(&bakery.next, Some(order), true).await;
    let panel = cart_panel(&reply.body);
    assert!(
        panel.contains(&dutch_with(
            "again-lowered",
            &[("product", "Landbrood"), ("qty", "1")]
        )),
        "{panel}"
    );
    assert!(panel.contains("€\u{a0}8,00"), "{panel}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_stranger_sees_nothing_and_gets_no_cookie(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (_, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM http_session")
        .fetch_one(&shop.pool)
        .await
        .unwrap();

    let stranger = Browser::new(&shop);
    let page = stranger.get(&drop_path(&bakery.next)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(stranger.cookie().is_empty(), "a page view sets no cookie");
    assert!(page.header(SET_COOKIE).is_empty());
    assert!(!shows_block(&page.body), "{}", page.body);
    let page = stranger
        .get(&format!(
            "{}?opnieuw={}",
            drop_path(&bakery.next),
            order.get()
        ))
        .await;
    assert!(!shows_block(&page.body), "{}", page.body);
    assert!(stranger.cookie().is_empty());

    let reply = stranger.again(&bakery.next, Some(order), true).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.header("hx-redirect"),
        format!("{}#mandje", drop_path(&bakery.next))
    );
    assert!(stranger.cookie().is_empty(), "nothing was stored");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM http_session")
            .fetch_one(&shop.pool)
            .await
            .unwrap(),
        sessions
    );

    let planted = Browser::new(&shop);
    *planted.cookie.borrow_mut() = visitor::stored_session(&shop.pool).await;
    assert!(!shows_block(
        &planted.get(&drop_path(&bakery.next)).await.body
    ));
    let reply = planted.again(&bakery.next, Some(order), false).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let html = planted.get(&drop_path(&bakery.next)).await.body;
    assert!(!cart_panel(&html).contains("Landbrood"), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_guest_can_only_use_the_order_of_this_browser(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (_, theirs) = bought_as_guest(&shop, &bakery, "ander@example.org").await;
    let (browser, _) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let mut conn = shop.pool.acquire().await.unwrap();
    sqlx::query("UPDATE order_line SET qty = 5 WHERE order_id = $1")
        .bind(theirs.get())
        .execute(&mut *conn)
        .await
        .unwrap();

    let page = browser
        .get(&format!(
            "{}?opnieuw={}",
            drop_path(&bakery.next),
            theirs.get()
        ))
        .await;
    assert!(page.body.contains(&summary()), "{}", page.body);
    let reply = browser.again(&bakery.next, Some(theirs), true).await;
    let panel = cart_panel(&reply.body);
    assert!(
        panel.contains("€\u{a0}16,00"),
        "the browser's own 2 loaves: {panel}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_block_is_only_on_an_open_drop_with_an_empty_basket(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let mut conn = shop.pool.acquire().await.unwrap();
    let planned = days::create(&mut conn, &saturday("2026-11-14", None))
        .await
        .unwrap();
    on_range(&mut conn, planned.id, bakery.landbrood, None).await;
    let html = browser
        .get(&format!("/drops/{}", planned.id.get()))
        .await
        .body;
    assert!(!shows_block(&html), "planned: {html}");

    browser
        .add(bakery.next.day, bakery.landbrood, "1", Some("6,00"))
        .await;
    let html = browser.get(&drop_path(&bakery.next)).await.body;
    assert!(!shows_block(&html), "a basket: {html}");
    let reply = browser.again(&bakery.next, Some(order), true).await;
    assert_eq!(
        reply.header("hx-redirect"),
        format!("{}#mandje", drop_path(&bakery.next))
    );
    let html = browser.get(&drop_path(&bakery.next)).await.body;
    assert!(
        cart_panel(&html).contains("€\u{a0}6,00"),
        "unchanged: {html}"
    );

    shop.clock.set(ts("2026-11-06T12:00:00Z"));
    let html = browser.get(&drop_path(&bakery.next)).await.body;
    assert!(!shows_block(&html), "closed: {html}");
    let reply = browser.again(&bakery.next, Some(order), false).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_basket_of_another_drop_is_replaced_and_said(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    browser
        .add(bakery.last.day, bakery.rozijnen, "1", None)
        .await;
    let html = browser.get(&drop_path(&bakery.next)).await.body;
    assert!(shows_block(&html), "{html}");
    let reply = browser.again(&bakery.next, Some(order), true).await;
    let panel = cart_panel(&reply.body);
    assert!(panel.contains(&dutch("cart-replaced")), "{panel}");
    assert!(panel.contains("€\u{a0}16,00"), "{panel}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn another_site_cannot_post_it(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let reply = browser
        .post(
            &again_path(&bakery.next),
            &[("bestelling", &order.get().to_string())],
            false,
            false,
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let html = browser.get(&drop_path(&bakery.next)).await.body;
    assert!(shows_block(&html), "nothing changed: {html}");

    let customer = signed_in(&shop, "gast@example.org").await;
    let reply = customer
        .post(
            &again_path(&bakery.next),
            &[("bestelling", &order.get().to_string())],
            true,
            false,
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "no form token");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_signed_in_customer_orders_their_own_last_order_again(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (_, mine) = bought_as_guest(&shop, &bakery, "vaste@example.org").await;
    let (_, theirs) = bought_as_guest(&shop, &bakery, "ander@example.org").await;
    let mut conn = shop.pool.acquire().await.unwrap();
    sqlx::query("UPDATE order_line SET qty = 5 WHERE order_id = $1")
        .bind(theirs.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let customer = signed_in(&shop, "vaste@example.org").await;

    let page = customer.get(&drop_path(&bakery.next)).await;
    assert!(page.body.contains(&summary()), "{}", page.body);
    assert!(
        page.body
            .contains(&format!("name=\"bestelling\" value=\"{}\"", mine.get())),
        "{}",
        page.body
    );
    let page = customer
        .get(&format!(
            "{}?opnieuw={}",
            drop_path(&bakery.next),
            theirs.get()
        ))
        .await;
    assert!(
        page.body.contains(&summary()),
        "never theirs: {}",
        page.body
    );
    assert!(!page.body.contains("5 × Landbrood"), "{}", page.body);

    let reply = customer.again(&bakery.next, Some(theirs), true).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(
        cart_panel(&reply.body).contains("€\u{a0}16,00"),
        "{}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_customer_picks_an_older_order_from_mijn_bestellingen(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let browser = Browser::new(&shop);
    browser
        .add(bakery.last.day, bakery.landbrood, "3", Some("5,00"))
        .await;
    let reply = browser.checkout(&bakery.last, "vaste@example.org").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let older = pay_newest(&shop).await;
    let (_, newer) = bought_as_guest(&shop, &bakery, "vaste@example.org").await;
    let customer = signed_in(&shop, "vaste@example.org").await;

    let list = customer.get("/mijn-bestellingen").await.body;
    for (order, date) in [(older, "za 31 okt"), (newer, "za 31 okt")] {
        for drop in [&bakery.last, &bakery.next] {
            let href = format!(
                "{}?opnieuw={}#bestel-hetzelfde",
                drop_path(drop),
                order.get()
            );
            assert!(list.contains(&href), "{href}: {list}");
        }
        assert!(
            list.contains(&dutch_with("account-orders-again-on", &[("date", date)])),
            "{list}"
        );
    }
    assert!(
        list.contains(&dutch_with(
            "account-orders-again-on",
            &[("date", "za 7 nov")]
        )),
        "{list}"
    );

    let page = customer
        .get(&format!(
            "{}?opnieuw={}",
            drop_path(&bakery.next),
            older.get()
        ))
        .await;
    assert!(
        page.body
            .contains(&dutch_with("again-summary", &[("lines", "3 × Landbrood")])),
        "{}",
        page.body
    );
    let order = older.get().to_string();
    assert!(page.body.contains(&format!(r#""X-Reorder-Id":"{order}""#)));
    let id = bakery.landbrood.get().to_string();
    let token = customer.csrf.borrow().clone();
    let rejected = customer
        .send(
            Request::post(format!("{}/mandje", drop_path(&bakery.next)))
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("sec-fetch-site", "same-origin")
                .header("hx-request", "true")
                .header("x-menu-key", "outdated")
                .header("x-reorder-id", &order),
            Body::from(form(&[
                ("_csrf", &token),
                ("product", &id),
                (&format!("aantal-{id}"), "1"),
                (&format!("prijs-{id}"), "1,23"),
            ])),
        )
        .await;
    assert_eq!(rejected.header("hx-retarget"), "body");
    assert!(
        rejected
            .body
            .contains(&format!(r#"name="bestelling" value="{order}""#))
    );
    assert!(
        rejected
            .body
            .contains(&format!(r#"name="prijs-{id}" value="1,23""#))
    );
    assert!(rejected.body.contains(&dutch_with(
        "cart-error-price-low",
        &[("min", "€\u{a0}4,00")]
    )));
    let reply = customer.again(&bakery.next, Some(older), true).await;
    assert!(
        cart_panel(&reply.body).contains("€\u{a0}15,00"),
        "{}",
        reply.body
    );

    shop.clock.set(ts("2026-10-30T12:00:00Z"));
    let list = customer.get("/mijn-bestellingen").await.body;
    let href = format!(
        "{}?opnieuw={}#bestel-hetzelfde",
        drop_path(&bakery.next),
        newer.get()
    );
    assert!(list.contains(&href), "{list}");
    assert!(
        list.contains(&format!(">{}</a>", dutch("account-orders-again"))),
        "{list}"
    );
    assert!(
        !list.contains(&format!("{}?opnieuw", drop_path(&bakery.last))),
        "{list}"
    );

    shop.clock.set(ts("2026-11-06T12:00:00Z"));
    let list = customer.get("/mijn-bestellingen").await.body;
    assert!(!list.contains("opnieuw="), "no open drop: {list}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_business_customer_sees_nothing(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (_, order) = bought_as_guest(&shop, &bakery, "inkoop@example.org").await;
    sqlx::query(
        "INSERT INTO business_account (customer_id, company_name, kvk, invoice_address,
            invoice_email, on_account_allowed)
        SELECT customer_id, 'Café De Hoek', '12345678', 'Dorpsstraat 1', 'factuur@example.org', true
        FROM \"order\" WHERE id = $1",
    )
    .bind(order.get())
    .execute(&shop.pool)
    .await
    .unwrap();
    let customer = signed_in(&shop, "inkoop@example.org").await;
    let html = customer.get(&drop_path(&bakery.next)).await.body;
    assert!(!shows_block(&html), "{html}");
    let list = customer.get("/mijn-bestellingen").await.body;
    assert!(!list.contains("opnieuw="), "{list}");
    let reply = customer.again(&bakery.next, Some(order), true).await;
    assert_eq!(
        reply.header("hx-redirect"),
        format!("{}#mandje", drop_path(&bakery.next))
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unpaid_or_refunded_order_is_not_offered(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    sqlx::query("UPDATE payment SET refunded_cents = amount_cents WHERE order_id = $1")
        .bind(order.get())
        .execute(&shop.pool)
        .await
        .unwrap();
    assert!(!shows_block(
        &browser.get(&drop_path(&bakery.next)).await.body
    ));

    let unpaid = Browser::new(&shop);
    unpaid
        .add(bakery.last.day, bakery.rozijnen, "1", None)
        .await;
    let reply = unpaid.checkout(&bakery.last, "nieuw@example.org").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert!(!shows_block(
        &unpaid.get(&drop_path(&bakery.last)).await.body
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_charity_choice_of_last_time_is_the_default(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    company_details(&mut conn).await;
    let voedselbank: i64 = sqlx::query_scalar(
        "INSERT INTO charity (name, description, url) VALUES ('Voedselbank', 'Helpt', 'https://example.org/a') RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let hospice: i64 = sqlx::query_scalar(
        "INSERT INTO charity (name, description, url) VALUES ('Hospice', 'Helpt', 'https://example.org/b') RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let charity = Some(CharityId::new(voedselbank));
    let last = open_drop(&mut conn, &saturday("2026-10-31", charity)).await;
    let next = open_drop(&mut conn, &saturday("2026-11-07", charity)).await;
    let bread = product(&mut conn, "Landbrood", 600, None).await;
    on_range(&mut conn, last.day, bread, None).await;
    on_range(&mut conn, next.day, bread, None).await;

    let browser = Browser::new(&shop);
    browser.add(last.day, bread, "1", None).await;
    let hospice_value = hospice.to_string();
    let reply = browser
        .post(
            &format!("/drops/{}/bestellen", last.day.get()),
            &[
                ("naam", "Test Klant"),
                ("email", "gast@example.org"),
                ("telefoon", ""),
                ("ophaalmoment", &last.slot),
                ("donatie", &hospice_value),
            ],
            false,
            true,
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    pay_newest(&shop).await;

    let before = browser
        .get(&format!("/drops/{}/afrekenen", next.day.get()))
        .await;
    assert_eq!(before.status, StatusCode::SEE_OTHER, "no basket yet");
    browser.again(&next, None, true).await;
    let checkout = browser
        .get(&format!("/drops/{}/afrekenen", next.day.get()))
        .await;
    assert!(
        checkout
            .body
            .contains(&format!("value=\"{hospice}\" selected")),
        "{}",
        checkout.body
    );
    assert!(
        checkout
            .body
            .contains(&format!("value=\"{}\" checked", next.slot)),
        "{}",
        checkout.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_link_to_a_drop_where_none_of_the_breads_can_be_ordered(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (_, order) = bought_as_guest(&shop, &bakery, "vaste@example.org").await;
    let customer = signed_in(&shop, "vaste@example.org").await;
    shop.clock.set(ts("2026-10-30T12:00:00Z"));
    let href = format!(
        "{}?opnieuw={}#bestel-hetzelfde",
        drop_path(&bakery.next),
        order.get()
    );
    assert!(
        customer
            .get("/mijn-bestellingen")
            .await
            .body
            .contains(&href)
    );

    sqlx::query(
        "UPDATE product SET allergens_approved_by = NULL, allergens_approved_at = NULL
        WHERE id = $1",
    )
    .bind(bakery.landbrood.get())
    .execute(&shop.pool)
    .await
    .unwrap();
    let list = customer.get("/mijn-bestellingen").await.body;
    assert!(!list.contains("opnieuw="), "{list}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn clearing_the_remembered_details_also_clears_the_choices_of_last_time(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, order) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    browser.again(&bakery.next, Some(order), true).await;
    let forget = format!("/drops/{}/afrekenen/wissen", bakery.next.day.get());
    let reply = browser.post(&forget, &[], false, true).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let session: Vec<u8> = sqlx::query_scalar("SELECT data FROM http_session")
        .fetch_one(&shop.pool)
        .await
        .unwrap();
    assert!(
        !String::from_utf8_lossy(&session).contains("order_again"),
        "the choices are gone"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_htmx_add_takes_the_block_away(pool: PgPool) {
    let shop = shop(pool);
    let bakery = bakery(&shop).await;
    let (browser, _) = bought_as_guest(&shop, &bakery, "gast@example.org").await;
    let id = bakery.landbrood.get().to_string();
    let qty = format!("aantal-{id}");
    let price = format!("prijs-{id}");
    let reply = browser
        .post(
            &format!("/drops/{}/mandje", bakery.next.day.get()),
            &[("product", &id), (&qty, "1"), (&price, "6,00")],
            true,
            true,
        )
        .await;
    assert!(
        reply
            .body
            .contains("<div id=\"bestel-hetzelfde\" hx-swap-oob=\"true\"></div>"),
        "{}",
        reply.body
    );
    let reply = browser
        .post(
            &format!("/drops/{}/mandje", bakery.next.day.get()),
            &[("product", &id), (&qty, "0")],
            true,
            true,
        )
        .await;
    assert!(!reply.body.contains("bestel-hetzelfde"), "{}", reply.body);
}
