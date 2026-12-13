//! "Ready to open?" on a planned Bread Drop and on Vandaag (F1, F10, F25).
#![forbid(unsafe_code)]

mod support;

use std::net::SocketAddr;
use std::sync::Arc;

use auth::{NewStaff, Role};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Request, StatusCode};
use bakedays::{BakeDayProduct, BakeDayStatus, NewBakeDay, days, range};
use db::PgPool;
use domain::{BakeDayId, CharityId, Clock, PickupLocationId, ProductId};
use i18n::{FluentArgs, Translator};
use orders::audit::Actor;
use server::AppState;
use server::config::Config;
use support::signed_in_at;
use testkit::FakeClock;
use tower::ServiceExt;

/// Tuesday 1 December 2026, 11:00 in the bakery. Saturday 5 December has its order
/// deadline on Thursday 3 December, 20:00.
const NOW: &str = "2026-12-01T10:00:00Z";

struct App {
    router: Router,
    pool: PgPool,
    clock: Arc<FakeClock>,
}

fn app(pool: PgPool) -> App {
    let config = Config::from_lookup(|key| {
        (key == "DATABASE_URL").then(|| "postgres://unused/db".to_string())
    })
    .expect("config");
    let clock = Arc::new(FakeClock::new(NOW.parse().expect("now")));
    let state = AppState::new(
        pool.clone(),
        Translator::dutch().expect("Dutch texts"),
        config,
    )
    .with_clock(clock.clone());
    App {
        router: server::router(state),
        pool,
        clock,
    }
}

fn english(id: &str) -> String {
    english_with(id, &[])
}

fn english_with(id: &str, args: &[(&str, &str)]) -> String {
    let mut fluent = FluentArgs::new();
    for (name, value) in args {
        fluent.set(*name, *value);
    }
    let args = (!args.is_empty()).then_some(&fluent);
    Translator::english()
        .expect("English texts")
        .t(id, args)
        .expect("message")
}

struct Reply {
    status: StatusCode,
    text: String,
}

impl Reply {
    #[track_caller]
    fn shows(&self, text: &str) {
        assert!(
            self.text.contains(text),
            "expected {text:?} in:\n{}",
            self.text
        );
    }

    #[track_caller]
    fn lacks(&self, text: &str) {
        assert!(!self.text.contains(text), "unexpected {text:?}");
    }
}

fn decode(html: &str) -> String {
    html.replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#38;", "&")
        .replace("&amp;", "&")
}

struct Client<'a> {
    app: &'a App,
    cookie: String,
    token: String,
}

impl Client<'_> {
    async fn send(&self, mut request: Request<Body>) -> Reply {
        request.extensions_mut().insert(ConnectInfo(
            "192.0.2.10:5000".parse::<SocketAddr>().expect("addr"),
        ));
        let response = self
            .app
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body");
        Reply {
            status,
            text: decode(std::str::from_utf8(&bytes).expect("utf-8")),
        }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(
            Request::get(path)
                .header(COOKIE, &self.cookie)
                .body(Body::empty())
                .expect("request"),
        )
        .await
    }

    async fn post(&self, path: &str) -> Reply {
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(format!("_csrf={}", self.token)))
                .expect("request"),
        )
        .await
    }

    async fn htmx(&self, path: &str) -> Reply {
        self.htmx_form(path, "").await
    }

    async fn htmx_form(&self, path: &str, body: &str) -> Reply {
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("hx-request", "true")
                .header("x-csrf-token", &self.token)
                .body(Body::from(body.to_owned()))
                .expect("request"),
        )
        .await
    }
}

async fn client<'a>(app: &'a App, name: &str, role: Role) -> Client<'a> {
    let user = auth::staff::add(
        &app.pool,
        &NewStaff {
            oidc_sub: format!("sub-{name}"),
            name: name.to_string(),
            email: None,
            role,
        },
    )
    .await
    .expect("add staff");
    let (cookie, token) = signed_in_at(&app.pool, &user, app.clock.now()).await;
    Client { app, cookie, token }
}

/// Saturday 5 December at De Proef, planned, without products.
async fn planned(pool: &PgPool, charity: Option<CharityId>) -> BakeDayId {
    let mut conn = pool.acquire().await.expect("conn");
    days::create(
        &mut conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, 5),
            location_id: PickupLocationId::new(1),
            online_ordering: true,
            charity_id: charity,
        },
    )
    .await
    .expect("bake day")
    .id
}

async fn charity(pool: &PgPool) -> CharityId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO charity (name, url) VALUES ('Voedselbank', 'https://example.org') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("charity");
    CharityId::new(id)
}

/// A product sold online; `approved` approves its allergens and the kitchen-wide list.
async fn product(pool: &PgPool, name: &str, approved: bool) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
            may_contain_approved_at = '2026-11-01T10:00:00Z')
         INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            allergens_approved_by, allergens_approved_at)
         VALUES ($1, 450, 9, 800, 900,
            CASE WHEN $2 THEN (SELECT id FROM baker) END,
            CASE WHEN $2 THEN timestamptz '2026-11-01T10:00:00Z' END) RETURNING id",
    )
    .bind(name)
    .bind(approved)
    .fetch_one(pool)
    .await
    .expect("product");
    ProductId::new(id)
}

async fn on_range(pool: &PgPool, day: BakeDayId, product: ProductId, max_qty: Option<u32>) {
    let mut conn = pool.acquire().await.expect("conn");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: product,
            max_qty,
        },
    )
    .await
    .expect("range");
}

async fn status(pool: &PgPool, day: BakeDayId) -> BakeDayStatus {
    let mut conn = pool.acquire().await.expect("conn");
    days::get(&mut conn, day).await.expect("day").status
}

fn path(day: BakeDayId) -> String {
    format!("/staff/bake-days/{}", day.get())
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_card_lists_what_must_be_fixed_with_links(pool: PgPool) {
    let app = app(pool.clone());
    let day = planned(&pool, None).await;
    let rye = product(&pool, "Rogge", false).await;
    on_range(&pool, day, rye, None).await;
    sqlx::query(
        "UPDATE company SET may_contain_approved_by = NULL, may_contain_approved_at = NULL",
    )
    .execute(&pool)
    .await
    .expect("unapprove");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.get(&path(day)).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("ready-title"));
    page.shows(&english("ready-must-fix"));
    page.shows(&english("ready-kitchen-list"));
    page.shows("href=\"/staff/products/may-contain\"");
    page.shows(&english_with("ready-allergens", &[("product", "Rogge")]));
    page.shows(&format!(
        "href=\"/staff/products/{}#goedkeuring\"",
        rye.get()
    ));
    page.shows(&english("ready-worth-a-look"));
    page.shows(&english("ready-no-charity"));
    page.shows(&format!("href=\"{}#doel\"", path(day)));
    page.shows(&english_with("ready-no-maximum", &[("product", "Rogge")]));
    page.shows(&format!("href=\"{}#aanbod-{}\"", path(day), rye.get()));
    page.lacks(&english("ready-fine"));
    page.shows("class=\"button button-secondary\" data-dialog-open=\"day-open\"");

    let empty = planned_on(&pool, 12).await;
    let page = baker.get(&path(empty)).await;
    page.shows(&english("ready-nothing-to-order"));
    page.shows(&format!("href=\"{}#aanbod-titel\"", path(empty)));
}

/// A planned Saturday in December other than the 5th.
async fn planned_on(pool: &PgPool, day: i8) -> BakeDayId {
    let mut conn = pool.acquire().await.expect("conn");
    days::create(
        &mut conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, day),
            location_id: PickupLocationId::new(1),
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .expect("bake day")
    .id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_complete_drop_shows_one_calm_line_and_a_prominent_open_action(pool: PgPool) {
    let app = app(pool.clone());
    let day = planned(&pool, Some(charity(&pool).await)).await;
    let bread = product(&pool, "Desem", true).await;
    on_range(&pool, day, bread, Some(20)).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.get(&path(day)).await;
    page.shows(&english("ready-fine"));
    page.lacks(&english("ready-must-fix"));
    page.lacks(&english("ready-worth-a-look"));
    page.shows("class=\"button button-primary\" data-dialog-open=\"day-open\"");

    let opened = baker.post(&format!("{}/open", path(day))).await;
    assert_eq!(opened.status, StatusCode::SEE_OTHER, "{}", opened.text);
    assert_eq!(status(&pool, day).await, BakeDayStatus::Open);
    baker.get(&path(day)).await.lacks(&english("ready-title"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_can_inspect_mail_and_backup_health(pool: PgPool) {
    let app = app(pool);
    let owner = client(&app, "Owner", Role::Owner).await;
    let counter = client(&app, "Counter", Role::Counter).await;
    owner.get("/staff").await.shows("/staff/operations");
    owner
        .get("/staff/operations")
        .await
        .shows(&english("ops-backup-unknown"));
    assert_eq!(
        counter.get("/staff/operations").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter.post("/staff/operations/mail/1").await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn company_details_are_required_for_online_opening(pool: PgPool) {
    let app = app(pool.clone());
    let day = planned(&pool, None).await;
    let loaf = product(&pool, "Desem", true).await;
    on_range(&pool, day, loaf, Some(10)).await;
    sqlx::query("UPDATE company SET kvk = NULL, address = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let owner = client(&app, "Owner", Role::Owner).await;
    let baker = client(&app, "Baker", Role::Baker).await;
    let open = format!("{}/open", path(day));
    assert_eq!(owner.post(&open).await.status, StatusCode::CONFLICT);
    owner
        .get(&path(day))
        .await
        .shows("/staff/settings#veld-address");
    let field = "/staff/settings/veld/kvk";
    assert_eq!(
        baker.htmx_form(field, "kvk=12345678").await.status,
        StatusCode::FORBIDDEN
    );
    for bad in ["1234", "1234567x", "123456789"] {
        assert_eq!(
            owner.htmx_form(field, &format!("kvk={bad}")).await.status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert_eq!(
        owner.htmx_form(field, "kvk=01234567").await.status,
        StatusCode::OK
    );
    owner.get("/staff/settings").await.shows("01234567");
    assert_eq!(owner.post(&open).await.status, StatusCode::CONFLICT);
    assert_eq!(
        owner
            .htmx_form("/staff/settings/veld/address", "address=Teststraat+1")
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(baker.post(&open).await.status, StatusCode::SEE_OTHER);
    assert_eq!(status(&pool, day).await, BakeDayStatus::Open);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn opening_an_unready_drop_shows_the_same_lines(pool: PgPool) {
    let app = app(pool.clone());
    let day = planned(&pool, None).await;
    let rye = product(&pool, "Rogge", false).await;
    on_range(&pool, day, rye, Some(5)).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let line = english_with("ready-allergens", &[("product", "Rogge")]);

    let refused = baker.htmx(&format!("{}/open", path(day))).await;
    assert_eq!(refused.status, StatusCode::OK);
    refused.shows(&english_with("ready-refused", &[("lines", &line)]));
    refused.shows(&format!("href=\"{}?klaar=1#klaar\"", path(day)));
    refused.shows(&english("ready-link-card"));
    baker
        .get(&format!("{}?klaar=1", path(day)))
        .await
        .shows(&line);

    let refused = baker.post(&format!("{}/open", path(day))).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    refused.shows(&english_with("ready-refused", &[("lines", &line)]));
    refused.shows(&line);
    assert_eq!(status(&pool, day).await, BakeDayStatus::Draft);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_card_is_only_on_planned_drops_that_sell_online(pool: PgPool) {
    let app = app(pool.clone());
    let bread = product(&pool, "Desem", true).await;
    let mut conn = pool.acquire().await.expect("conn");
    let clock = FakeClock::new(NOW.parse().expect("now"));
    let by = Actor::System("test");
    let open = planned(&pool, None).await;
    on_range(&pool, open, bread, Some(10)).await;
    days::open(&mut conn, &clock, open, by).await.expect("open");
    let closed = planned_on(&pool, 12).await;
    on_range(&pool, closed, bread, Some(10)).await;
    days::open(&mut conn, &clock, closed, by)
        .await
        .expect("open");
    days::close(&mut conn, &clock, closed, by)
        .await
        .expect("close");
    let cancelled = planned_on(&pool, 19).await;
    days::cancel(&mut conn, &clock, cancelled, "Ziek", by)
        .await
        .expect("cancel");
    let production = days::create(
        &mut conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, 26),
            location_id: PickupLocationId::new(1),
            online_ordering: false,
            charity_id: None,
        },
    )
    .await
    .expect("production-only")
    .id;
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    for day in [open, closed, cancelled, production] {
        let page = baker.get(&path(day)).await;
        assert_eq!(page.status, StatusCode::OK);
        page.lacks(&english("ready-title"));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_the_permission_there_is_no_open_action(pool: PgPool) {
    let app = app(pool.clone());
    let day = planned(&pool, None).await;
    let counter = client(&app, "Toonbank Tess", Role::Counter).await;
    let page = counter.get(&path(day)).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    page.lacks("data-dialog-open=\"day-open\"");
    let refused = counter.post(&format!("{}/open", path(day))).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(status(&pool, day).await, BakeDayStatus::Draft);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vandaag_names_a_drop_due_within_a_week_that_is_not_ready(pool: PgPool) {
    let app = app(pool.clone());
    let soon = planned(&pool, None).await;
    let later = planned_on(&pool, 19).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let home = baker.get("/staff").await;
    home.shows(&format!("href=\"{}#klaar\"", path(soon)));
    home.lacks(&format!("href=\"{}#klaar\"", path(later)));
    home.shows(&english("vandaag-not-ready-link"));
    sqlx::query("UPDATE bake_day SET opens_at='2026-12-01T09:00:00Z' WHERE id=$1")
        .bind(later.get())
        .execute(&pool)
        .await
        .unwrap();
    let missed = baker.get("/staff").await;
    missed.shows(&english("vandaag-missed"));
    missed.shows(&format!("href=\"{}#klaar\"", path(later)));

    let bread = product(&pool, "Desem", true).await;
    on_range(&pool, soon, bread, Some(10)).await;
    let home = baker.get("/staff").await;
    home.lacks(&format!("href=\"{}#klaar\"", path(soon)));

    let counter = client(&app, "Toonbank Tess", Role::Counter).await;
    sqlx::query("DELETE FROM bake_day_product")
        .execute(&pool)
        .await
        .expect("empty range");
    counter
        .get("/staff")
        .await
        .lacks(&english("vandaag-not-ready-link"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_inline_maximum_edit_brings_the_card_up_to_date(pool: PgPool) {
    let app = app(pool.clone());
    let day = planned(&pool, Some(charity(&pool).await)).await;
    let bread = product(&pool, "Desem", true).await;
    on_range(&pool, day, bread, Some(20)).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    baker.get(&path(day)).await.shows(&english("ready-fine"));
    page_has_the_card_in_the_swap(&baker.get(&path(day)).await);

    let edit = format!("{}/range/{}", path(day), bread.get());
    let reply = baker
        .htmx_form(&edit, &format!("max_qty_{}=0", bread.get()))
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    page_has_the_card_in_the_swap(&reply);
    reply.shows(&english_with("ready-zero-maximum", &[("product", "Desem")]));
    reply.lacks(&english("ready-fine"));
}

/// The range row's inline form swaps `#openen`, the card and the open action, too.
#[track_caller]
fn page_has_the_card_in_the_swap(reply: &Reply) {
    reply.shows("<div id=\"openen\">");
    reply.shows("hx-select-oob=\"#status, #openen\"");
}
