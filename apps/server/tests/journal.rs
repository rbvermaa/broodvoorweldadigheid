//! The logboek screens (F26, ADR 0058).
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
use bakedays::{BakeDayProduct, NewBakeDay, days, range};
use db::PgPool;
use domain::{BakeDayId, BatchId, Clock, IngredientId, PickupLocationId, ProductId, StaffUserId};
use i18n::{FluentArgs, Translator};
use jiff::Timestamp;
use jiff::civil::{Date, date};
use orders::audit::Actor;
use production::batches;
use production::journal::{self, EntryInput};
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
        Translator::english().expect("English texts"),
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

struct Staffer<'a> {
    id: StaffUserId,
    client: Client<'a>,
}

async fn client<'a>(app: &'a App, name: &str, role: Role) -> Staffer<'a> {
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
    Staffer {
        id: user.id,
        client: Client { app, cookie, token },
    }
}

fn ts(at: &str) -> Timestamp {
    at.parse().expect("timestamp")
}

/// A note by `by` on `day`, written at `at`.
async fn note(pool: &PgPool, by: StaffUserId, day: Date, at: &str, text: &str) -> i64 {
    let clock = FakeClock::new(ts(at));
    let mut conn = pool.acquire().await.expect("conn");
    journal::add(
        &mut conn,
        &clock,
        by,
        &EntryInput {
            day,
            note: text.to_owned(),
            kitchen_temp_tenths_c: None,
            humidity_pct: None,
        },
    )
    .await
    .expect("note")
    .id
    .get()
}

async fn entries(pool: &PgPool, day: Date) -> Vec<journal::Entry> {
    let mut conn = pool.acquire().await.expect("conn");
    journal::entries(&mut conn, day).await.expect("entries")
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

/// Saturday 28 November 2026, an online Bread Drop with one bread from a 100/75/2 recipe.
async fn bakery(pool: &PgPool) -> Bakery {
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
            date: date(2026, 11, 28),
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
    Bakery { day, bread }
}

async fn batch(pool: &PgPool, b: &Bakery, pieces: u32, at: &str) -> BatchId {
    let clock = FakeClock::new(ts(at));
    let mut conn = pool.acquire().await.expect("conn");
    batches::start_manual(&mut conn, b.day, b.bread, pieces, SYSTEM, &clock)
        .await
        .expect("batch")
}

async fn mixed(pool: &PgPool, id: BatchId, at: &str) {
    let clock = FakeClock::new(ts(at));
    let mut conn = pool.acquire().await.expect("conn");
    batches::mark_mixed(&mut conn, id, SYSTEM, &clock)
        .await
        .expect("mixed");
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

/// A paid order of a named customer on the Bread Drop.
async fn order(pool: &PgPool, b: &Bakery, name: &str, email: &str) {
    let mut conn = pool.acquire().await.expect("conn");
    let slot = days::list_slots(&mut conn, b.day).await.expect("slots")[0].id;
    sqlx::query("INSERT INTO order_number (year, last) VALUES (2026, 1)")
        .execute(&mut *conn)
        .await
        .expect("number");
    let customer: i64 = sqlx::query_scalar(
        "INSERT INTO customer (email, name, created_at) VALUES ($1, $2, now()) RETURNING id",
    )
    .bind(email)
    .bind(name)
    .fetch_one(&mut *conn)
    .await
    .expect("customer");
    let id: i64 = sqlx::query_scalar(
        r#"INSERT INTO "order" (number_year, number_seq, customer_id, customer_name, bake_day_id,
            pickup_slot_id, channel, payment_mode, status, total_cents, paid_at, created_at)
        VALUES (2026, 1, $1, $2, $3, $4, 'web', 'online', 'paid', 900,
            '2026-12-01T08:30:00Z', '2026-12-01T08:00:00Z')
        RETURNING id"#,
    )
    .bind(customer)
    .bind(name)
    .bind(b.day.get())
    .bind(slot.get())
    .fetch_one(&mut *conn)
    .await
    .expect("order");
    sqlx::query(
        "INSERT INTO order_line (order_id, product_id, qty, unit_price_cents, vat_rate)
         VALUES ($1, $2, 2, 450, 9)",
    )
    .bind(id)
    .bind(b.bread.get())
    .execute(&mut *conn)
    .await
    .expect("line");
}

/// The position of `text` on the page; fails when it is not there.
#[track_caller]
fn at(reply: &Reply, text: &str) -> usize {
    reply
        .text
        .find(text)
        .unwrap_or_else(|| panic!("expected {text:?} in:\n{}", reply.text))
}

fn month(n: i64, year: &str) -> String {
    english_with(
        "logboek-month",
        &[("month", &english_count("month", n)), ("year", year)],
    )
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn months_are_listed_newest_first_and_page_to_older_ones(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    for (day, text) in [
        (date(2026, 12, 1), "December"),
        (date(2026, 11, 14), "Deeg plakte\nmeer bloem"),
        (date(2026, 11, 14), "Tweede notitie"),
        (date(2026, 10, 3), "Oktober"),
        (date(2026, 9, 9), "September"),
        (date(2026, 8, 20), "Augustus"),
    ] {
        note(&pool, baker.id, day, "2026-12-01T08:00:00Z", text).await;
    }
    {
        let mut conn = pool.acquire().await.expect("conn");
        let clock = FakeClock::new(ts("2026-11-14T15:00:00Z"));
        let id = journal::entries(&mut conn, date(2026, 11, 14))
            .await
            .expect("entries")[1]
            .id;
        journal::edit(
            &mut conn,
            &clock,
            baker.id,
            id,
            &EntryInput {
                day: date(2026, 11, 14),
                note: "Tweede notitie".to_owned(),
                kitchen_temp_tenths_c: Some(215),
                humidity_pct: Some(64),
            },
        )
        .await
        .expect("edit");
    }

    let first = baker.client.get("/staff/logboek").await;
    assert_eq!(first.status, StatusCode::OK);
    let december = at(&first, &month(12, "2026"));
    let november = at(&first, &month(11, "2026"));
    let october = at(&first, &month(10, "2026"));
    assert!(december < november && november < october);
    first.lacks(&month(9, "2026"));
    first.shows("href=\"/staff/logboek/2026-11-14\"");
    first.shows(&english_count("logboek-day-notes", 2));
    first.shows("Deeg plakte");
    first.lacks("meer bloem");
    first.shows(&english_with(
        "vandaag-note-temp-value",
        &[("temp", "21.5")],
    ));
    first.shows(&english_with(
        "vandaag-note-humidity-value",
        &[("humidity", "64")],
    ));
    first.shows(&format!(
        "href=\"/staff/logboek?voor=2026-10-01\">{}",
        english("logboek-older")
    ));
    first.shows("href=\"/staff/logboek/2026-12-01\"");

    let older = baker.client.get("/staff/logboek?voor=2026-10-01").await;
    assert_eq!(older.status, StatusCode::OK);
    assert!(at(&older, &month(9, "2026")) < at(&older, &month(8, "2026")));
    older.lacks(&month(10, "2026"));
    older.lacks(&english("logboek-older"));
    older.shows(&english("logboek-newest"));

    assert_eq!(
        baker
            .client
            .get("/staff/logboek?voor=gisteren")
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_empty_logboek_says_what_will_come(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker.client.get("/staff/logboek").await;
    reply.shows(&english("logboek-empty-title"));
    reply.lacks(&english("logboek-older"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_day_merges_activity_and_notes_in_time_order_with_links(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let b = bakery(&pool).await;
    let started = batch(&pool, &b, 12, "2026-11-28T05:00:00Z").await;
    note(
        &pool,
        baker.id,
        date(2026, 11, 28),
        "2026-11-28T06:00:00Z",
        "Koude keuken",
    )
    .await;
    mixed(&pool, started, "2026-11-28T07:00:00Z").await;

    let reply = baker.client.get("/staff/logboek/2026-11-28").await;
    assert_eq!(reply.status, StatusCode::OK);
    let code = {
        let mut conn = pool.acquire().await.expect("conn");
        batches::get(&mut conn, started)
            .await
            .expect("batch")
            .code
            .to_string()
    };
    let start_text = english_with(
        "logboek-event-batch-started",
        &[
            ("code", &code),
            ("recipe", "Desembrood"),
            (
                "pieces",
                &english_with("logboek-pieces", &[("n", "12"), ("product", "Desem wit")]),
            ),
        ],
    );
    let mixed_text = english_with(
        "logboek-event-batch-mixed",
        &[("code", &code), ("recipe", "Desembrood")],
    );
    let link = format!(
        "href=\"/staff/bake-days/{}/batches/{}\"",
        b.day.get(),
        started.get()
    );
    assert!(at(&reply, &start_text) < at(&reply, "Koude keuken"));
    assert!(at(&reply, "Koude keuken") < at(&reply, &mixed_text));
    reply.shows(&format!("{link}>{start_text}"));
    reply.shows(&format!("{link}>{mixed_text}"));
    reply.shows("06:00");
    reply.shows("07:00");
    reply.shows("08:00");
    reply.shows("href=\"/staff/recipes/1/versions/1\">Desembrood version 1 frozen");
    reply.shows(&english_count("logboek-day-events", 3));
    reply.shows("href=\"/staff/logboek/2026-11-27\"");
    reply.shows("href=\"/staff/logboek/2026-11-29\"");
    reply.shows(&format!(
        "href=\"/staff/logboek/2026-12-01\">{}",
        english("logboek-today")
    ));
    reply.shows(&english("vandaag-note-hint"));

    let today = baker.client.get("/staff/logboek/2026-12-01").await;
    today.shows(&format!("pill-ok\">{}", english("logboek-today")));
    today.shows("href=\"/staff/logboek/2026-11-30\"");
    today.lacks(&english("logboek-next-day"));

    let yesterday = baker.client.get("/staff/logboek/2026-11-30").await;
    yesterday.shows(&english("logboek-yesterday"));
    yesterday.shows(&english("logboek-day-quiet"));
    yesterday.shows(&format!(
        "href=\"/staff/logboek/2026-12-01\"><span>{}",
        english("logboek-next-day")
    ));

    for bad in [
        "2026-13-01",
        "morgen",
        "2026-1-5",
        "9999-12-31",
        "-009999-01-01",
    ] {
        let reply = baker.client.get(&format!("/staff/logboek/{bad}")).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{bad}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn scheduled_drop_lines_are_marked_as_planned(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let b = bakery(&pool).await;
    sqlx::query(
        "UPDATE bake_day SET status = 'closed', opens_at = '2026-11-23T08:00:00Z',
            cutoff_at = '2026-11-26T19:00:00Z' WHERE id = $1",
    )
    .bind(b.day.get())
    .execute(&pool)
    .await
    .expect("closed");
    let drop_date = Translator::english()
        .expect("en")
        .short_date(date(2026, 11, 28));
    let link = format!("href=\"/staff/bake-days/{}\"", b.day.get());

    for (path, id) in [
        ("/staff/logboek/2026-11-23", "logboek-event-drop-opened"),
        ("/staff/logboek/2026-11-26", "logboek-event-drop-closed"),
    ] {
        let reply = baker.client.get(path).await;
        let text = english_with(id, &[("date", &drop_date)]);
        reply.shows(&format!("{link}>{text}</a> "));
        let line = &reply.text[at(&reply, &text)..];
        let line = &line[..line.find("</li>").expect("line end")];
        assert!(line.contains(&english("logboek-scheduled")), "{line}");
    }
    let unplanned = baker.client.get("/staff/logboek/2026-11-28").await;
    unplanned.lacks(&english("logboek-scheduled"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_is_added_to_the_day_of_the_page(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .client
        .post(
            "/staff/logboek/2026-11-28",
            &[
                ("note", " Oven 2 liep heet "),
                ("temp", "24.5"),
                ("humidity", "70"),
            ],
        )
        .await;
    reply.redirects_to("/staff/logboek/2026-11-28?opgeslagen=1");
    let saved = entries(&pool, date(2026, 11, 28)).await;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].note, "Oven 2 liep heet");
    assert_eq!(saved[0].kitchen_temp_tenths_c, Some(245));
    assert_eq!(saved[0].humidity_pct, Some(70));

    let page = baker
        .client
        .get("/staff/logboek/2026-11-28?opgeslagen=1")
        .await;
    page.shows(&english("saved"));
    page.shows("Oven 2 liep heet");
    page.shows("Bakker Bas");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_needs_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .client
        .post_raw("/staff/logboek/2026-11-28", &[("note", "Zonder token")])
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(entries(&pool, date(2026, 11, 28)).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_wrong_note_comes_back_with_the_input_and_the_reason(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .client
        .post(
            "/staff/logboek/2026-11-28",
            &[
                ("note", "Deeg plakt"),
                ("temp", "warm"),
                ("humidity", "101"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    reply.shows(">Deeg plakt</textarea>");
    reply.shows("value=\"warm\"");
    reply.shows(&english("vandaag-note-temp-invalid"));
    reply.shows(&english("vandaag-note-humidity-invalid"));
    assert!(entries(&pool, date(2026, 11, 28)).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_for_a_day_still_to_come_is_refused(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.client.get("/staff/logboek/2026-12-02").await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("logboek-day-future"));
    page.lacks("<textarea");
    page.lacks(&english("logboek-next-day"));

    let reply = baker
        .client
        .post("/staff/logboek/2026-12-02", &[("note", "Morgen")])
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    reply.shows(&english("logboek-future-refused"));
    assert!(entries(&pool, date(2026, 12, 2)).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_author_edits_a_note(pool: PgPool) {
    let app = app(pool.clone());
    let anna = client(&app, "Bakker Anna", Role::Baker).await;
    let bas = client(&app, "Bakker Bas", Role::Baker).await;
    let id = note(
        &pool,
        anna.id,
        date(2026, 11, 30),
        "2026-11-30T07:00:00Z",
        "Desem traag",
    )
    .await;
    let edit_link = format!("href=\"/staff/logboek/2026-11-30?bewerk={id}#notitie-{id}\"");

    let own = anna.client.get("/staff/logboek/2026-11-30").await;
    own.shows(&edit_link);
    let others = bas.client.get("/staff/logboek/2026-11-30").await;
    others.shows("Desem traag");
    others.lacks(&edit_link);
    let peek = bas
        .client
        .get(&format!("/staff/logboek/2026-11-30?bewerk={id}"))
        .await;
    peek.lacks(&format!("action=\"/staff/logboek/notities/{id}\""));

    let form = anna
        .client
        .get(&format!("/staff/logboek/2026-11-30?bewerk={id}"))
        .await;
    form.shows(&format!("action=\"/staff/logboek/notities/{id}\""));
    form.shows(">Desem traag</textarea>");
    form.lacks("action=\"/staff/logboek/2026-11-30\"");

    let path = format!("/staff/logboek/notities/{id}");
    let refused = bas.client.post(&path, &[("note", "Overschreven")]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    let wrong = anna
        .client
        .post(&path, &[("note", ""), ("temp", "99")])
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows("value=\"99\"");
    wrong.shows(&english("vandaag-note-temp-invalid"));
    assert_eq!(
        entries(&pool, date(2026, 11, 30)).await[0].note,
        "Desem traag"
    );

    let saved = anna
        .client
        .post(
            &path,
            &[("note", "Desem traag, 2 uur extra"), ("temp", "19")],
        )
        .await;
    saved.redirects_to(&format!(
        "/staff/logboek/2026-11-30?opgeslagen=1#notitie-{id}"
    ));
    let stored = &entries(&pool, date(2026, 11, 30)).await[0];
    assert_eq!(stored.note, "Desem traag, 2 uur extra");
    assert_eq!(stored.kitchen_temp_tenths_c, Some(190));
    assert_eq!(stored.day, date(2026, 11, 30));
    let page = bas.client.get("/staff/logboek/2026-11-30").await;
    page.shows("Desem traag, 2 uur extra");
    page.shows(&english("logboek-note-edited"));

    assert_eq!(
        anna.client
            .post("/staff/logboek/notities/999999", &[("note", "x")])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_note_author_named_by_an_address_shows_as_a_staff_member(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "eigenaar@example.org", Role::Owner).await;
    note(
        &pool,
        owner.id,
        date(2026, 12, 1),
        "2026-12-01T06:00:00Z",
        "Oven op 250",
    )
    .await;
    let unnamed = english("logboek-unnamed-staff");

    let home = owner.client.get("/staff").await;
    home.shows("Oven op 250");
    home.shows(&english_with(
        "vandaag-note-byline",
        &[("name", &unnamed), ("time", "07:00")],
    ));
    home.lacks(&english_with(
        "vandaag-note-byline",
        &[("name", "eigenaar@example.org"), ("time", "07:00")],
    ));
    let day = owner.client.get("/staff/logboek/2026-12-01").await;
    day.shows("Oven op 250");
    day.shows(&unnamed);
    day.lacks("eigenaar@example.org");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_removed_author_is_shown_without_a_name(pool: PgPool) {
    let app = app(pool.clone());
    let bas = client(&app, "Bakker Bas", Role::Baker).await;
    let gone = client(&app, "Oud Bakker Olaf", Role::Baker).await;
    note(
        &pool,
        gone.id,
        date(2026, 11, 30),
        "2026-11-30T07:00:00Z",
        "Nieuwe oven",
    )
    .await;
    auth::staff::deactivate(&pool, gone.id)
        .await
        .expect("deactivate");

    let page = bas.client.get("/staff/logboek/2026-11-30").await;
    page.shows("Nieuwe oven");
    page.shows(&english("vandaag-note-removed-author"));
    page.lacks("Olaf");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_staff_cannot_open_the_logboek_or_see_it_in_the_menu(pool: PgPool) {
    let app = app(pool.clone());
    let counter = client(&app, "Balie Bea", Role::Counter).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let id = note(
        &pool,
        baker.id,
        date(2026, 11, 30),
        "2026-11-30T07:00:00Z",
        "Geheim",
    )
    .await;
    let menu = "href=\"/staff/logboek\" title=";

    for path in ["/staff/logboek", "/staff/logboek/2026-11-30"] {
        assert_eq!(
            counter.client.get(path).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    for (path, fields) in [
        ("/staff/logboek/2026-11-30".to_owned(), [("note", "Balie")]),
        (format!("/staff/logboek/notities/{id}"), [("note", "Balie")]),
    ] {
        let reply = counter.client.post(&path, &fields).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(entries(&pool, date(2026, 11, 30)).await.len(), 1);
    counter.client.get("/staff").await.lacks(menu);
    baker.client.get("/staff").await.shows(menu);
    owner.client.get("/staff").await.shows(menu);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_logboek_shows_no_customer_data(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let b = bakery(&pool).await;
    order(&pool, &b, "Klant Kees Klaassen", "kees@example.org").await;
    batch(&pool, &b, 2, "2026-11-28T05:00:00Z").await;
    note(
        &pool,
        baker.id,
        date(2026, 11, 28),
        "2026-11-28T06:00:00Z",
        "Rustig",
    )
    .await;

    for path in ["/staff/logboek", "/staff/logboek/2026-11-28"] {
        let reply = baker.client.get(path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        reply.lacks("Klaassen");
        reply.lacks("kees@example.org");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vandaag_and_the_batch_page_link_to_the_logboek(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let b = bakery(&pool).await;
    let id = batch(&pool, &b, 2, "2026-11-28T05:00:00Z").await;
    let entry = note(
        &pool,
        baker.id,
        date(2026, 12, 1),
        "2026-12-01T06:00:00Z",
        "Rustig",
    )
    .await;

    let home = baker.client.get("/staff").await;
    home.shows(&format!(
        "href=\"/staff/logboek/2026-12-01\">{}",
        english("vandaag-notes-title")
    ));
    home.shows(&format!(
        "href=\"/staff/logboek/2026-12-01#notitie-{entry}\""
    ));

    let page = baker
        .client
        .get(&format!(
            "/staff/bake-days/{}/batches/{}",
            b.day.get(),
            id.get()
        ))
        .await;
    page.shows(&format!(
        "href=\"/staff/logboek/2026-11-28\">{}",
        english("logboek-batch-link")
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_roles_that_see_costs_see_the_price_in_a_price_line(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let flour = ingredient(&pool, "Tarwebloem", IngredientRole::Flour).await;
    sqlx::query(
        "INSERT INTO ingredient_price
            (ingredient_id, price_per_kg_cents, price_cents, weight_g, valid_from, created_at)
         VALUES ($1, 92, 2300, 25000, '2026-11-30', '2026-11-30T12:00:00Z')",
    )
    .bind(flour.get())
    .execute(&pool)
    .await
    .expect("price");
    let date = Translator::english()
        .expect("en")
        .short_date(date(2026, 11, 30));
    let hidden = english_with(
        "logboek-event-ingredient-price-changed",
        &[("ingredient", "Tarwebloem"), ("date", &date)],
    );

    let seen = owner.client.get("/staff/logboek/2026-11-30").await;
    seen.shows("New price for Tarwebloem: ");
    seen.shows("€23.00 per 25 kg");
    let kept = baker.client.get("/staff/logboek/2026-11-30").await;
    kept.shows(&format!(
        "href=\"/staff/ingredients/{}\">{hidden}<",
        flour.get()
    ));
    kept.lacks("23.00");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_older_page_without_months_is_not_called_empty(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    note(
        &pool,
        baker.id,
        date(2026, 11, 30),
        "2026-11-30T07:00:00Z",
        "Iets",
    )
    .await;
    let old = baker.client.get("/staff/logboek?voor=2000-01-01").await;
    assert_eq!(old.status, StatusCode::OK);
    old.lacks(&english("logboek-empty-title"));
    old.shows(&english("logboek-newest"));
    let blank = baker.client.get("/staff/logboek?voor=").await;
    assert_eq!(blank.status, StatusCode::OK);
    blank.shows("Iets");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn drop_lines_made_by_a_job_are_marked_automatic(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let b = bakery(&pool).await;
    sqlx::query(
        "UPDATE bake_day SET status = 'closed', opens_at = '2026-11-23T08:00:00Z',
            cutoff_at = '2026-11-26T19:00:00Z' WHERE id = $1",
    )
    .bind(b.day.get())
    .execute(&pool)
    .await
    .expect("closed");
    sqlx::query(
        "INSERT INTO audit_log (entity, entity_id, action, after, actor, at) VALUES
            ('bake_day', $1, 'opened', '{}', 'staff:1', '2026-11-23T08:00:00Z'),
            ('bake_day', $1, 'closed', '{}', 'system:deadline', '2026-11-26T19:00:00Z')",
    )
    .bind(b.day.get())
    .execute(&pool)
    .await
    .expect("audit");
    let drop_date = Translator::english()
        .expect("en")
        .short_date(date(2026, 11, 28));

    let line_of = |reply: &Reply, id: &str| {
        let text = english_with(id, &[("date", &drop_date)]);
        let line = &reply.text[at(reply, &text)..];
        line[..line.find("</li>").expect("line end")].to_owned()
    };
    let closed = line_of(
        &baker.client.get("/staff/logboek/2026-11-26").await,
        "logboek-event-drop-closed",
    );
    assert!(closed.contains(&english("logboek-automatic")), "{closed}");
    assert!(!closed.contains(&english("logboek-scheduled")), "{closed}");
    let opened = line_of(
        &baker.client.get("/staff/logboek/2026-11-23").await,
        "logboek-event-drop-opened",
    );
    assert!(!opened.contains(&english("logboek-automatic")), "{opened}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sign_ins_and_swaps_read_as_lines(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let mut conn = pool.acquire().await.expect("conn");
    for (method, at) in [
        ("email-link", "2026-11-28T06:00:00Z"),
        ("passkey", "2026-11-28T07:00:00Z"),
    ] {
        orders::audit::record(
            &mut conn,
            &orders::audit::Entry {
                entity: "staff_user",
                entity_id: baker.id.get(),
                action: "signed_in",
                before: None,
                after: Some(serde_json::json!({ "method": method })),
                actor: Actor::Staff(baker.id),
                at: ts(at),
            },
        )
        .await
        .expect("sign-in");
    }
    let (recipe, version) = recipes::recipes::create(
        &mut conn,
        &RecipeInput {
            name: "Landbrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    orders::audit::record(
        &mut conn,
        &orders::audit::Entry {
            entity: "recipe",
            entity_id: recipe.id.get(),
            action: "line_swapped",
            before: Some(serde_json::json!({
                "part": {"ingredient_id": 1, "name": "Roggebloem"},
            })),
            after: Some(serde_json::json!({
                "version_id": version.id.get(),
                "version": 1,
                "position": 1,
                "part": {"version_id": 9, "name": "Desem", "version": 2},
            })),
            actor: Actor::Staff(baker.id),
            at: ts("2026-11-28T08:00:00Z"),
        },
    )
    .await
    .expect("swap");

    let reply = baker.client.get("/staff/logboek/2026-11-28").await;
    assert_eq!(reply.status, StatusCode::OK);
    for method in ["email-link", "passkey"] {
        let text = english_with(
            "logboek-event-staff-signed-in",
            &[("staff", "Bakker Bas"), ("method", method)],
        );
        reply.shows(&format!("<p class=\"log-event\">{text}</p>"));
    }
    let swapped = english_with(
        "logboek-event-recipe-line-swapped",
        &[
            ("recipe", "Landbrood"),
            ("version", "1"),
            ("from", "Roggebloem"),
            (
                "to",
                &english_with(
                    "logboek-swapped-sub",
                    &[("name", "Desem"), ("version", "2")],
                ),
            ),
        ],
    );
    reply.shows(&format!(
        "href=\"/staff/recipes/{}/versions/{}\">{swapped}</a>",
        recipe.id.get(),
        version.id.get()
    ));
    reply.shows(&english_count("logboek-day-events", 3));
}
