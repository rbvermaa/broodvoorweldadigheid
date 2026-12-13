//! Privacy tools over HTTP (F12, ADR 0031): a signed-in customer downloads their data,
//! sets drop-alert consent and deletes their account; the owner does export and delete
//! from the back office.
#![forbid(unsafe_code)]

mod support;

use db::audit::Actor;
use std::net::SocketAddr;
use std::sync::Arc;

use auth::{NewStaff, Role};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE,
};
use axum::http::{HeaderMap, Request, StatusCode};
use bakedays::{NewBakeDay, Schedule, days};
use db::PgPool;
use domain::{PickupLocationId, ProductId};
use i18n::Translator;
use jiff::Timestamp;
use orders::{Cart, CustomerInput, OrderedBy};
use server::AppState;
use server::config::Config;
use support::signed_in_at;
use testkit::FakeClock;
use tower::ServiceExt;

const ORIGIN: &str = "https://broodvoorweldadigheid.nl";
const KNOWN: &str = "klant@example.nl";
const NOW: &str = "2026-10-28T12:00:00Z";

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn dutch(id: &str) -> String {
    Translator::dutch().unwrap().t(id, None).unwrap()
}

fn english(id: &str) -> String {
    Translator::english().unwrap().t(id, None).unwrap()
}

struct App {
    router: Router,
}

async fn app(pool: &PgPool) -> App {
    sqlx::query(
        "UPDATE company SET kvk = '12345678',
            address = 'Majoor van Swietenlaan 15, 8382 CE Frederiksoord'",
    )
    .execute(pool)
    .await
    .unwrap();
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
        "PUBLIC_URL" => Some(ORIGIN.to_owned()),
        _ => None,
    })
    .unwrap();
    let clock = Arc::new(FakeClock::new(ts(NOW)));
    let router = server::router(
        AppState::new(pool.clone(), Translator::dutch().unwrap(), config).with_clock(clock),
    );
    App { router }
}

async fn customer(pool: &PgPool, email: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO customer (email, name, phone, created_at)
        VALUES ($1, 'Sanne', '06 1234 5678', now()) RETURNING id",
    )
    .bind(email)
    .fetch_one(pool)
    .await
    .unwrap()
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    cookie: Option<String>,
    body: String,
}

impl Reply {
    fn header(&self, name: impl axum::http::header::AsHeaderName) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }
}

async fn send(app: &App, mut request: Request<Body>) -> Reply {
    request
        .extensions_mut()
        .insert(ConnectInfo("192.0.2.7:4000".parse::<SocketAddr>().unwrap()));
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let cookie = headers
        .get(SET_COOKIE)
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_owned());
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    Reply {
        status,
        headers,
        cookie,
        body: String::from_utf8(bytes.to_vec()).unwrap(),
    }
}

async fn get(app: &App, path: &str, cookie: Option<&str>) -> Reply {
    let mut request = Request::get(path);
    if let Some(cookie) = cookie.filter(|cookie| !cookie.is_empty()) {
        request = request.header(COOKIE, cookie);
    }
    send(app, request.body(Body::empty()).unwrap()).await
}

/// A form post as a browser sends it from one of our own pages.
async fn post(app: &App, path: &str, cookie: Option<&str>, body: &str) -> Reply {
    let mut request = Request::post(path)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("sec-fetch-site", "same-origin");
    if let Some(cookie) = cookie.filter(|cookie| !cookie.is_empty()) {
        request = request.header(COOKIE, cookie);
    }
    send(app, request.body(Body::from(body.to_owned())).unwrap()).await
}

async fn htmx(app: &App, path: &str, cookie: &str, token: &str) -> Reply {
    send(
        app,
        Request::post(path)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(COOKIE, cookie)
            .header("hx-request", "true")
            .header("x-csrf-token", token)
            .body(Body::empty())
            .unwrap(),
    )
    .await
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

/// Signs `email` in through a login link; the session cookie and the CSRF token of
/// "Mijn bestellingen".
async fn customer_signed_in(app: &App, pool: &PgPool, email: &str) -> (String, String) {
    let page = get(app, "/inloggen", None).await;
    let cookie = page.cookie.unwrap_or_default();
    let body = format!(
        "_csrf={}&email={}",
        csrf_of(&page.body),
        email.replace('@', "%40")
    );
    post(app, "/inloggen", Some(&cookie), &body).await;
    let text: String = sqlx::query_scalar(
        "SELECT text_body FROM email_outbox WHERE kind = 'login_link' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let start = text.find(&format!("{ORIGIN}/inloggen/")).unwrap() + ORIGIN.len();
    let link = &text[start..start + "/inloggen/".len() + 43];
    let page = get(app, link, None).await;
    let cookie = page.cookie.unwrap_or_default();
    let reply = post(
        app,
        link,
        Some(&cookie),
        &format!("_csrf={}", csrf_of(&page.body)),
    )
    .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let cookie = reply.cookie.unwrap();
    let page = get(app, "/mijn-bestellingen", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK);
    let token = csrf_of(&page.body);
    assert_eq!(token.len(), 43, "signed in, so with a token");
    (cookie, token)
}

async fn subscriber(pool: &PgPool, email: &str) -> Option<(bool, bool)> {
    sqlx::query_as(
        "SELECT confirmed_at IS NOT NULL, unsubscribed_at IS NOT NULL FROM subscriber
        WHERE lower(email) = lower($1)",
    )
    .bind(email)
    .fetch_optional(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_orders_page_offers_download_consent_and_delete(pool: PgPool) {
    drop_alerts_on(&pool).await;
    customer(&pool, KNOWN).await;
    let app = app(&pool).await;
    let (cookie, _) = customer_signed_in(&app, &pool, KNOWN).await;
    let page = get(&app, "/mijn-bestellingen", Some(&cookie)).await;
    for id in [
        "privacy-heading",
        "privacy-download",
        "privacy-drop-alerts",
        "privacy-delete",
        "privacy-delete-text",
    ] {
        assert!(page.body.contains(&dutch(id)), "{id}");
    }
    assert!(page.body.contains("href=\"/mijn-bestellingen/gegevens\""));
    assert!(
        page.body
            .contains("action=\"/mijn-bestellingen/verwijderen\"")
    );
    assert!(page.body.contains("<dialog"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_download_holds_the_customers_data_and_is_never_cached(pool: PgPool) {
    customer(&pool, KNOWN).await;
    let app = app(&pool).await;
    assert_eq!(
        get(&app, "/mijn-bestellingen/gegevens", None)
            .await
            .header(LOCATION),
        Some("/inloggen")
    );
    let (cookie, _) = customer_signed_in(&app, &pool, KNOWN).await;
    let file = get(&app, "/mijn-bestellingen/gegevens", Some(&cookie)).await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.header(CACHE_CONTROL), Some("private, no-store"));
    assert!(
        file.header(CONTENT_TYPE)
            .unwrap()
            .starts_with("application/json")
    );
    assert!(
        file.header(CONTENT_DISPOSITION)
            .unwrap()
            .starts_with("attachment")
    );
    let json: serde_json::Value = serde_json::from_str(&file.body).unwrap();
    assert_eq!(json["customer"]["email"], KNOWN);
    assert_eq!(json["customer"]["phone"], "06 1234 5678");
    assert_eq!(json["logins"].as_array().unwrap().len(), 1);
    assert_eq!(json["login_links"].as_array().unwrap().len(), 1);
    assert!(json["drop_alerts"].is_null());
    assert_eq!(json["customer"]["marketing_consent"], false);

    sqlx::query(
        "INSERT INTO subscriber (email, confirmed_at, created_at) VALUES ($1, now(), now())",
    )
    .bind(KNOWN)
    .execute(&pool)
    .await
    .unwrap();
    let file = get(&app, "/mijn-bestellingen/gegevens", Some(&cookie)).await;
    let json: serde_json::Value = serde_json::from_str(&file.body).unwrap();
    assert!(json["drop_alerts"]["confirmed_at"].is_string());
    assert_eq!(
        json["customer"]["marketing_consent"], true,
        "the subscription decides, also when it was made on /meldingen"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn consent_signs_the_address_up_for_drop_alerts_and_off_again(pool: PgPool) {
    drop_alerts_on(&pool).await;
    customer(&pool, KNOWN).await;
    let app = app(&pool).await;
    let (cookie, token) = customer_signed_in(&app, &pool, KNOWN).await;
    let without_token = post(
        &app,
        "/mijn-bestellingen/meldingen",
        Some(&cookie),
        "meldingen=ja",
    )
    .await;
    assert_eq!(without_token.status, StatusCode::FORBIDDEN);
    assert_eq!(subscriber(&pool, KNOWN).await, None);

    let on = post(
        &app,
        "/mijn-bestellingen/meldingen",
        Some(&cookie),
        &format!("_csrf={token}&meldingen=ja"),
    )
    .await;
    assert_eq!(on.status, StatusCode::SEE_OTHER);
    assert_eq!(subscriber(&pool, KNOWN).await, Some((true, false)));
    let consent: bool = sqlx::query_scalar("SELECT marketing_consent FROM customer")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(consent);
    let confirmations: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox WHERE kind = 'subscription_confirmation'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(confirmations, 0, "the login proved the address");
    let page = get(&app, "/mijn-bestellingen?opgeslagen=1", Some(&cookie)).await;
    assert!(
        page.body
            .contains("id=\"meldingen\" name=\"meldingen\" value=\"ja\" checked")
    );

    let off = post(
        &app,
        "/mijn-bestellingen/meldingen",
        Some(&cookie),
        &format!("_csrf={token}"),
    )
    .await;
    assert_eq!(off.status, StatusCode::SEE_OTHER);
    assert_eq!(subscriber(&pool, KNOWN).await, Some((true, true)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn deleting_needs_the_csrf_token(pool: PgPool) {
    customer(&pool, KNOWN).await;
    let app = app(&pool).await;
    let (cookie, _) = customer_signed_in(&app, &pool, KNOWN).await;
    let reply = post(&app, "/mijn-bestellingen/verwijderen", Some(&cookie), "").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM customer WHERE erased_at IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn deleting_erases_the_customer_mails_them_and_ends_the_session(pool: PgPool) {
    customer(&pool, KNOWN).await;
    sqlx::query(
        "INSERT INTO subscriber (email, confirmed_at, created_at) VALUES ($1, now(), now())",
    )
    .bind(KNOWN)
    .execute(&pool)
    .await
    .unwrap();
    let app = app(&pool).await;
    let (cookie, token) = customer_signed_in(&app, &pool, KNOWN).await;

    let reply = htmx(&app, "/mijn-bestellingen/verwijderen", &cookie, &token).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.header("hx-redirect"),
        Some("/mijn-bestellingen/verwijderd")
    );

    let (email, name, phone): (String, String, Option<String>) =
        sqlx::query_as("SELECT email, name, phone FROM customer")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!email.contains("klant"), "{email}");
    assert_ne!(name, "Sanne");
    assert_eq!(phone, None);
    assert_eq!(subscriber(&pool, KNOWN).await, None);
    let mails: Vec<(String, String)> =
        sqlx::query_as("SELECT kind, to_address FROM email_outbox ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(mails, [("account_deleted".to_owned(), KNOWN.to_owned())]);
    let logins: i64 = sqlx::query_scalar("SELECT count(*) FROM customer_login")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(logins, 0);
    assert_eq!(
        get(&app, "/mijn-bestellingen", Some(&cookie))
            .await
            .header(LOCATION),
        Some("/inloggen")
    );
    let done = get(&app, "/mijn-bestellingen/verwijderd", None).await;
    assert!(done.body.contains(&dutch("privacy-erased-title")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_open_order_keeps_the_account(pool: PgPool) {
    let app = app(&pool).await;
    order_for(&pool, &FakeClock::new(ts(NOW)), KNOWN).await;
    let (cookie, token) = customer_signed_in(&app, &pool, KNOWN).await;
    let reply = post(
        &app,
        "/mijn-bestellingen/verwijderen",
        Some(&cookie),
        &format!("_csrf={token}"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(
        reply.header(LOCATION),
        Some("/mijn-bestellingen?verwijderen=open")
    );
    let page = get(&app, "/mijn-bestellingen?verwijderen=open", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&dutch("privacy-refused-open")));
}

async fn staff_user(pool: &PgPool, role: Role) -> auth::StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: format!("sub-{role}"),
            name: format!("Staff {role}"),
            email: None,
            role,
        },
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_reaches_the_customer_tools(pool: PgPool) {
    let id = customer(&pool, KNOWN).await;
    let app = app(&pool).await;
    for role in [Role::Baker, Role::Counter] {
        let (cookie, token) = signed_in_at(&pool, &staff_user(&pool, role).await, ts(NOW)).await;
        for reply in [
            get(&app, "/staff/customers", Some(&cookie)).await,
            post(
                &app,
                "/staff/customers",
                Some(&cookie),
                &format!("_csrf={token}&email=klant%40example.nl"),
            )
            .await,
            get(
                &app,
                &format!("/staff/customers/{id}/export"),
                Some(&cookie),
            )
            .await,
            post(
                &app,
                &format!("/staff/customers/{id}/erase"),
                Some(&cookie),
                &format!("_csrf={token}"),
            )
            .await,
        ] {
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{role}");
            assert!(!reply.body.contains(KNOWN));
        }
    }
    let name: String = sqlx::query_scalar("SELECT name FROM customer")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Sanne");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_finds_exports_and_erases_a_customer(pool: PgPool) {
    let id = customer(&pool, KNOWN).await;
    let app = app(&pool).await;
    let owner = staff_user(&pool, Role::Owner).await;
    let (cookie, token) = signed_in_at(&pool, &owner, ts(NOW)).await;
    let page = get(&app, "/staff/customers", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK);
    let found = post(
        &app,
        "/staff/customers",
        Some(&cookie),
        &format!("_csrf={token}&email=+Klant%40Example.nl+"),
    )
    .await;
    assert_eq!(found.status, StatusCode::OK);
    assert!(found.body.contains("Sanne"));
    assert!(
        found
            .body
            .contains(&format!("/staff/customers/{id}/export"))
    );
    let none = post(
        &app,
        "/staff/customers",
        Some(&cookie),
        &format!("_csrf={token}&email=niemand%40example.nl"),
    )
    .await;
    assert!(none.body.contains(&english("staff-customers-none-title")));

    let file = get(
        &app,
        &format!("/staff/customers/{id}/export"),
        Some(&cookie),
    )
    .await;
    assert_eq!(file.status, StatusCode::OK);
    assert_eq!(file.header(CACHE_CONTROL), Some("private, no-store"));
    let json: serde_json::Value = serde_json::from_str(&file.body).unwrap();
    assert_eq!(json["customer"]["name"], "Sanne");

    let without_token = post(
        &app,
        &format!("/staff/customers/{id}/erase"),
        Some(&cookie),
        "",
    )
    .await;
    assert_eq!(without_token.status, StatusCode::FORBIDDEN);
    let erased = htmx(
        &app,
        &format!("/staff/customers/{id}/erase"),
        &cookie,
        &token,
    )
    .await;
    assert_eq!(
        erased.header("hx-redirect"),
        Some("/staff/customers?verwijderd=1")
    );
    let name: String = sqlx::query_scalar("SELECT name FROM customer")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(name, "Sanne");
    let to: String =
        sqlx::query_scalar("SELECT to_address FROM email_outbox WHERE kind = 'account_deleted'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(to, KNOWN);
    assert_eq!(
        get(
            &app,
            &format!("/staff/customers/{id}/export"),
            Some(&cookie)
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    let again = htmx(
        &app,
        &format!("/staff/customers/{id}/erase"),
        &cookie,
        &token,
    )
    .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
}
async fn order_for(pool: &PgPool, clock: &FakeClock, email: &str) -> orders::Order {
    let mut conn = pool.acquire().await.unwrap();
    let day = days::create(
        &mut conn,
        &NewBakeDay {
            date: "2026-10-31".parse().unwrap(),
            location_id: PickupLocationId::new(1),
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap();
    days::update_schedule(
        &mut conn,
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
    let slot = days::list_slots(&mut conn, day.id).await.unwrap()[0].id;
    let bread: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role)
            VALUES ('test-baker', 'Testbakker', 'baker') RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-08-01T10:00:00Z')
         INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online, allergens_approved_by, allergens_approved_at)
         VALUES ('Desem', 450, 9, 800, 900, true, (SELECT id FROM baker),
            '2026-10-01T10:00:00Z')
         RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let bread = ProductId::new(bread);
    bakedays::range::set_product(
        &mut conn,
        day.id,
        &bakedays::BakeDayProduct {
            product_id: bread,
            max_qty: None,
        },
    )
    .await
    .unwrap();
    days::open(&mut conn, clock, day.id, Actor::System("test"))
        .await
        .unwrap();
    let mut cart = Cart::new(day.id);
    cart.set(bread, 2, None).unwrap();
    orders::checkout(
        &mut conn,
        clock,
        &cart,
        &CustomerInput {
            email: email.to_owned(),
            name: "Sanne".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        slot,
        OrderedBy::Guest,
    )
    .await
    .unwrap()
}

/// A poll with two candidates, and a confirmed vote with a wish from `email`.
async fn voted(pool: &PgPool, email: &str) {
    sqlx::query(
        "WITH p AS (
            INSERT INTO poll (title, closes_at, created_at)
            VALUES ('Welk brood?', '2026-10-01T12:00:00Z', now()) RETURNING id
        ), o AS (
            INSERT INTO poll_option (poll_id, name, position)
            SELECT id, name, pos FROM p, (VALUES ('Spelt', 0), ('Rogge', 1)) v(name, pos)
            RETURNING poll_id, id, name
        )
        INSERT INTO vote (poll_id, poll_option_id, email, wish, confirmed_at, created_at)
        SELECT poll_id, id, $1, 'Meer rogge', now(), now() FROM o WHERE name = 'Spelt'",
    )
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn waitlist_is_included_in_the_export_and_removed_on_erasure(pool: PgPool) {
    let app = app(&pool).await;
    customer(&pool, KNOWN).await;
    order_for(&pool, &FakeClock::new(ts(NOW)), "other@example.org").await;
    sqlx::query("INSERT INTO waitlist (bake_day_id, product_id, email, created_at, confirmed_at, leave_hash)
        SELECT bake_day_id, product_id, 'Klant@Example.nl', $1::text::timestamptz, $1::text::timestamptz, 'private'
        FROM bake_day_product")
        .bind(NOW).execute(&pool).await.unwrap();
    let (cookie, token) = customer_signed_in(&app, &pool, KNOWN).await;
    let file = get(&app, "/mijn-bestellingen/gegevens", Some(&cookie)).await;
    let json: serde_json::Value = serde_json::from_str(&file.body).unwrap();
    assert_eq!(json["waitlist"][0]["product"], "Desem");
    assert_eq!(json["waitlist"][0]["confirmed_at"], NOW);
    assert!(!file.body.contains("leave_hash"));
    let reply = htmx(&app, "/mijn-bestellingen/verwijderen", &cookie, &token).await;
    assert_eq!(reply.status, StatusCode::OK);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM waitlist")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn votes_are_in_the_export_and_lose_address_and_wish_on_delete(pool: PgPool) {
    customer(&pool, KNOWN).await;
    voted(&pool, "Klant@Example.nl").await;
    let app = app(&pool).await;
    let (cookie, token) = customer_signed_in(&app, &pool, KNOWN).await;
    let file = get(&app, "/mijn-bestellingen/gegevens", Some(&cookie)).await;
    let json: serde_json::Value = serde_json::from_str(&file.body).unwrap();
    let votes = json["votes"].as_array().unwrap();
    assert_eq!(votes.len(), 1);
    assert_eq!(votes[0]["poll"], "Welk brood?");
    assert_eq!(votes[0]["choice"], "Spelt");
    assert_eq!(votes[0]["wish"], "Meer rogge");
    assert!(votes[0]["confirmed_at"].is_string());

    let reply = htmx(&app, "/mijn-bestellingen/verwijderen", &cookie, &token).await;
    assert_eq!(reply.status, StatusCode::OK);
    let left: Vec<(Option<String>, Option<String>, bool)> =
        sqlx::query_as("SELECT email, wish, confirmed_at IS NOT NULL FROM vote")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        left,
        [(None, None, true)],
        "the vote in the closed poll still counts, anonymously"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_see_an_erased_customer_as_deleted(pool: PgPool) {
    let app = app(&pool).await;
    let clock = FakeClock::new(ts(NOW));
    let order = order_for(&pool, &clock, KNOWN).await;
    sqlx::query(
        r#"UPDATE "order" SET status = 'picked_up', paid_at = now(), hold_expires_at = NULL
        WHERE id = $1"#,
    )
    .bind(order.id.get())
    .execute(&pool)
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let erased = orders::privacy::erase(
        &mut conn,
        order.customer_id,
        orders::audit::Actor::System("test"),
        ts(NOW),
    )
    .await
    .unwrap();
    assert!(matches!(erased, orders::privacy::Erase::Erased { .. }));
    drop(conn);

    let owner = staff_user(&pool, Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, ts(NOW)).await;
    let label = format!(
        "<span class=\"field-hint\">{}</span>",
        english("customer-erased")
    );
    let day = order.bake_day_id.get();
    for path in [
        format!("/staff/bake-days/{day}/orders"),
        format!("/staff/orders/{}", order.id.get()),
        format!("/staff/bake-days/{day}/pickup-list"),
    ] {
        let page = get(&app, &path, Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        assert!(page.body.contains(&label), "{path}: {}", page.body);
        for blank in ["<td>-</td>", "<dd>-</dd>", "<h3>-</h3>", "erased.invalid"] {
            assert!(!page.body.contains(blank), "{path} shows {blank}");
        }
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn with_drop_alerts_switched_off_the_account_page_signs_nobody_up(pool: PgPool) {
    customer(&pool, KNOWN).await;
    sqlx::query("UPDATE company SET drop_alerts = false")
        .execute(&pool)
        .await
        .unwrap();
    let app = app(&pool).await;
    let (cookie, token) = customer_signed_in(&app, &pool, KNOWN).await;
    let page = get(&app, "/mijn-bestellingen", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("name=\"meldingen\""));

    let on = post(
        &app,
        "/mijn-bestellingen/meldingen",
        Some(&cookie),
        &format!("_csrf={token}&meldingen=ja"),
    )
    .await;
    assert_eq!(on.status, StatusCode::SEE_OTHER);
    assert_eq!(subscriber(&pool, KNOWN).await, None);

    sqlx::query(
        "INSERT INTO subscriber (email, confirmed_at, created_at) VALUES ($1, now(), now())",
    )
    .bind(KNOWN)
    .execute(&pool)
    .await
    .unwrap();
    let page = get(&app, "/mijn-bestellingen", Some(&cookie)).await;
    assert!(
        page.body
            .contains("id=\"meldingen\" name=\"meldingen\" value=\"ja\" checked"),
        "a subscriber can still take the address off"
    );
    let off = post(
        &app,
        "/mijn-bestellingen/meldingen",
        Some(&cookie),
        &format!("_csrf={token}"),
    )
    .await;
    assert_eq!(off.status, StatusCode::SEE_OTHER);
    assert_eq!(subscriber(&pool, KNOWN).await, Some((true, true)));
}

async fn drop_alerts_on(pool: &PgPool) {
    sqlx::query("UPDATE company SET drop_alerts = true")
        .execute(pool)
        .await
        .unwrap();
}
