//! Vandaag, the back-office home (F25).
#![forbid(unsafe_code)]

mod support;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

use auth::{NewStaff, Role};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION};
use axum::http::{HeaderMap, Request, StatusCode};
use bakedays::{BakeDayProduct, ExtraInput, NewBakeDay, Purpose, days, extras, range};
use db::PgPool;
use domain::{BakeDayId, BatchId, Clock, IngredientId, PickupLocationId, ProductId};
use i18n::{FluentArgs, Translator};
use jiff::civil::date;
use orders::Orders;
use orders::audit::Actor;
use production::batches::{self, Actual};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput, RecipeKind,
    ingredients, recipes as store,
};
use server::AppState;
use server::config::Config;
use support::signed_in_at;
use testkit::FakeClock;
use tower::ServiceExt;

/// Tuesday 1 December 2026, 11:00 in the bakery.
const NOW: &str = "2026-12-01T10:00:00Z";
const SYSTEM: Actor = Actor::System("test");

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
        Translator::english().expect("Dutch texts"),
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

fn english_count(id: &str, n: i64) -> String {
    let mut fluent = FluentArgs::new();
    fluent.set("n", n);
    Translator::english()
        .expect("English texts")
        .t(id, Some(&fluent))
        .expect("message")
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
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

    #[track_caller]
    fn redirects_to(&self, location: &str) {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.text);
        let got = self
            .headers
            .get(LOCATION)
            .map(|v| v.to_str().expect("ascii"))
            .unwrap_or_default();
        assert_eq!(got, location);
    }

    /// The markup of one tile, from its opening tag to its end.
    #[track_caller]
    fn tile(&self, id: &str) -> &str {
        let start = self
            .text
            .find(&format!("id=\"tile-{id}\""))
            .unwrap_or_else(|| panic!("no tile {id} in:\n{}", self.text));
        let start = self.text[..start].rfind('<').expect("tag");
        let end = start + self.text[start..].find("</a>").expect("tile end");
        &self.text[start..end]
    }

    fn has_tile(&self, id: &str) -> bool {
        self.text.contains(&format!("id=\"tile-{id}\""))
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

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".to_owned(),
            other => format!("%{other:02X}"),
        })
        .collect()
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
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body");
        Reply {
            status,
            headers,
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

    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let mut all: Vec<(&str, &str)> = vec![("_csrf", &self.token)];
        all.extend_from_slice(fields);
        self.post_raw(path, &all).await
    }

    async fn post_raw(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body))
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

struct Bakery {
    day: BakeDayId,
    bread: ProductId,
}

async fn ingredient(pool: &PgPool, name: &str, role: IngredientRole) -> IngredientId {
    let mut conn = pool.acquire().await.expect("conn");
    ingredients::create(
        &mut conn,
        &IngredientInput {
            name: name.to_owned(),
            label_name: String::new(),
            role,
            hydration: None,
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        },
    )
    .await
    .expect("ingredient")
    .id
}

/// Saturday 5 December 2026 (bestel-deadline Thursday 20:00) with 25 extra breads from a
/// 100/75/2 recipe without prices.
async fn bakery(pool: &PgPool, clock: &FakeClock) -> Bakery {
    let flour = ingredient(pool, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(pool, "Water", IngredientRole::Water).await;
    let salt = ingredient(pool, "Zeezout", IngredientRole::Other).await;
    let mut conn = pool.acquire().await.expect("conn");
    let (recipe, version) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Desembrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    let line = |pct: u32, id| LineInput {
        pct: Pct::from_thousandths(pct * 1000),
        part: LinePart::Ingredient(id),
    };
    store::save_draft(
        &mut conn,
        version.id,
        &DraftInput {
            lines: vec![line(100, flour), line(75, water), line(2, salt)],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("draft");
    let bread = product(pool, "Desem wit").await;
    store::link_product(&mut conn, recipe.id, bread)
        .await
        .expect("link");
    let day = days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 5),
            location_id: PickupLocationId::new(1),
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .expect("day")
    .id;
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: None,
        },
    )
    .await
    .expect("range");
    extras::add(
        &mut conn,
        day,
        bread,
        &ExtraInput {
            qty: 25,
            purpose: Purpose::Freezer,
            note: None,
        },
        &Orders::new(clock),
    )
    .await
    .expect("extra");
    Bakery { day, bread }
}

async fn product(pool: &PgPool, name: &str) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ($1, 450, 9, 800, 900, true) RETURNING id",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("product");
    ProductId::new(id)
}

/// An order of `qty` pieces with this status; on account when `on_account`.
async fn order(pool: &PgPool, b: &Bakery, qty: i32, status: &str, on_account: bool) {
    let mut conn = pool.acquire().await.expect("conn");
    let slot = days::list_slots(&mut conn, b.day).await.expect("slots")[0].id;
    let customer: i64 = sqlx::query_scalar(
        "INSERT INTO customer (email, name, created_at)
         VALUES ('klant-' || gen_random_uuid() || '@example.org', 'Klant', now()) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("customer");
    let seq: i32 = sqlx::query_scalar(
        "INSERT INTO order_number (year, last) VALUES (2026, 1)
         ON CONFLICT (year) DO UPDATE SET last = order_number.last + 1 RETURNING last",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("number");
    let id: i64 = sqlx::query_scalar(
        r#"INSERT INTO "order" (number_year, number_seq, customer_id, customer_name, bake_day_id,
            pickup_slot_id, channel, payment_mode, status, total_cents, hold_expires_at,
            paid_at, created_at)
        VALUES (2026, $1, $2, 'Klant', $3, $4, 'web', $5, $6, $7,
            CASE WHEN $6 = 'pending_payment' THEN now() + interval '1 hour' END,
            CASE WHEN $6 = 'paid' THEN now() END, now())
        RETURNING id"#,
    )
    .bind(seq)
    .bind(customer)
    .bind(b.day.get())
    .bind(slot.get())
    .bind(if on_account { "on_account" } else { "online" })
    .bind(status)
    .bind(i64::from(qty) * 450)
    .fetch_one(&mut *conn)
    .await
    .expect("order");
    sqlx::query(
        "INSERT INTO order_line (order_id, product_id, qty, unit_price_cents, vat_rate)
         VALUES ($1, $2, $3, 450, 9)",
    )
    .bind(id)
    .bind(b.bread.get())
    .bind(qty)
    .execute(&mut *conn)
    .await
    .expect("line");
}

async fn batch(pool: &PgPool, b: &Bakery, pieces: u32, clock: &FakeClock) -> BatchId {
    let mut conn = pool.acquire().await.expect("conn");
    batches::start_manual(&mut conn, b.day, b.bread, pieces, SYSTEM, clock)
        .await
        .expect("batch")
}

async fn bake(pool: &PgPool, b: &Bakery, id: BatchId, pieces: u32, waste: u32, clock: &FakeClock) {
    let mut conn = pool.acquire().await.expect("conn");
    batches::mark_mixed(&mut conn, id, SYSTEM, clock)
        .await
        .expect("mixed");
    batches::record_actuals(
        &mut conn,
        id,
        &[Actual {
            product_id: b.bread,
            pieces,
            waste,
        }],
        SYSTEM,
        clock,
    )
    .await
    .expect("actuals");
}

const TILES: [&str; 6] = [
    "allergens",
    "labels",
    "costing",
    "margin",
    "deadline",
    "invoices",
];

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn tiles_with_nothing_to_do_are_dimmed_but_still_link(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let unknown = owner.get("/staff").await;
    unknown.shows(&english_count("vandaag-attention", 2));
    assert!(!unknown.tile("operations").contains("tile-empty"));
    fresh_backup(&pool).await;
    let home = owner.get("/staff").await;
    assert_eq!(home.status, StatusCode::OK);
    home.shows(&format!(
        "{} · {}",
        Translator::english()
            .expect("English texts")
            .short_date(date(2026, 12, 1)),
        english_count("vandaag-attention", 1)
    ));
    home.shows(&english("kitchen-may-contain-unapproved"));
    for (id, href) in [
        ("allergens", "/staff/products"),
        ("labels", "/staff/bake-days"),
        ("costing", "/staff/costing"),
        ("deadline", "/staff/bake-days"),
        ("invoices", "/staff/business-accounts"),
        ("operations", "/staff/operations"),
        ("margin", "/staff/costing?marge=dun#marges"),
    ] {
        let tile = home.tile(id);
        assert!(tile.contains("tile-empty"), "{id} not dimmed: {tile}");
        assert!(tile.contains(&format!("href=\"{href}\"")), "{id}: {tile}");
    }
    home.shows(&english("vandaag-deadline-none"));
    home.shows(&english("vandaag-drop-none"));
}

async fn fresh_backup(pool: &PgPool) {
    sqlx::query("UPDATE company SET last_backup_at = $1::text::timestamptz")
        .bind(NOW)
        .execute(pool)
        .await
        .expect("backup");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn tiles_count_what_needs_attention_and_link_to_it(pool: PgPool) {
    fresh_backup(&pool).await;
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    product(&pool, "Koekjes").await;
    batch(&pool, &b, 10, &app.clock).await;
    order(&pool, &b, 2, "confirmed", true).await;
    order(&pool, &b, 1, "picked_up", true).await;
    order(&pool, &b, 4, "confirmed", false).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let home = owner.get("/staff").await;
    let day = b.day.get();

    let allergens = home.tile("allergens");
    assert!(!allergens.contains("tile-empty"), "{allergens}");
    assert!(allergens.contains(">2<"), "{allergens}");
    assert!(allergens.contains(&english_count("vandaag-allergens-text", 2)));

    let labels = home.tile("labels");
    assert!(labels.contains(">1<"), "{labels}");
    assert!(labels.contains(&format!("href=\"/staff/bake-days/{day}/batches\"")));

    let costing = home.tile("costing");
    assert!(costing.contains(">2<"), "{costing}");
    assert!(costing.contains(&english_with(
        "vandaag-costing-text",
        &[("recipe", "1"), ("cost", "1")]
    )));

    let deadline = home.tile("deadline");
    assert!(!deadline.contains("tile-empty"), "{deadline}");
    assert!(
        deadline.contains(&english_with(
            "vandaag-countdown-days",
            &[("days", "2"), ("hours", "9")]
        )),
        "{deadline}"
    );
    assert!(deadline.contains(&format!("href=\"/staff/bake-days/{day}\"")));
    assert!(deadline.contains("Thu 3 Dec at 20:00"), "{deadline}");
    assert!(deadline.contains("Sat 5 Dec"), "{deadline}");

    let invoices = home.tile("invoices");
    assert!(invoices.contains(">2<"), "{invoices}");
    assert!(invoices.contains("13.50"), "{invoices}");

    // Kitchen list 1, products 2, costing 2, invoices 2, and the planned Bread Drop that
    // cannot open yet 1; the label is blocked by the kitchen list alone, so it is not
    // counted twice.
    assert!(home.tile("operations").contains(">2<"));
    home.shows(&english_count("vandaag-attention", 10));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_deadline_counts_down_in_hours_and_minutes_on_the_last_day(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    app.clock.set("2026-12-03T16:35:00Z".parse().expect("now"));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let tile = baker.get("/staff").await;
    assert!(tile.tile("deadline").contains(&english_with(
        "vandaag-countdown-hours",
        &[("hours", "2"), ("minutes", "25")]
    )));
    app.clock.set("2026-12-03T18:50:00Z".parse().expect("now"));
    let late = baker.get("/staff").await;
    assert!(late.tile("deadline").contains(&english_with(
        "vandaag-countdown-minutes",
        &[("minutes", "10")]
    )));
    app.clock.set("2026-12-03T19:00:00Z".parse().expect("now"));
    let past = baker.get("/staff").await;
    assert!(past.tile("deadline").contains("tile-empty"));
    past.shows(&format!("/staff/bake-days/{}/production", b.day.get()));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn overlapping_drops_have_independent_actions_on_today_f25(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let mut conn = pool.acquire().await.expect("connection");
    let other = days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 2),
            location_id: PickupLocationId::new(1),
            online_ordering: false,
            charity_id: None,
        },
    )
    .await
    .expect("tomorrow's bake");
    drop(conn);
    let baker = client(&app, "Baker", Role::Baker).await;
    let home = baker.get("/staff").await;
    home.shows(&format!("/staff/bake-days/{}/ingredients", other.id.get()));
    home.shows(&format!("/staff/bake-days/{}/batches", other.id.get()));
    home.shows(&format!("id=\"stage-{}\"", b.day.get()));
    let counter = client(&app, "Counter", Role::Counter).await;
    counter.get("/staff").await.lacks("id=\"today-stages\"");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn today_shows_pickups_from_yesterdays_bake(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    order(&pool, &b, 10, "paid", false).await;
    sqlx::query("UPDATE pickup_slot SET starts_at = starts_at + interval '1 day', ends_at = ends_at + interval '1 day'")
        .execute(&pool).await.expect("move to Sunday");
    app.clock.set("2026-12-06T09:00:00Z".parse().expect("now"));
    let counter = client(&app, "Counter", Role::Counter).await;
    let today = counter.get("/staff").await;
    today.shows("href=\"/staff/pickups?date=2026-12-06\"");
    today.shows("0 of 1 picked up");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn rejected_loaves_use_up_extras_before_orders_are_short(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    order(&pool, &b, 10, "paid", false).await;
    let first = batch(&pool, &b, 6, &app.clock).await;
    let second = batch(&pool, &b, 4, &app.clock).await;
    bake(&pool, &b, first, 6, 0, &app.clock).await;
    let split = baker.get("/staff").await;
    split.lacks("Short for orders");
    split.shows("Short for extras by 25");
    bake(&pool, &b, second, 4, 1, &app.clock).await;
    let short = baker.get("/staff").await;
    short.shows("10 baked · 1 rejected · 9 usable");
    short.shows("Short for orders by 1");
    short.shows("Short for extras by 25");
    let replacement = batch(&pool, &b, 1, &app.clock).await;
    let covered = baker.get("/staff").await;
    covered.lacks("Short for orders");
    bake(&pool, &b, replacement, 1, 0, &app.clock).await;
    baker
        .get("/staff")
        .await
        .shows("11 baked · 1 rejected · 10 usable");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_drop_shows_ordered_in_a_batch_and_baked_per_product(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    order(&pool, &b, 3, "confirmed", true).await;
    order(&pool, &b, 2, "paid", false).await;
    order(&pool, &b, 4, "pending_payment", false).await;
    let baked = batch(&pool, &b, 10, &app.clock).await;
    bake(&pool, &b, baked, 9, 1, &app.clock).await;
    batch(&pool, &b, 12, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let home = baker.get("/staff").await;
    home.shows(&english_with(
        "vandaag-drop-heading",
        &[("date", "Sat 5 Dec")],
    ));
    home.shows("Desem wit");
    // To bake: 5 ordered (paid, confirmed) + 25 extra; 8 usable, 12 still in a batch.
    home.shows("9 baked · 1 rejected · 8 usable");
    home.shows(&english_with(
        "vandaag-progress-summary",
        &[("made", "8"), ("target", "30")],
    ));
    home.shows(&english_with(
        "vandaag-progress-detail",
        &[("ordered", "5"), ("extras", "25"), ("busy", "12")],
    ));
    home.shows(&english_with(
        "vandaag-progress-described",
        &[("made", "8"), ("target", "30"), ("busy", "12")],
    ));
    home.shows(r#"class="progress-made" x="0" y="0" width="27""#);
    home.shows(r#"class="progress-busy" x="27" y="0" width="40""#);
    let day = b.day.get();
    for rest in ["production", "batches", "pickup-list"] {
        home.shows(&format!("href=\"/staff/bake-days/{day}/{rest}\""));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_role_sees_only_its_tiles(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let day = b.day.get();
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Balie Bo", Role::Counter).await;

    let home = owner.get("/staff").await;
    for id in TILES {
        assert!(home.has_tile(id), "owner misses {id}");
    }
    home.shows(&english("vandaag-note-title"));

    let home = baker.get("/staff").await;
    for (id, shown) in [
        ("allergens", true),
        ("labels", true),
        ("costing", false),
        ("margin", false),
        ("deadline", true),
        ("invoices", false),
    ] {
        assert_eq!(home.has_tile(id), shown, "baker {id}");
    }
    home.shows(&english("vandaag-note-title"));

    let home = counter.get("/staff").await;
    assert_eq!(home.status, StatusCode::OK);
    for id in TILES {
        assert!(!home.has_tile(id), "counter sees {id}");
    }
    home.lacks(&english("vandaag-note-title"));
    home.lacks(&format!("/staff/bake-days/{day}/production"));
    home.lacks(&format!("/staff/bake-days/{day}/batches"));
    home.shows(&format!("href=\"/staff/bake-days/{day}/pickup-list\""));
    home.shows(&english("kitchen-may-contain-unapproved"));
    home.shows(&english_count("vandaag-attention", 1));
    let refused = counter
        .post("/staff/vandaag/notitie", &[("note", "Oven 2 lekt")])
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(entries(&pool, date(2026, 12, 1)).await.is_empty());
}

async fn entries(pool: &PgPool, day: jiff::civil::Date) -> Vec<production::journal::Entry> {
    let mut conn = pool.acquire().await.expect("conn");
    production::journal::entries(&mut conn, day)
        .await
        .expect("entries")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_quick_note_goes_into_todays_logboek(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .post(
            "/staff/vandaag/notitie",
            &[
                ("note", " Deeg liep snel "),
                ("temp", "23,5"),
                ("humidity", "61"),
            ],
        )
        .await;
    reply.redirects_to("/staff?opgeslagen=1");
    let saved = entries(&pool, date(2026, 12, 1)).await;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].note, "Deeg liep snel");
    assert_eq!(saved[0].kitchen_temp_tenths_c, Some(235));
    assert_eq!(saved[0].humidity_pct, Some(61));

    let home = baker.get("/staff?opgeslagen=1").await;
    home.shows(&english("saved"));
    home.shows("Deeg liep snel");
    home.shows(&english_with(
        "vandaag-note-temp-value",
        &[("temp", "23.5")],
    ));
    home.shows(&english_with(
        "vandaag-note-humidity-value",
        &[("humidity", "61")],
    ));
    home.shows(&english_with(
        "vandaag-note-byline",
        &[("name", "Bakker Bas"), ("time", "11:00")],
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_quick_note_takes_the_bakery_date_around_the_clock_change(pool: PgPool) {
    let app = app(pool.clone());
    // 00:30 summer time on Sunday 25 October, the night the clocks go back; in UTC it is
    // still the 24th.
    app.clock.set("2026-10-24T22:30:00Z".parse().expect("now"));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    baker
        .post("/staff/vandaag/notitie", &[("note", "Nachtdienst")])
        .await
        .redirects_to("/staff?opgeslagen=1");
    // 02:30 winter time, after the change.
    app.clock.set("2026-10-25T01:30:00Z".parse().expect("now"));
    baker
        .post("/staff/vandaag/notitie", &[("temp", "19")])
        .await
        .redirects_to("/staff?opgeslagen=1");
    assert!(entries(&pool, date(2026, 10, 24)).await.is_empty());
    let day = entries(&pool, date(2026, 10, 25)).await;
    assert_eq!(day.len(), 2);
    assert_eq!(day[1].kitchen_temp_tenths_c, Some(190));
    let home = baker.get("/staff").await;
    home.shows("Nachtdienst");
    home.shows(&english_with(
        "vandaag-note-byline",
        &[("name", "Bakker Bas"), ("time", "00:30")],
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_wrong_quick_note_is_refused_with_the_reason(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let empty = baker
        .post("/staff/vandaag/notitie", &[("note", "  ")])
        .await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    empty.shows(&english("vandaag-note-empty"));
    let wrong = baker
        .post(
            "/staff/vandaag/notitie",
            &[("note", "Warm"), ("temp", "51"), ("humidity", "abc")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("vandaag-note-temp-invalid"));
    wrong.shows(&english("vandaag-note-humidity-invalid"));
    wrong.shows(">Warm</textarea>");
    let long = "x".repeat(2001);
    let too_long = baker
        .post("/staff/vandaag/notitie", &[("note", &long)])
        .await;
    assert_eq!(too_long.status, StatusCode::UNPROCESSABLE_ENTITY);
    too_long.shows(&english("vandaag-note-too-long"));
    assert!(entries(&pool, date(2026, 12, 1)).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_quick_note_needs_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .post_raw("/staff/vandaag/notitie", &[("note", "Zonder token")])
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(entries(&pool, date(2026, 12, 1)).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_change_their_own_name(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "eigenaar@example.org", Role::Owner).await;
    owner.get("/staff").await.shows(&format!(
        "href=\"/staff/name\">{}",
        english("staff-name-link")
    ));
    let page = owner.get("/staff/name").await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("staff-name-title"));
    page.shows("id=\"name\" name=\"name\" value=\"\"");

    let refused = owner
        .post("/staff/name", &[("name", "rob@example.org")])
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("staff-name-error"));
    refused.shows("value=\"rob@example.org\"");

    owner
        .post("/staff/name", &[("name", " Rob ")])
        .await
        .redirects_to("/staff/name?opgeslagen=1");
    owner
        .get("/staff/name?opgeslagen=1")
        .await
        .shows("id=\"name\" name=\"name\" value=\"Rob\"");
    owner.get("/staff").await.shows("<strong>Rob</strong>");

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    counter
        .post("/staff/name", &[("name", "Tineke")])
        .await
        .redirects_to("/staff/name?opgeslagen=1");
    counter.get("/staff").await.shows("<strong>Tineke</strong>");
    owner.get("/staff").await.shows("<strong>Rob</strong>");
}

async fn price(pool: &PgPool, name: &str, cents: i64, from: jiff::civil::Date) {
    let id: i64 = sqlx::query_scalar("SELECT id FROM ingredient WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("ingredient");
    let mut conn = pool.acquire().await.expect("conn");
    recipes::prices::add(
        &mut conn,
        &FakeClock::new(NOW.parse().expect("now")),
        &recipes::prices::NewPrice {
            ingredient_id: IngredientId::new(id),
            price: recipes::cost::UnitPrice::per_kg(domain::Money::from_cents(cents)),
            valid_from: from,
            by: None,
        },
    )
    .await
    .expect("price");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_margin_tile_counts_negative_and_thin_products(pool: PgPool) {
    fresh_backup(&pool).await;
    let app = app(pool.clone());
    bakery(&pool, &app.clock).await;
    // 900 g of a 100/75/2 dough is 508 g flour: € 0,51 at € 1,00/kg against € 4,13
    // excluding BTW, 87,7%.
    for (name, cents) in [("Tarwebloem", 100), ("Water", 0), ("Zeezout", 0)] {
        price(&pool, name, cents, date(2026, 12, 1)).await;
    }
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let home = owner.get("/staff").await;
    let tile = home.tile("margin");
    assert!(tile.contains("tile-empty"), "{tile}");
    assert!(tile.contains(">0<"), "{tile}");
    // The kitchen list, the product's allergens and the Bread Drop that cannot open yet.
    let before = english_count("vandaag-attention", 3);
    home.shows(&before);

    let mut conn = pool.acquire().await.expect("conn");
    catalog::company::set_margin_threshold(
        &mut conn,
        catalog::company::MarginThreshold::new(90).expect("90"),
    )
    .await
    .expect("threshold");
    drop(conn);
    let home = owner.get("/staff").await;
    let tile = home.tile("margin");
    assert!(!tile.contains("tile-empty"), "{tile}");
    assert!(tile.contains(">1<"), "{tile}");
    assert!(
        tile.contains(&english_with(
            "vandaag-margin-text",
            &[("negative", "0"), ("thin", "1")]
        )),
        "{tile}"
    );
    assert!(
        tile.contains("href=\"/staff/costing?marge=dun#marges\""),
        "{tile}"
    );
    home.shows(&before);

    // € 10,00/kg: € 5,08 a piece, more than the price.
    price(&pool, "Tarwebloem", 1000, date(2026, 12, 1)).await;
    let home = owner.get("/staff").await;
    let tile = home.tile("margin");
    assert!(tile.contains(">1<"), "{tile}");
    assert!(
        tile.contains(&english_with(
            "vandaag-margin-text",
            &[("negative", "1"), ("thin", "0")]
        )),
        "{tile}"
    );
    assert!(
        tile.contains("href=\"/staff/costing?marge=negatief#marges\""),
        "{tile}"
    );
    home.shows(&english_count("vandaag-attention", 4));

    sqlx::query("UPDATE product SET active = false")
        .execute(&pool)
        .await
        .expect("inactive");
    let home = owner.get("/staff").await;
    assert!(
        home.tile("margin").contains("tile-empty"),
        "inactive counted"
    );
}
