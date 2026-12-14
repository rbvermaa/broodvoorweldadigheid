//! Product prices and costing (F10, F16, F16a): ingredient prices, product cost and batch cost.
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
use axum::http::{Request, StatusCode};
use bakedays::{NewBakeDay, days};
use db::PgPool;
use domain::{
    BatchId, Clock, IngredientId, Money, PickupLocationId, ProductId, RecipeId, StaffUserId,
};
use i18n::Translator;
use jiff::civil::date;
use orders::audit::Actor;
use production::batches::{self, Actual};
use recipes::cost::UnitPrice;
use recipes::prices::{self, NewPrice};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput, RecipeKind,
    ingredients, recipes as store,
};
use server::AppState;
use server::config::Config;
use sqlx::PgConnection;
use support::signed_in_at;
use testkit::FakeClock;
use tower::ServiceExt;

const NOW: &str = "2026-12-06T10:00:00Z";
const BAKER: Actor = Actor::Staff(StaffUserId::new(1));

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
    Translator::english()
        .expect("English texts")
        .t(id, None)
        .expect("message")
}

struct Reply {
    status: StatusCode,
    location: String,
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
}

fn decode(html: &str) -> String {
    html.replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#38;", "&")
        .replace("&amp;", "&")
        .replace('\u{a0}', " ")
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
        let location = response
            .headers()
            .get(LOCATION)
            .map(|v| v.to_str().expect("ascii").to_owned())
            .unwrap_or_default();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body");
        Reply {
            status,
            location,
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

    /// As htmx sends it: the token in the header, `HX-Request` set.
    async fn htmx(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("hx-request", "true")
                .header("x-csrf-token", &self.token)
                .body(Body::from(body))
                .expect("request"),
        )
        .await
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

struct Kitchen {
    flour: IngredientId,
    water: IngredientId,
    recipe: RecipeId,
    bread: ProductId,
    batch: BatchId,
}

/// Bread from flour and water (100/80), 900 g a piece; one batch of 10 on Saturday
/// 5 December, 9 good. Flour costs €1.00 per kg from 1 December, water nothing.
async fn kitchen(pool: &PgPool) -> Kitchen {
    let mut conn = pool.acquire().await.expect("conn");
    let clock = FakeClock::new("2026-12-01T10:00:00Z".parse().expect("ts"));
    let mut ingredient = async |name: &str, role| {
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
    };
    let flour = ingredient("Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient("Water", IngredientRole::Water).await;
    let (recipe, version) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Desembrood".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    let line = |percent: u32, id| LineInput {
        pct: Pct::from_thousandths(percent * 1000),
        part: LinePart::Ingredient(id),
    };
    store::save_draft(
        &mut conn,
        version.id,
        &DraftInput {
            lines: vec![line(100, flour), line(80, water)],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("draft");
    let bread: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ('Desem wit', 650, 9, 800, 900, true) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("product");
    let bread = ProductId::new(bread);
    store::link_product(&mut conn, recipe.id, bread)
        .await
        .expect("link");
    for (id, cents) in [(flour, 100), (water, 0)] {
        prices::add(
            &mut conn,
            &clock,
            &NewPrice {
                ingredient_id: id,
                price: UnitPrice::per_kg(Money::from_cents(cents)),
                valid_from: date(2026, 12, 1),
                by: None,
            },
        )
        .await
        .expect("price");
    }
    let day = days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 5),
            location_id: PickupLocationId::new(1),
            online_ordering: false,
            charity_id: None,
        },
    )
    .await
    .expect("day")
    .id;
    let batch = batches::start_manual(&mut conn, day, bread, 10, BAKER, &clock)
        .await
        .expect("batch");
    batches::mark_mixed(&mut conn, batch, BAKER, &clock)
        .await
        .expect("mixed");
    batches::record_actuals(
        &mut conn,
        batch,
        &[Actual {
            product_id: bread,
            pieces: 10,
            waste: 1,
        }],
        BAKER,
        &clock,
    )
    .await
    .expect("actuals");
    Kitchen {
        flour,
        water,
        recipe: recipe.id,
        bread,
        batch,
    }
}

fn paths(k: &Kitchen) -> [String; 4] {
    [
        "/staff/costing".to_owned(),
        format!("/staff/costing/ingredients/{}", k.flour.get()),
        format!("/staff/costing/products/{}", k.bread.get()),
        format!("/staff/costing/batches/{}", k.batch.get()),
    ]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_sees_costs(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let price = format!("/staff/costing/ingredients/{}", k.flour.get());
    for (name, role) in [
        ("Bakker Bas", Role::Baker),
        ("Toonbank Tineke", Role::Counter),
    ] {
        let staff = client(&app, name, role).await;
        for path in paths(&k) {
            let reply = staff.get(&path).await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name} {path}");
            reply.shows(&english("staff-forbidden-text"));
        }
        let reply = staff
            .post(
                &format!("{price}/veld/price"),
                &[
                    ("price", "2"),
                    ("weight_g", "1000"),
                    ("valid_from", "2026-12-06"),
                ],
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{name}");
        let preview = staff
            .post(
                &format!("{price}/preview"),
                &[("price", "21,37"), ("weight_g", "25000")],
            )
            .await;
        assert_eq!(preview.status, StatusCode::FORBIDDEN, "{name}");
        assert!(!preview.text.contains("0.85"), "{name}");
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        prices::history(&mut conn, k.flour)
            .await
            .expect("history")
            .len(),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_price_needs_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/costing/ingredients/{}", k.flour.get());
    let reply = owner
        .post_raw(
            &format!("{path}/veld/price"),
            &[
                ("price", "2"),
                ("weight_g", "1000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    let preview = owner
        .post_raw(
            &format!("{path}/preview"),
            &[("price", "21,37"), ("weight_g", "25000")],
        )
        .await;
    assert_eq!(preview.status, StatusCode::FORBIDDEN);
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        prices::history(&mut conn, k.flour)
            .await
            .expect("history")
            .len(),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_adds_a_price_and_keeps_the_history(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/costing/ingredients/{}", k.flour.get());

    let page = owner.get(&path).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("value=\"2026-12-06\"");
    page.shows("€1.00");

    let refused = owner
        .post(
            &format!("{path}/veld/price"),
            &[
                ("price", "veel"),
                ("weight_g", "zak"),
                ("valid_from", "gisteren"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("costing-error-price"));
    refused.shows(&english("costing-error-weight"));
    refused.shows(&english("costing-error-valid-from"));

    let reply = owner
        .post(
            &format!("{path}/veld/price"),
            &[
                ("price", "1,25"),
                ("weight_g", "1000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text);
    assert_eq!(reply.location, path);
    let page = owner.get(&reply.location).await;
    page.shows("6 Dec 2026");
    page.shows("€1.25 per kg");
    page.shows("€0.00125");
    page.shows("1 Dec 2026");

    let overview = owner.get("/staff/costing").await;
    assert_eq!(overview.status, StatusCode::OK);
    overview.shows(&english("costing-title"));
    overview.shows("Desem wit");
    // 500 g of flour at €1.25 per piece.
    overview.shows("€0.63");
    overview.shows("261205-1");

    let missing = owner.get("/staff/costing/ingredients/999").await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

async fn price_rows(pool: &PgPool, ingredient: IngredientId) -> Vec<prices::Price> {
    let mut conn = pool.acquire().await.expect("conn");
    prices::history(&mut conn, ingredient)
        .await
        .expect("history")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_price_saves_as_you_go_and_only_appends(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/costing/ingredients/{}", k.flour.get());
    let save = format!("{path}/veld/price");
    let first = price_rows(&pool, k.flour).await;
    assert_eq!(first.len(), 1);

    let page = owner.get(&path).await;
    page.shows("<form class=\"autosave\" id=\"veld-price\"");
    page.shows(&format!("action=\"{save}\""));
    page.lacks("<button type=\"submit\" class=\"button button-primary\"");

    let half = owner
        .htmx(
            &save,
            &[
                ("price", "21,37"),
                ("weight_g", ""),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(half.status, StatusCode::NO_CONTENT, "nothing to save yet");
    assert!(half.text.is_empty(), "{}", half.text);
    assert_eq!(price_rows(&pool, k.flour).await, first);

    let wrong = owner
        .htmx(
            &save,
            &[
                ("price", "veel"),
                ("weight_g", "25000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("costing-error-price"));
    wrong.shows("<div class=\"toast toast-error\" id=\"toast-veld-price\" role=\"alert\">");
    let other = owner
        .htmx(&format!("{path}/veld/weight_g"), &[("weight_g", "1000")])
        .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert_eq!(price_rows(&pool, k.flour).await, first);

    let saved = owner
        .htmx(
            &save,
            &[
                ("price", "21,37"),
                ("weight_g", "25000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows("<form class=\"autosave\" id=\"veld-price\"");
    saved.shows("id=\"price\" name=\"price\" value=\"\"");
    saved.shows("id=\"prijzen\" hx-swap-oob=\"true\"");
    saved.shows("€21.37 per 25 kg");
    saved.lacks("toast");
    let after = price_rows(&pool, k.flour).await;
    assert_eq!(after.len(), 2);
    assert_eq!(after[1], first[0], "the old price is kept as it was");
    // Enter sends change and then submit: the same price twice is one row.
    let again = owner
        .htmx(
            &save,
            &[
                ("price", "21,37"),
                ("weight_g", "25000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.text);
    assert_eq!(price_rows(&pool, k.flour).await, after);

    // A correction the same day is a new row too; the newest one of a day counts.
    owner
        .htmx(
            &save,
            &[
                ("price", "20,00"),
                ("weight_g", "25000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    let corrected = price_rows(&pool, k.flour).await;
    assert_eq!(corrected.len(), 3);
    assert_eq!(&corrected[1..], &after[..]);
    assert_eq!(
        corrected[0].price,
        UnitPrice::new(Money::from_cents(2000), 25_000).expect("price")
    );
    let product = owner
        .get(&format!("/staff/costing/products/{}", k.bread.get()))
        .await;
    product.shows("€20.00 per 25 kg");
    product.shows(&english_with(
        "margin-history-price",
        &[
            ("ingredient", "Tarwebloem"),
            ("old", "€1.00"),
            ("new", "€0.80"),
        ],
    ));
    product.lacks("→ €0.85 per kg");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn product_and_batch_pages_show_cost_and_variance(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    let product = owner
        .get(&format!("/staff/costing/products/{}", k.bread.get()))
        .await;
    assert_eq!(product.status, StatusCode::OK);
    product.shows("Desembrood (version 1)");
    product.shows("500.0");
    product.shows("€0.50");

    let batch = owner
        .get(&format!("/staff/costing/batches/{}", k.batch.get()))
        .await;
    assert_eq!(batch.status, StatusCode::OK, "{}", batch.text);
    batch.shows("261205-1");
    // 5000 g flour: €5.00 for 9 good pieces.
    batch.shows("€5.00");
    batch.shows("€0.56");
    batch.shows(&english("costing-variance-yield"));
    // Standard for 9 good of 10: €4.50, so €0.50 yield.
    batch.shows("€4.50");

    for path in ["/staff/costing/products/999", "/staff/costing/batches/999"] {
        assert_eq!(
            owner.get(path).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_enters_what_a_sack_cost_and_its_weight(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/costing/ingredients/{}", k.flour.get());

    let page = owner.get(&path).await;
    page.shows(&format!(
        "hx-post=\"{path}/preview\" hx-sync=\"this:replace\""
    ));
    page.shows(&english("costing-conversion-empty"));
    // The price from before is per kilo.
    page.shows("€1.00 per kg");
    page.shows("€0.00100");

    let reply = owner
        .post(
            &format!("{path}/veld/price"),
            &[
                ("price", "21,37"),
                ("weight_g", "25000"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text);
    let mut conn = pool.acquire().await.expect("conn");
    let history = prices::history(&mut conn, k.flour).await.expect("history");
    assert_eq!(
        history[0].price,
        UnitPrice::new(Money::from_cents(2137), 25_000).expect("price")
    );
    drop(conn);

    let page = owner.get(&reply.location).await;
    page.shows("€21.37 per 25 kg");
    page.shows("€0.85");
    page.shows("€0.00085");

    // 500 g of flour a piece at €0.8548 a kilo: €0.4274.
    let overview = owner.get("/staff/costing").await;
    overview.shows("€21.37 per 25 kg");
    overview.shows("€0.43");
    let product = owner
        .get(&format!("/staff/costing/products/{}", k.bread.get()))
        .await;
    product.shows("€21.37 per 25 kg");
    product.shows("€0.4274");

    let reply = owner
        .post(
            &format!("{path}/veld/price"),
            &[
                ("price", "3,99"),
                ("weight_g", "750"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text);
    let page = owner.get(&reply.location).await;
    page.shows("€3.99 per 750 g");
    page.shows("€5.32");
    page.shows("€0.00532");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_price_and_weight_must_be_sensible(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/costing/ingredients/{}", k.flour.get());
    for (price, weight, error) in [
        ("", "1000", "costing-error-price"),
        ("-1", "1000", "costing-error-price"),
        ("100000,01", "1000", "costing-error-price"),
        ("1,234", "1000", "costing-error-price"),
        ("1", "", "costing-error-weight"),
        ("1", "0", "costing-error-weight"),
        ("1", "1000001", "costing-error-weight"),
        ("1", "2,5", "costing-error-weight"),
        ("1000", "1", "costing-error-per-kg-high"),
    ] {
        let reply = owner
            .post(
                &format!("{path}/veld/price"),
                &[
                    ("price", price),
                    ("weight_g", weight),
                    ("valid_from", "2026-12-06"),
                ],
            )
            .await;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{price} {weight}"
        );
        reply.shows(&english(error));
        reply.shows(&format!(
            "id=\"weight_g\" name=\"weight_g\" value=\"{weight}\""
        ));
    }
    for (price, weight) in [
        ("0", "1000"),
        ("100000", "1000000"),
        ("100", "1"),
        ("21,37", "25.000"),
    ] {
        let reply = owner
            .post(
                &format!("{path}/veld/price"),
                &[
                    ("price", price),
                    ("weight_g", weight),
                    ("valid_from", "2026-12-06"),
                ],
            )
            .await;
        assert_eq!(reply.status, StatusCode::SEE_OTHER, "{price} {weight}");
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        prices::history(&mut conn, k.flour)
            .await
            .expect("history")
            .len(),
        5
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_price_per_kilo_and_gram_show_while_typing(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let preview = format!("/staff/costing/ingredients/{}/preview", k.flour.get());

    for (price, weight, shown) in [
        (
            "21,37",
            "25000",
            "That’s €0.85 per kilo and €0.00085 per gram.",
        ),
        (
            "3,99",
            "750",
            "That’s €5.32 per kilo and €0.00532 per gram.",
        ),
        ("0", "1000", "That’s €0.00 per kilo and €0.00000 per gram."),
    ] {
        let reply = owner
            .post(&preview, &[("price", price), ("weight_g", weight)])
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{price} {weight}");
        reply.shows("id=\"omrekening\"");
        reply.shows(shown);
        assert!(
            !reply.text.contains(&english("form-has-errors")),
            "{price} {weight}"
        );
    }
    let half = owner
        .post(&preview, &[("price", "21,37"), ("weight_g", "")])
        .await;
    half.shows(&english("costing-conversion-empty"));
    let too_high = owner
        .post(&preview, &[("price", "1000"), ("weight_g", "1")])
        .await;
    too_high.shows(&english("costing-error-per-kg-high"));
    let bad_price = owner
        .post(&preview, &[("price", "veel"), ("weight_g", "25000")])
        .await;
    bad_price.shows(&english("costing-error-price"));

    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        prices::history(&mut conn, k.flour)
            .await
            .expect("history")
            .len(),
        1,
        "a preview saves nothing"
    );
    let missing = owner
        .post(
            "/staff/costing/ingredients/999/preview",
            &[("price", "1"), ("weight_g", "1000")],
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refused_weight_says_why_once(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/costing/ingredients/{}", k.flour.get());
    let reply = owner
        .post(
            &format!("{path}/veld/price"),
            &[
                ("price", "1000"),
                ("weight_g", "1"),
                ("valid_from", "2026-12-06"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        reply
            .text
            .matches(&english("costing-error-per-kg-high"))
            .count(),
        1
    );
    reply.shows(&english("costing-conversion-empty"));
    let mut conn = pool.acquire().await.expect("conn");
    let saved = prices::history(&mut conn, k.flour).await.expect("history");
    assert_eq!(saved[0].price, UnitPrice::per_kg(Money::from_cents(100)));
}

fn english_with(id: &str, args: &[(&str, &str)]) -> String {
    let mut fluent = i18n::FluentArgs::new();
    for (name, value) in args {
        fluent.set(*name, *value);
    }
    Translator::english()
        .expect("Dutch texts")
        .t(id, Some(&fluent))
        .expect("message")
}

impl Reply {
    #[track_caller]
    fn lacks(&self, text: &str) {
        assert!(!self.text.contains(text), "unexpected {text:?}");
    }

    /// The markup of the table row that mentions `needle`.
    #[track_caller]
    fn row(&self, needle: &str) -> &str {
        let at = self
            .text
            .find(needle)
            .unwrap_or_else(|| panic!("no {needle:?} in:\n{}", self.text));
        let start = self.text[..at].rfind("<tr").expect("row start");
        let end = at + self.text[at..].find("</tr>").expect("row end");
        &self.text[start..end]
    }
}

/// A product on the kitchen's recipe at `price` cents including 9% BTW; `None`: no recipe.
async fn priced(pool: &PgPool, k: &Kitchen, name: &str, price: i64, recipe: bool) -> ProductId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online, recipe_id)
         VALUES ($1, $2, 9, 800, 900, true, $3) RETURNING id",
    )
    .bind(name)
    .bind(price)
    .bind(recipe.then(|| k.recipe.get()))
    .fetch_one(pool)
    .await
    .expect("product");
    ProductId::new(id)
}

/// Desem wit (€ 6,50, cost € 0,50: 91,6%) is gezond; Dun brood (€ 0,70: 21,9%) dun;
/// Goedkoop (€ 0,50: -8,7%) negatief; Koekjes, without a recipe, onbekend.
async fn four_margins(pool: &PgPool, k: &Kitchen) {
    priced(pool, k, "Dun brood", 70, true).await;
    priced(pool, k, "Goedkoop", 50, true).await;
    priced(pool, k, "Koekjes", 300, false).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn product_tables_show_unit_cost_and_both_sale_prices(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let small = priced(&pool, &k, "Klein", 350, true).await;
    sqlx::query(
        "UPDATE product SET dough_g_per_piece = 450, unit_weight_g = 400,
         pay_what_you_want = true, min_price_cents = 100, max_price_cents = 800 WHERE id = $1",
    )
    .bind(small.get())
    .execute(&pool)
    .await
    .expect("small loaf with suggested price");
    let bag = priced(&pool, &k, "Broodzak", 400, false).await;
    sqlx::query("UPDATE product SET vat_rate = 21 WHERE id = $1")
        .bind(bag.get())
        .execute(&pool)
        .await
        .expect("bag");

    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    for path in ["/staff/products", "/staff/costing"] {
        let page = owner.get(path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        let headings = page.row(&english("costing-col-per-piece"));
        let missing = english("costing-why-no-recipe");
        for (name, cost, net, gross) in [
            ("Desem wit", "€0.50", "€5.96", "€6.50"),
            ("Klein", "€0.25", "€3.21", "€3.50"),
            ("Broodzak", missing.as_str(), "€3.31", "€4.00"),
        ] {
            let row = page.row(&format!(">{name}</a>"));
            for (heading, value) in [
                ("costing-col-per-piece", cost),
                ("margin-price-excl", net),
                ("costing-col-sale-price", gross),
            ] {
                let column = headings
                    .split("</th>")
                    .position(|cell| cell.contains(&english(heading)))
                    .expect(heading);
                let cell = row.split("</td>").nth(column).expect("price cell");
                assert!(cell.contains(value), "{path} {name} {heading}: {cell}");
            }
        }
    }

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = baker.get("/staff/products").await;
    list.shows(&english("margin-price-excl"));
    list.shows(&english("costing-col-sale-price"));
    list.lacks(&english("costing-col-per-piece"));
    let loaf = list.row(">Desem wit</a>");
    assert!(loaf.contains("€5.96") && loaf.contains("€6.50") && loaf.contains("9%"));
    assert!(!loaf.contains("€0.50"));
}

const HEALTHS: [(&str, &str, &str, &str); 4] = [
    (
        "Desem wit",
        "margin-health-healthy",
        "pill pill-ok",
        "table-edge-ok",
    ),
    (
        "Dun brood",
        "margin-health-thin",
        "pill pill-warn",
        "table-edge-warn",
    ),
    (
        "Goedkoop",
        "margin-health-negative",
        "pill pill-alert",
        "table-edge-alert",
    ),
    ("Koekjes", "margin-health-unknown", "class=\"pill", ""),
];

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn margins_show_as_a_pill_and_a_row_edge_per_health(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    four_margins(&pool, &k).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    for path in ["/staff/products", "/staff/costing"] {
        let page = owner.get(path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        page.shows(&english("margin-col-margin"));
        for (name, health, pill, edge) in HEALTHS {
            let row = page.row(&format!(">{name}</a>"));
            assert!(
                row.contains(&format!("{pill}\">{}</span>", english(health))),
                "{path} {name}: {row}"
            );
            for tone in ["table-edge-ok", "table-edge-warn", "table-edge-alert"] {
                assert_eq!(
                    row.contains(tone),
                    tone == edge,
                    "{path} {name} {tone}: {row}"
                );
            }
        }
        assert!(page.row(">Desem wit</a>").contains("91.6%"), "{path}");
        assert!(page.row(">Dun brood</a>").contains("21.9%"), "{path}");
        assert!(page.row(">Goedkoop</a>").contains("-8.7%"), "{path}");
    }

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = baker.get("/staff/products").await;
    assert_eq!(list.status, StatusCode::OK);
    assert!(!list.text.contains("pill-ok"), "the baker sees margins");
    assert!(!list.text.contains("91.6%"), "the baker sees margins");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_costing_overview_filters_on_margin_health(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    four_margins(&pool, &k).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let all = owner.get("/staff/costing").await;
    for (chip, n, href) in [
        ("margin-filter-all", "4", "/staff/costing#marges"),
        (
            "margin-filter-healthy",
            "1",
            "/staff/costing?marge=gezond#marges",
        ),
        ("margin-filter-thin", "1", "/staff/costing?marge=dun#marges"),
        (
            "margin-filter-negative",
            "1",
            "/staff/costing?marge=negatief#marges",
        ),
        (
            "margin-filter-unknown",
            "1",
            "/staff/costing?marge=onbekend#marges",
        ),
    ] {
        all.shows(&format!(
            "href=\"{href}\"{}>{}</a>",
            if chip == "margin-filter-all" {
                " aria-current=\"true\""
            } else {
                ""
            },
            english_with(chip, &[("n", n)])
        ));
    }
    let thin = owner.get("/staff/costing?marge=dun").await;
    assert_eq!(thin.status, StatusCode::OK);
    thin.shows(&format!(
        "href=\"/staff/costing?marge=dun#marges\" aria-current=\"true\">{}</a>",
        english_with("margin-filter-thin", &[("n", "1")])
    ));
    thin.shows(">Dun brood</a>");
    for other in ["Desem wit", "Goedkoop", "Koekjes"] {
        assert!(
            !thin.text.contains(&format!(">{other}</a>")),
            "{other} in the thin list"
        );
    }
    let unknown = owner.get("/staff/costing?marge=raar").await;
    assert_eq!(unknown.status, StatusCode::OK);
    for name in ["Desem wit", "Dun brood", "Goedkoop", "Koekjes"] {
        unknown.shows(&format!(">{name}</a>"));
    }
    unknown.shows(&format!(
        "href=\"/staff/costing#marges\" aria-current=\"true\">{}</a>",
        english_with("margin-filter-all", &[("n", "4")])
    ));

    // A filter lists only active products, as the Vandaag tile counts them.
    sqlx::query("UPDATE product SET active = false WHERE name_nl = 'Goedkoop'")
        .execute(&pool)
        .await
        .expect("inactive");
    let all = owner.get("/staff/costing").await;
    all.shows(">Goedkoop</a>");
    all.shows(&english_with("margin-filter-negative", &[("n", "0")]));
    let negative = owner.get("/staff/costing?marge=negatief").await;
    negative.lacks(">Goedkoop</a>");
    negative.shows(&english("margin-filter-empty"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_product_cost_page_shows_margin_and_breakdown_that_adds_up(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    // Water at €0.37/kg: 400 g is 14.8 ct, so 64.8 ct a piece, shown as €0.65; split by
    // largest remainder as €0.50 + €0.15.
    prices::add(
        &mut conn,
        app.clock.as_ref(),
        &NewPrice {
            ingredient_id: k.water,
            price: UnitPrice::per_kg(Money::from_cents(37)),
            valid_from: date(2026, 12, 6),
            by: None,
        },
    )
    .await
    .expect("price");
    drop(conn);
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner
        .get(&format!("/staff/costing/products/{}", k.bread.get()))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&format!(
        "pill pill-ok\">{}</span>",
        english("margin-health-healthy")
    ));
    // €6.50 incl. 9% BTW is €5.96 excl.; minus €0.65 is €5.31, 89.1%.
    page.shows("€5.96");
    page.shows("€5.31");
    page.shows("89.1%");
    page.shows(&english_with("margin-threshold-note", &[("pct", "40")]));
    for (group, amount) in [
        ("margin-group-flour", "€0.50"),
        ("margin-group-water", "€0.15"),
    ] {
        page.shows(&english_with(
            "margin-breakdown-part",
            &[("group", &english(group)), ("amount", amount)],
        ));
    }
    page.shows(&english("costing-total"));
    page.shows("€0.65");
    page.lacks("chart-stack-starter");
    page.shows("class=\"chart-stack-flour\"");
    page.shows("class=\"chart-stack-water\"");
}

enum Switch {
    Recorded,
    /// As before switches were recorded: only the current version changes.
    Unrecorded,
}

/// Version 2 with more water, 450 g flour a piece, frozen and in use from 4 December.
async fn version_two(conn: &mut PgConnection, k: &Kitchen, switch: Switch) {
    let v1 = store::get(conn, k.recipe)
        .await
        .expect("recipe")
        .current_version_id
        .expect("v1");
    let v2 = store::new_version(conn, k.recipe).await.expect("v2");
    let line = |percent: u32, id| LineInput {
        pct: Pct::from_thousandths(percent * 1000),
        part: LinePart::Ingredient(id),
    };
    store::save_draft(
        conn,
        v2.id,
        &DraftInput {
            lines: vec![line(100, k.flour), line(100, k.water)],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("draft");
    let on_the_1st = FakeClock::new("2026-12-01T09:00:00Z".parse().expect("ts"));
    store::freeze(conn, k.recipe, v1, &on_the_1st)
        .await
        .expect("freeze v1");
    let on_the_4th = FakeClock::new("2026-12-04T09:00:00Z".parse().expect("ts"));
    store::freeze(conn, k.recipe, v2.id, &on_the_4th)
        .await
        .expect("freeze");
    match switch {
        Switch::Recorded => {
            store::set_current(conn, &on_the_4th, k.recipe, v2.id, StaffUserId::new(1))
                .await
                .expect("current");
        }
        Switch::Unrecorded => {
            sqlx::query("UPDATE recipe SET current_version_id = $2 WHERE id = $1")
                .bind(k.recipe.get())
                .bind(v2.id.get())
                .execute(conn)
                .await
                .expect("current");
        }
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_product_cost_page_lists_price_and_version_changes_newest_first(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let path = format!("/staff/costing/products/{}", k.bread.get());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    let first = owner.get(&path).await;
    // The day the cost first became known: no difference.
    let row = first.row("1 Dec 2026");
    assert!(row.contains("Tarwebloem"), "{row}");
    assert!(row.contains(&english("margin-history-unknown")), "{row}");
    assert!(row.contains("€0.50"), "{row}");
    first.lacks(&english("margin-history-approximate"));

    let mut conn = pool.acquire().await.expect("conn");
    prices::add(
        &mut conn,
        app.clock.as_ref(),
        &NewPrice {
            ingredient_id: k.flour,
            price: UnitPrice::per_kg(Money::from_cents(120)),
            valid_from: date(2026, 12, 2),
            by: None,
        },
    )
    .await
    .expect("price");
    version_two(&mut conn, &k, Switch::Recorded).await;
    drop(conn);

    let page = owner.get(&path).await;
    page.shows(&english("margin-history-heading"));
    let price = page.row("2 Dec 2026");
    assert!(
        price.contains(&english_with(
            "margin-history-price",
            &[
                ("ingredient", "Tarwebloem"),
                ("old", "€1.00"),
                ("new", "€1.20")
            ],
        )),
        "{price}"
    );
    assert!(
        price.contains("€0.50") && price.contains("€0.60"),
        "{price}"
    );
    assert!(
        price.contains(&english_with("margin-history-up", &[("amount", "€0.10")])),
        "{price}"
    );
    let version = page.row("4 Dec 2026");
    assert!(
        version.contains(&english_with("margin-history-version", &[("n", "2")])),
        "{version}"
    );
    // 450 g flour at €1.20 is €0.54.
    assert!(version.contains("€0.54"), "{version}");
    assert!(
        version.contains(&english_with("margin-history-down", &[("amount", "€0.06")])),
        "{version}"
    );
    let newest = page.text.find("4 Dec 2026").expect("version");
    let older = page.text.find("2 Dec 2026").expect("price");
    let oldest = page.text.find("1 Dec 2026").expect("first");
    assert!(newest < older && older < oldest, "newest first");
    page.lacks(&english("margin-history-approximate"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_version_switch_from_before_recording_carries_the_approximate_note(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    version_two(&mut conn, &k, Switch::Unrecorded).await;
    drop(conn);
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner
        .get(&format!("/staff/costing/products/{}", k.bread.get()))
        .await;
    let version = page.row("4 Dec 2026");
    assert!(
        version.contains(&english_with("margin-history-version", &[("n", "2")])),
        "{version}"
    );
    page.shows(&english("margin-history-approximate"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_product_without_history_shows_the_empty_state(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let koekjes = priced(&pool, &k, "Koekjes", 300, false).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner
        .get(&format!("/staff/costing/products/{}", koekjes.get()))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("margin-history-empty"));
    page.shows(&format!(
        "class=\"pill\">{}</span>",
        english("margin-health-unknown")
    ));
    page.lacks("chart-stack-flour");
    page.lacks(&english("margin-breakdown-none"));
    page.lacks(&english("margin-breakdown-title"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_threshold_moves_a_product_between_healthy_and_thin(pool: PgPool) {
    let app = app(pool.clone());
    kitchen(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let settings = owner.get("/staff/settings").await;
    settings.shows("name=\"margin_threshold\"");
    settings.shows("value=\"40\"");
    let pill = |health: &str, tone: &str| format!("pill pill-{tone}\">{}</span>", english(health));

    let saved = owner
        .post(
            "/staff/settings/veld/margin_threshold",
            &[("margin_threshold", "95")],
        )
        .await;
    assert_eq!(saved.status, StatusCode::SEE_OTHER, "{}", saved.text);
    assert_eq!(saved.location, "/staff/settings");
    let costing = owner.get("/staff/costing").await;
    assert!(
        costing
            .row(">Desem wit</a>")
            .contains(&pill("margin-health-thin", "warn")),
        "95%"
    );
    owner.get("/staff/settings").await.shows("value=\"95\"");

    let typed = owner
        .htmx(
            "/staff/settings/veld/margin_threshold",
            &[("margin_threshold", " 91 ")],
        )
        .await;
    assert_eq!(typed.status, StatusCode::OK, "{}", typed.text);
    typed.shows("<form class=\"autosave\" id=\"veld-margin_threshold\"");
    typed.shows("value=\"91\"");
    let costing = owner.get("/staff/costing").await;
    assert!(
        costing
            .row(">Desem wit</a>")
            .contains(&pill("margin-health-healthy", "ok")),
        "91%"
    );

    for wrong in ["101", "-1", "veel", ""] {
        let refused = owner
            .post(
                "/staff/settings/veld/margin_threshold",
                &[("margin_threshold", wrong)],
            )
            .await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{wrong:?}"
        );
        refused.shows(&english("settings-margin-error"));
    }
    let toast = owner
        .htmx(
            "/staff/settings/veld/margin_threshold",
            &[("margin_threshold", "101")],
        )
        .await;
    assert_eq!(toast.status, StatusCode::UNPROCESSABLE_ENTITY);
    toast.shows("value=\"101\"");
    toast.shows(
        "<div class=\"toast toast-error\" id=\"toast-veld-margin_threshold\" role=\"alert\">",
    );
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        catalog::company::margin_threshold(&mut conn)
            .await
            .expect("threshold")
            .percent(),
        91
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_sets_the_threshold_and_needs_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let refused = baker
        .post(
            "/staff/settings/veld/margin_threshold",
            &[("margin_threshold", "10")],
        )
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let forged = owner
        .post_raw(
            "/staff/settings/veld/margin_threshold",
            &[("margin_threshold", "10")],
        )
        .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        catalog::company::margin_threshold(&mut conn)
            .await
            .expect("threshold")
            .percent(),
        40
    );
}
