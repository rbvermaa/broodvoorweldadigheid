//! The back office screens: products and allergen approval (F10), pickup locations
//! (F4a), charities (F4g), bake days (F1, F3, F4c), extra production (F7a), and the
//! production (F7) and pickup (F8) lists, and the ingredient needs (F15).
#![forbid(unsafe_code)]

mod support;

use db::audit::Actor;
use std::net::SocketAddr;
use std::sync::Arc;

use auth::{NewStaff, Role, StaffUser};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION};
use axum::http::{HeaderMap, Request, StatusCode};
use bakedays::{
    BakeDayProduct, BakeDayStatus, ExtraInput, NewBakeDay, Purpose, Schedule, days, extras, range,
};
use catalog::{AllergenInfo, CharityInput, ProductInput, charities, products};
use db::PgPool;
use domain::{Allergen, BakeDayId, CharityId, Clock, Money, PickupLocationId, ProductId, VatRate};
use i18n::{FluentArgs, Translator};
use jiff::Timestamp;
use jiff::civil::date;
use server::AppState;
use server::config::Config;
use support::signed_in_at;
use testkit::{FakeClock, FakePaymentProvider};
use tower::ServiceExt;

/// Tuesday 24 November 2026, 11:00 in Frederiksoord.
const NOW: &str = "2026-11-24T10:00:00Z";
const DE_PROEF: PickupLocationId = PickupLocationId::new(1);

fn ts(s: &str) -> Timestamp {
    s.parse().expect("timestamp")
}

struct App {
    router: Router,
    pool: PgPool,
    clock: Arc<FakeClock>,
    mollie: Arc<FakePaymentProvider>,
}

fn app(pool: PgPool) -> App {
    app_with_contact(pool, None)
}

/// The bakery's contact address is `contact` (`BAKERY_CONTACT_EMAIL`).
fn app_with_contact(pool: PgPool, contact: Option<&str>) -> App {
    let contact = contact.map(str::to_owned);
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "BAKERY_CONTACT_EMAIL" => contact.clone(),
        _ => None,
    })
    .expect("config");
    let clock = Arc::new(FakeClock::new(ts(NOW)));
    let mollie = Arc::new(FakePaymentProvider::new());
    let state = AppState::new(
        pool.clone(),
        Translator::dutch().expect("Dutch texts"),
        config,
    )
    .with_clock(clock.clone())
    .with_payments(mollie.clone());
    App {
        router: server::router(state),
        pool,
        clock,
        mollie,
    }
}

fn english(id: &str) -> String {
    Translator::english()
        .expect("English texts")
        .t(id, None)
        .expect("message")
}

fn english_with(id: &str, args: &[(&str, &str)]) -> String {
    let mut fluent = FluentArgs::new();
    for (name, value) in args {
        fluent.set(*name, *value);
    }
    Translator::english()
        .expect("English texts")
        .t(id, Some(&fluent))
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

fn english_money(cents: i64) -> String {
    i18n::Locale::English.money(cents)
}

fn dutch(id: &str) -> String {
    Translator::dutch()
        .expect("Dutch texts")
        .t(id, None)
        .expect("message")
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    /// The body with HTML entities decoded, so Dutch texts compare as written.
    text: String,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map(|value| value.to_str().expect("ascii"))
            .unwrap_or_default()
    }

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
        assert_eq!(self.header(LOCATION.as_str()), location);
    }

    /// After an object's own form: a 303 to `list` with `key=<id>` (ADR 0052). Returns the id.
    #[track_caller]
    fn back_to_list(&self, list: &str, key: &str) -> i64 {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.text);
        let location = self.header(LOCATION.as_str());
        location
            .strip_prefix(&format!("{list}?{key}="))
            .and_then(|id| id.parse().ok())
            .unwrap_or_else(|| panic!("expected {list}?{key}=<id>, got {location}"))
    }

    /// After a Nieuw form: a 303 to the new object's page under `list` (ADR 0056).
    #[track_caller]
    fn opens_new(&self, list: &str) -> i64 {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.text);
        let location = self.header(LOCATION.as_str());
        location
            .strip_prefix(&format!("{list}/"))
            .and_then(|rest| rest.strip_suffix("?nieuw=1"))
            .and_then(|id| id.parse().ok())
            .unwrap_or_else(|| panic!("expected {list}/<id>?nieuw=1, got {location}"))
    }

    /// The path of the object a create form added, from the list it went back to.
    #[track_caller]
    fn added_path(&self, list: &str) -> String {
        format!("{list}/{}", self.back_to_list(list, "toegevoegd"))
    }

    /// The list names the saved row in its live region and highlights the row linking to `href`.
    #[track_caller]
    fn names_saved_row(&self, message: &str, href: &str) {
        self.shows("<div id=\"status\" role=\"status\"><p class=\"saved\">");
        self.shows(message);
        let row = self
            .text
            .split("<tr class=\"table-row-saved\">")
            .nth(1)
            .and_then(|rest| rest.split("</tr>").next())
            .unwrap_or_else(|| panic!("no highlighted row in:\n{}", self.text));
        assert!(row.contains(&format!("href=\"{href}\"")), "{row}");
        assert_eq!(self.text.matches("table-row-saved").count(), 1);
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
    async fn request(&self, mut request: Request<Body>) -> axum::response::Response {
        request.extensions_mut().insert(ConnectInfo(
            "192.0.2.10:5000".parse::<SocketAddr>().expect("addr"),
        ));
        self.app
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response")
    }

    async fn send(&self, request: Request<Body>) -> Reply {
        let response = self.request(request).await;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .expect("body");
        let pdf = headers
            .get(CONTENT_TYPE)
            .is_some_and(|v| v == "application/pdf");
        let text = if pdf {
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            decode(std::str::from_utf8(&bytes).expect("utf-8"))
        };
        Reply {
            status,
            headers,
            text,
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

    fn form(&self, fields: &[(&str, &str)]) -> String {
        let mut pairs: Vec<(&str, &str)> = vec![("_csrf", &self.token)];
        pairs.extend_from_slice(fields);
        pairs
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }

    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(self.form(fields)))
                .expect("request"),
        )
        .await
    }

    /// As htmx sends it: the token in the header, `HX-Request` set.
    async fn htmx(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("hx-request", "true")
                .header("x-csrf-token", &self.token)
                .body(Body::from(self.form(fields)))
                .expect("request"),
        )
        .await
    }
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

async fn staff(pool: &PgPool, name: &str, role: Role) -> StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: format!("sub-{name}"),
            name: name.to_string(),
            email: None,
            role,
        },
    )
    .await
    .expect("add staff")
}

async fn client<'a>(app: &'a App, name: &str, role: Role) -> Client<'a> {
    let user = staff(&app.pool, name, role).await;
    let (cookie, token) = signed_in_at(&app.pool, &user, app.clock.now()).await;
    Client { app, cookie, token }
}

/// Signs `user` in at the app's clock, for a test that moves the clock past a login's lifetime.
async fn sign_in<'a>(app: &'a App, user: &StaffUser) -> Client<'a> {
    let (cookie, token) = signed_in_at(&app.pool, user, app.clock.now()).await;
    Client { app, cookie, token }
}

fn sourdough() -> ProductInput {
    ProductInput {
        name_nl: "Desembrood wit".to_owned(),
        description_nl: "Licht zuur".to_owned(),
        photo_path: None,
        price_incl: Money::from_cents(650),
        vat_rate: VatRate::Nine,
        pay_what_you_want: None,
        unit_weight_g: 800,
        dough_g_per_piece: 900,
        freezer_days: None,
        allergen_info: AllergenInfo {
            allergens: [Allergen::CerealsContainingGluten].into(),
            ingredient_text: "TARWEbloem, water, zout".to_owned(),
        },
        packaged: false,
        sold_online: true,
        estimated_cost: None,
        active: true,
        sliceable: false,
    }
}

async fn product(pool: &PgPool) -> ProductId {
    let mut conn = pool.acquire().await.expect("conn");
    products::create(&mut conn, &sourdough())
        .await
        .expect("product")
        .id
}

/// A draft drop at De Proef on Saturday 5 December, baking from 04:00.
async fn saturday(pool: &PgPool) -> BakeDayId {
    saturday_for(pool, None).await
}

async fn saturday_for(pool: &PgPool, charity_id: Option<CharityId>) -> BakeDayId {
    let mut conn = pool.acquire().await.expect("conn");
    days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 5),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id,
        },
    )
    .await
    .expect("bake day")
    .id
}

/// Puts a product with approved allergens on the day's range, with a maximum, and
/// approves the kitchen-wide may-contain list, so the day can open.
async fn sellable(pool: &PgPool, day: BakeDayId) -> ProductId {
    company_details(pool).await;
    let id: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role)
            VALUES ('test-approver', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-11-01T10:00:00Z')
         INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, allergens_approved_by, allergens_approved_at)
         VALUES ('Klaar brood', 450, 9, 800, 900, (SELECT id FROM baker),
            '2026-11-01T10:00:00Z') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("product");
    let product = ProductId::new(id);
    let mut conn = pool.acquire().await.expect("conn");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: product,
            max_qty: Some(10),
        },
    )
    .await
    .expect("range");
    product
}

/// Approves the product's allergens and the kitchen-wide may-contain list.
async fn approve(pool: &PgPool, product: ProductId) {
    company_details(pool).await;
    sqlx::query(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role)
            VALUES ('test-approver', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            may_contain_approved_at = '2026-11-01T10:00:00Z')
         UPDATE product SET allergens_approved_by = (SELECT id FROM baker),
            allergens_approved_at = '2026-11-01T10:00:00Z' WHERE id = $1",
    )
    .bind(product.get())
    .execute(pool)
    .await
    .expect("approve");
}

/// Nieuw for a product (ADR 0056): its name and weight. Returns its id.
async fn new_product(baker: &Client<'_>, name: &str) -> i64 {
    baker
        .post(
            "/staff/products/new",
            &[("name", name), ("unit_weight", "750")],
        )
        .await
        .opens_new("/staff/products")
}

/// Where one field of a product's page saves (ADR 0056).
fn product_field(id: i64, field: &str) -> String {
    format!("/staff/products/{id}/veld/{field}")
}

/// The price fields of a product's page: they save together.
fn price_fields<'a>(extra: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![("price", "5,25")];
    fields.retain(|(name, _)| !extra.iter().any(|(other, _)| other == name));
    fields.extend_from_slice(extra);
    fields
}

async fn stored_product(pool: &PgPool, id: i64) -> catalog::Product {
    let mut conn = pool.acquire().await.expect("conn");
    products::get(&mut conn, ProductId::new(id))
        .await
        .expect("product")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_cannot_open_the_catalogue_or_bake_days(pool: PgPool) {
    let app = app(pool.clone());
    let product = product(&pool).await;
    let day = saturday(&pool).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let forbidden = english("staff-forbidden-text");
    for path in [
        "/staff/products".to_owned(),
        "/staff/products/new".to_owned(),
        format!("/staff/products/{}", product.get()),
        format!("/staff/products/{}/approve", product.get()),
        "/staff/locations".to_owned(),
        "/staff/charities".to_owned(),
        "/staff/bake-days".to_owned(),
        format!("/staff/bake-days/{}", day.get()),
        format!("/staff/bake-days/{}/extras", day.get()),
    ] {
        let reply = counter.get(&path).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
        reply.shows(&forbidden);
    }
    let approve = counter
        .post(
            &format!("/staff/products/{}/approve", product.get()),
            &[("allergens", "cereals_containing_gluten")],
        )
        .await;
    assert_eq!(approve.status, StatusCode::FORBIDDEN);
    let edit = counter
        .post(
            &product_field(product.get(), "name"),
            &[("name", "Gestolen")],
        )
        .await;
    assert_eq!(edit.status, StatusCode::FORBIDDEN);
    let schedule = counter
        .post(
            &format!("/staff/bake-days/{}/schedule", day.get()),
            &[("cutoff_at", "2026-12-03T20:00")],
        )
        .await;
    assert_eq!(schedule.status, StatusCode::FORBIDDEN);

    let mut conn = pool.acquire().await.expect("conn");
    let unchanged = products::get(&mut conn, product).await.expect("product");
    assert_eq!(unchanged.name_nl, "Desembrood wit");
    assert_eq!(unchanged.approval, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_cannot_manage_charities(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    assert_eq!(
        baker.get("/staff/charities").await.status,
        StatusCode::FORBIDDEN
    );
    let reply = baker
        .post(
            "/staff/charities/new",
            &[("name", "Voedselbank"), ("url", "https://example.org")],
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_a_session_the_back_office_sends_you_to_login(pool: PgPool) {
    let app = app(pool);
    let anonymous = Client {
        app: &app,
        cookie: String::new(),
        token: String::new(),
    };
    let reply = anonymous.get("/staff/products").await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header("location"), "/staff/login");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_product_is_saved_but_not_approved(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let form = baker.get("/staff/products/new").await;
    assert_eq!(form.status, StatusCode::OK);
    form.shows("name=\"name\"");
    form.shows("name=\"unit_weight\"");
    form.lacks("name=\"price\"");
    form.lacks("name=\"allergen_cereals_containing_gluten\"");

    let id = new_product(&baker, "Spelt").await;
    let page = baker.get(&format!("/staff/products/{id}?nieuw=1")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.text.matches(" autofocus").count(), 1, "{}", page.text);
    page.shows("id=\"price\" name=\"price\" value=\"0.00\" autofocus");
    page.shows(&english("product-not-approved"));
    page.shows(&english("allergen-cereals_containing_gluten"));
    page.lacks("name=\"may_molluscs\"");
    page.shows(&english("product-may-contain-kitchen"));
    page.lacks("name=\"lead_time\"");
    baker
        .get(&format!("/staff/products/{id}"))
        .await
        .lacks(" autofocus");
    let fresh = stored_product(&pool, id).await;
    assert!(
        !fresh.sold_online,
        "a product without a price stays out of the webshop"
    );
    assert_eq!(fresh.pricing.price_incl(), Money::ZERO);

    for (field, fields) in [
        ("price", price_fields(&[])),
        (
            "allergens",
            vec![("allergen_cereals_containing_gluten", "ja")],
        ),
        (
            "ingredient_text",
            vec![("ingredient_text", "SPELTbloem, water, zout")],
        ),
        ("sold_online", vec![("sold_online", "ja")]),
    ] {
        let reply = baker.htmx(&product_field(id, field), &fields).await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
    }

    let list = baker.get("/staff/products").await;
    list.shows("Spelt");
    list.shows(&english("product-not-approved"));
    list.shows("€5.25");

    let spelt = stored_product(&pool, id).await;
    assert_eq!(spelt.name_nl, "Spelt");
    assert_eq!(spelt.pricing.price_incl(), Money::from_cents(525));
    assert_eq!(spelt.vat_rate, VatRate::Nine);
    assert_eq!(spelt.unit_weight_g, 750);
    assert!(spelt.sold_online);
    assert_eq!(
        spelt.allergen_info.allergens,
        [Allergen::CerealsContainingGluten].into()
    );
    assert_eq!(
        spelt.allergen_info.ingredient_text,
        "SPELTbloem, water, zout"
    );
    assert_eq!(spelt.approval, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_product_list_links_each_recipe(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let linked = product(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    let (recipe, _) = recipes::recipes::create(
        &mut conn,
        &recipes::RecipeInput {
            name: "Desembrood".to_owned(),
            kind: recipes::RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    recipes::recipes::link_product(&mut conn, recipe.id, linked)
        .await
        .expect("linked");
    let mut plain = sourdough();
    plain.name_nl = "Zonder recept".to_owned();
    products::create(&mut conn, &plain).await.expect("product");

    let list = baker.get("/staff/products").await;
    assert_eq!(list.status, StatusCode::OK);
    list.shows(&format!(
        "<th scope=\"col\" class=\"table-col-secondary\">{}</th>",
        english("product-recipe")
    ));
    list.shows(&format!(
        "<td class=\"table-col-secondary\"><a href=\"/staff/recipes/{}\">Desembrood</a></td>",
        recipe.id.get()
    ));
    let row = &list.text[list.text.find("Zonder recept").expect("row")..];
    let row = &row[..row.find("</tr>").expect("row end")];
    assert!(
        row.contains("<td class=\"table-col-secondary\"></td>"),
        "{row}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn wrong_product_input_gets_english_messages(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let nieuw = baker
        .post("/staff/products/new", &[("name", ""), ("unit_weight", "0")])
        .await;
    assert_eq!(nieuw.status, StatusCode::UNPROCESSABLE_ENTITY);
    nieuw.shows(&english("form-has-errors"));
    nieuw.shows(&english("product-error-name"));
    nieuw.shows(&english("product-error-weight"));
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        products::list_all(&mut conn)
            .await
            .expect("list")
            .is_empty()
    );
    drop(conn);

    let id = new_product(&baker, "Spelt").await;
    let before = stored_product(&pool, id).await;
    let price = product_field(id, "price");

    let money = baker.htmx(&price, &price_fields(&[("price", "zes")])).await;
    assert_eq!(money.status, StatusCode::UNPROCESSABLE_ENTITY);
    money.shows(&english("form-error-money"));
    money.shows("value=\"zes\"");
    money.shows("hx-swap-oob=\"beforeend:#toasts\"");
    money.shows("<div class=\"toast toast-error\" id=\"toast-veld-price\" role=\"alert\">");

    let pwyw = baker
        .htmx(
            &price,
            &price_fields(&[("pwyw", "ja"), ("min_price", "6,00"), ("max_price", "10")]),
        )
        .await;
    assert_eq!(pwyw.status, StatusCode::UNPROCESSABLE_ENTITY);
    pwyw.shows(&english("product-error-pwyw"));
    pwyw.shows("value=\"6,00\"");

    let too_high = english_with(
        "product-error-price-high",
        &[("max", &english_money(100_000))],
    );
    for typed in ["4,500.00", "1.000,01"] {
        let reply = baker.htmx(&price, &price_fields(&[("price", typed)])).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{typed}");
        reply.shows(&too_high);
    }
    let pwyw_high = baker
        .htmx(
            &price,
            &price_fields(&[
                ("pwyw", "ja"),
                ("min_price", "2,50"),
                ("max_price", "2,500.00"),
            ]),
        )
        .await;
    assert_eq!(pwyw_high.status, StatusCode::UNPROCESSABLE_ENTITY);
    pwyw_high.shows(&too_high);

    for (field, value, message) in [
        ("name", "", "product-error-name"),
        ("unit_weight", "0", "product-error-weight"),
        ("dough_weight", "veel", "product-error-dough-weight"),
        ("vat_rate", "7", "product-error-vat"),
    ] {
        let reply = baker
            .htmx(&product_field(id, field), &[(field, value)])
            .await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        reply.shows(&english(message));
        reply.shows(&format!("id=\"toast-veld-{field}\" role=\"alert\""));
    }
    assert_eq!(stored_product(&pool, id).await, before);

    let plain = baker
        .post(&product_field(id, "name"), &[("name", "")])
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("product-error-name"));
    plain.shows("id=\"veld-price\"");
    baker
        .post(
            &product_field(id, "description"),
            &[("description", "Volkoren spelt")],
        )
        .await
        .redirects_to(&format!("/staff/products/{id}"));
    assert_eq!(
        stored_product(&pool, id).await.description_nl,
        "Volkoren spelt"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn pay_what_you_want_saves_its_bounds(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let id = new_product(&baker, "Spelt").await;
    let reply = baker
        .htmx(
            &product_field(id, "price"),
            &price_fields(&[("pwyw", "ja"), ("min_price", "2,50"), ("max_price", "25")]),
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.shows("value=\"2.50\"");
    reply.shows("value=\"25.00\"");
    let edit = baker.get(&format!("/staff/products/{id}")).await;
    edit.shows("value=\"2.50\"");
    edit.shows("value=\"25.00\"");
    let product = stored_product(&pool, id).await;
    assert!(matches!(
        product.pricing,
        catalog::Pricing::PayWhatYouWant(pwyw)
            if pwyw.min() == Money::from_cents(250) && pwyw.max() == Money::from_cents(2500)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn approving_allergens_approves_exactly_what_was_shown(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/products/{}", id.get());

    let page = baker.get(&format!("{path}/approve")).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("allergen-cereals_containing_gluten"));
    page.shows("TARWEbloem, water, zout");
    page.shows("name=\"allergens\" value=\"cereals_containing_gluten\"");
    page.lacks("may_contain");

    let reply = baker
        .post(
            &format!("{path}/approve"),
            &[
                ("allergens", "cereals_containing_gluten"),
                ("ingredient_text", "TARWEbloem, water, zout"),
                ("revisie", "0"),
            ],
        )
        .await;
    reply.redirects_to(&format!("{path}?opgeslagen=1"));

    let edit = baker.get(&path).await;
    edit.shows("Approved by Bakker Bas on Tuesday 24 November 2026 at 11:00.");
    let mut conn = pool.acquire().await.expect("conn");
    let approved = products::get(&mut conn, id).await.expect("product");
    assert_eq!(approved.approval.map(|a| a.at), Some(app.clock.now()));
    drop(conn);

    let renamed = baker
        .htmx(
            &product_field(id.get(), "name"),
            &[("name", "Desembrood licht")],
        )
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.lacks(&english("product-recheck"));
    assert!(
        stored_product(&pool, id.get()).await.approval.is_some(),
        "a name does not count for the allergens"
    );

    let changed = baker
        .htmx(
            &product_field(id.get(), "allergens"),
            &[
                ("allergen_cereals_containing_gluten", "ja"),
                ("allergen_milk", "ja"),
            ],
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.text);
    changed.shows(&english("product-recheck"));
    changed.lacks("role=\"alert\"");
    changed.shows("id=\"goedkeuring\" hx-swap-oob=\"true\"");
    changed.shows(&english("product-not-approved"));
    baker
        .get(&path)
        .await
        .shows(&english("product-not-approved"));
    let cleared = stored_product(&pool, id.get()).await;
    assert_eq!(cleared.approval, None, "the trigger cleared the approval");
    assert_eq!(
        cleared.dough_g_per_piece, 900,
        "fields not on the form stay"
    );
    assert_eq!(cleared.name_nl, "Desembrood licht");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn approving_data_that_changed_meanwhile_is_refused(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .post(
            &format!("/staff/products/{}/approve", id.get()),
            &[
                ("allergens", "cereals_containing_gluten"),
                ("ingredient_text", "TARWEbloem, water"),
                ("revisie", "0"),
            ],
        )
        .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    reply.shows(&english("approve-changed"));
    reply.shows("TARWEbloem, water, zout");
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        products::get(&mut conn, id)
            .await
            .expect("product")
            .approval,
        None
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_approve_page_opened_before_a_recipe_change_cannot_approve(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/products/{}", id.get());
    baker
        .get(&format!("{path}/approve"))
        .await
        .shows("name=\"revisie\" value=\"0\"");
    let mut conn = pool.acquire().await.expect("conn");
    let (recipe, _) = recipes::recipes::create(
        &mut conn,
        &recipes::RecipeInput {
            name: "Desem".to_owned(),
            kind: recipes::RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    recipes::recipes::link_product(&mut conn, recipe.id, id)
        .await
        .expect("link");
    recipes::recipes::unlink_product(&mut conn, recipe.id, id)
        .await
        .expect("unlink");
    drop(conn);
    let action = format!("{path}/approve");
    let fields = |revision| {
        [
            ("allergens", "cereals_containing_gluten"),
            ("ingredient_text", "TARWEbloem, water, zout"),
            ("revisie", revision),
        ]
    };

    let stale = baker.post(&action, &fields("0")).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    stale.shows(&english("approve-changed"));
    stale.shows("name=\"revisie\" value=\"2\"");
    baker
        .post(&action, &fields("2"))
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ingredient_text_with_line_breaks_can_be_approved(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let id = new_product(&baker, "Spelt").await;
    let path = format!("/staff/products/{id}");
    for (field, fields) in [
        (
            "allergens",
            vec![("allergen_cereals_containing_gluten", "ja")],
        ),
        (
            "ingredient_text",
            vec![("ingredient_text", "SPELTbloem\r\nwater")],
        ),
    ] {
        let saved = baker.htmx(&product_field(id, field), &fields).await;
        assert_eq!(saved.status, StatusCode::OK, "{field}: {}", saved.text);
    }
    let reply = baker
        .post(
            &format!("{path}/approve"),
            &[
                ("allergens", "cereals_containing_gluten"),
                ("ingredient_text", "SPELTbloem\r\nwater"),
                ("revisie", "0"),
            ],
        )
        .await;
    reply.redirects_to(&format!("{path}?opgeslagen=1"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_product_field_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/products/{id}");

    let page = baker.get(&path).await;
    for field in [
        "name",
        "description",
        "price",
        "vat_rate",
        "unit_weight",
        "dough_weight",
        "sold_online",
        "active",
        "allergens",
        "ingredient_text",
    ] {
        page.shows(&format!("action=\"{}\"", product_field(id, field)));
    }
    page.lacks("<button type=\"submit\" class=\"button button-primary\"");
    page.shows("hx-trigger=\"keyup changed delay:600ms, change, submit\"");

    let described = baker
        .htmx(
            &product_field(id, "description"),
            &[("description", "Licht zuur, krokant")],
        )
        .await;
    assert_eq!(described.status, StatusCode::OK, "{}", described.text);
    described.shows("<form class=\"autosave\" id=\"veld-description\"");
    described.shows("Licht zuur, krokant</textarea>");
    described.lacks("<html");
    described.lacks("role=\"alert\"");

    for (field, typed, shown, stored) in [
        ("description", "Vers ", "Vers </textarea>", "Vers"),
        (
            "ingredient_text",
            "TARWEbloem,\r\n",
            "TARWEbloem,\n</textarea>",
            "TARWEbloem,",
        ),
    ] {
        let typing = baker
            .htmx(&product_field(id, field), &[(field, typed)])
            .await;
        assert_eq!(typing.status, StatusCode::OK, "{field}: {}", typing.text);
        typing.shows(shown);
        let saved = stored_product(&pool, id).await;
        let text = if field == "description" {
            saved.description_nl
        } else {
            saved.allergen_info.ingredient_text
        };
        assert_eq!(text, stored, "{field} is stored trimmed");
    }
    for (field, text) in [
        ("description", "Licht zuur, krokant"),
        ("ingredient_text", "TARWEbloem, water, zout"),
    ] {
        let restored = baker
            .htmx(&product_field(id, field), &[(field, text)])
            .await;
        assert_eq!(restored.status, StatusCode::OK, "{}", restored.text);
    }

    let renamed = baker
        .htmx(&product_field(id, "name"), &[("name", " Desem rond ")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.shows("value=\"Desem rond\"");
    renamed.shows("<h1 id=\"detail-titel\">Desem rond</h1>");
    renamed.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");
    renamed.shows("id=\"berekend\" hx-swap-oob=\"true\"");

    for (field, fields) in [
        ("price", vec![("price", "7,00")]),
        ("vat_rate", vec![("vat_rate", "21")]),
        ("unit_weight", vec![("unit_weight", "750")]),
        ("dough_weight", vec![("dough_weight", "820")]),
        ("sold_online", vec![]),
        ("active", vec![]),
    ] {
        let reply = baker.htmx(&product_field(id, field), &fields).await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
        reply.shows(&format!("id=\"veld-{field}\""));
    }
    let saved = stored_product(&pool, id).await;
    assert_eq!(saved.name_nl, "Desem rond");
    assert_eq!(saved.description_nl, "Licht zuur, krokant");
    assert_eq!(
        saved.pricing,
        catalog::Pricing::Fixed(Money::from_cents(700))
    );
    assert_eq!(saved.vat_rate, VatRate::TwentyOne);
    assert_eq!(saved.unit_weight_g, 750);
    assert_eq!(saved.dough_g_per_piece, 820);
    assert!(!saved.sold_online);
    assert!(!saved.active);
    assert_eq!(
        saved.allergen_info.ingredient_text, "TARWEbloem, water, zout",
        "other fields stay"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn allergen_approval_stays_an_explicit_button(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/products/{id}");

    let page = baker.get(&path).await;
    page.shows(&format!("href=\"{path}/approve\""));
    for form in page.text.split("<form ").skip(1) {
        let head = form.split('>').next().unwrap_or_default();
        assert!(!head.contains("/approve"), "{head}");
        if head.contains("class=\"autosave\"") {
            assert!(head.contains(&format!("action=\"{path}/veld/")), "{head}");
        }
    }
    let approve = baker.get(&format!("{path}/approve")).await;
    assert_eq!(approve.status, StatusCode::OK);
    approve.lacks("class=\"autosave\"");
    approve.shows("type=\"submit\"");
    let approving: Vec<_> = approve
        .text
        .split("<form ")
        .filter_map(|form| form.split('>').next())
        .filter(|head| head.contains(&format!("action=\"{path}/approve")))
        .collect();
    assert!(!approving.is_empty(), "{}", approve.text);
    for head in approving {
        assert!(!head.contains("hx-"), "an approval is a plain form: {head}");
    }

    let reviewed = [
        ("allergen_cereals_containing_gluten", "ja"),
        ("allergens", "cereals_containing_gluten"),
        ("ingredient_text", "TARWEbloem, water, zout"),
        ("revisie", "0"),
    ];
    for field in [
        "approve",
        "approval",
        "approve-computed",
        "revisie",
        "approved",
    ] {
        let reply = baker.htmx(&product_field(id, field), &reviewed).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{field}");
    }
    for field in ["allergens", "ingredient_text"] {
        let reply = baker.htmx(&product_field(id, field), &reviewed).await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
    }
    assert_eq!(
        stored_product(&pool, id).await.approval,
        None,
        "saving what the approve page shows does not approve it"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn product_field_saves_need_the_role_and_a_known_field(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    assert_eq!(
        counter
            .htmx(&product_field(id, "name"), &[("name", "Gestolen")])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    for path in [
        "/staff/products/999/veld/name".to_owned(),
        "/staff/products/x/veld/name".to_owned(),
        product_field(id, "photo_path"),
        product_field(id, "estimated_cost"),
    ] {
        assert_eq!(
            baker.htmx(&path, &[("name", "Gestolen")]).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(stored_product(&pool, id).await.name_nl, "Desembrood wit");
}

async fn new_recipe(pool: &PgPool, name: &str) -> recipes::Recipe {
    let mut conn = pool.acquire().await.expect("conn");
    recipes::recipes::create(
        &mut conn,
        &recipes::RecipeInput {
            name: name.to_owned(),
            kind: recipes::RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe")
    .0
}

/// The recipe a product is made from, as stored.
async fn product_recipe(pool: &PgPool, id: i64) -> Option<domain::RecipeId> {
    let mut conn = pool.acquire().await.expect("conn");
    recipes::needs::product_recipes(&mut conn, &[ProductId::new(id)])
        .await
        .expect("recipe")
        .first()
        .and_then(|p| p.recipe.as_ref())
        .map(|r| r.recipe_id)
}

async fn approve_by_hand(pool: &PgPool, id: i64) {
    sqlx::query(
        "UPDATE product SET allergens_approved_by = (SELECT id FROM staff_user LIMIT 1),
            allergens_approved_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .expect("approve");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_product_chooses_its_recipe_on_its_page(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let wit = new_recipe(&pool, "Desembrood wit").await;
    let spelt = new_recipe(&pool, "Speltbrood").await;
    let path = format!("/staff/products/{id}");
    let field = product_field(id, "recipe");

    let page = baker.get(&path).await;
    page.shows(&english("product-recipe-group"));
    page.shows(&format!("action=\"{field}\""));
    page.shows(&format!(
        "<option value=\"\">{}</option>",
        english("select-placeholder")
    ));
    page.shows(&format!(
        "<option value=\"{}\">Desembrood wit</option>",
        wit.id.get()
    ));
    page.shows(&english("product-recipe-hint-none"));
    let recipe_at = page.text.find("id=\"veld-recipe\"").expect("recipe field");
    let dough_at = page
        .text
        .find("id=\"veld-dough_weight\"")
        .expect("dough field");
    let weight_at = page
        .text
        .find("id=\"veld-unit_weight\"")
        .expect("weight field");
    assert!(
        recipe_at < dough_at && dough_at < weight_at,
        "Recipe, dough, weight"
    );

    approve_by_hand(&pool, id).await;
    let chosen = baker
        .htmx(&field, &[("recipe", &wit.id.get().to_string())])
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text);
    chosen.shows("<form class=\"autosave\" id=\"veld-recipe\"");
    chosen.shows(&format!(
        "<option value=\"{}\" selected>Desembrood wit</option>",
        wit.id.get()
    ));
    chosen.shows(&format!("href=\"/staff/recipes/{}\"", wit.id.get()));
    chosen.shows(&english_with("product-recipe-version", &[("n", "1")]));
    chosen.shows(&english("product-recipe-hint-linked"));
    chosen.shows(&english("product-recheck-recipe"));
    chosen.shows("id=\"recept-gewicht\" hx-swap-oob=\"true\"");
    chosen.shows("id=\"goedkeuring\" hx-swap-oob=\"true\"");
    chosen.lacks("role=\"alert\"");
    assert_eq!(product_recipe(&pool, id).await, Some(wit.id));
    let stored = stored_product(&pool, id).await;
    assert_eq!(stored.approval, None, "a new recipe clears the approval");
    assert_eq!(
        stored.approval_cleared,
        Some(catalog::ApprovalCleared::Recipe)
    );

    let changed = baker
        .htmx(&field, &[("recipe", &spelt.id.get().to_string())])
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.text);
    assert_eq!(product_recipe(&pool, id).await, Some(spelt.id));
    changed.lacks(&english("product-recheck-recipe"));

    for typed in ["999", "brood"] {
        let refused = baker.htmx(&field, &[("recipe", typed)]).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{typed}");
        refused.shows(&english("product-error-recipe"));
        refused.shows("id=\"toast-veld-recipe\" role=\"alert\"");
        assert_eq!(product_recipe(&pool, id).await, Some(spelt.id), "{typed}");
    }

    let cleared = baker.htmx(&field, &[("recipe", "")]).await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    cleared.shows(&english("product-recipe-hint-none"));
    assert_eq!(product_recipe(&pool, id).await, None);

    approve_by_hand(&pool, id).await;
    baker
        .post(&field, &[("recipe", &wit.id.get().to_string())])
        .await
        .redirects_to(&format!("{path}?herkeuren=recept"));
    let after = baker.get(&format!("{path}?herkeuren=recept")).await;
    after.shows(&english("product-recheck-recipe"));
    after.lacks(&english("product-recheck"));
    assert_eq!(product_recipe(&pool, id).await, Some(wit.id));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_recipe_group_shows_the_version_bake_loss_and_missing_dough(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let wit = new_recipe(&pool, "Desembrood wit").await;
    let path = format!("/staff/products/{id}");

    let page = baker.get(&path).await;
    page.shows(&english_with("product-bake-loss", &[("pct", "11")]));
    page.lacks(&english("product-recipe-no-dough"));

    let dough = baker
        .htmx(&product_field(id, "dough_weight"), &[("dough_weight", "")])
        .await;
    assert_eq!(dough.status, StatusCode::OK, "{}", dough.text);
    dough.shows("id=\"recept-gewicht\" hx-swap-oob=\"true\"");
    dough.lacks(&english_with("product-bake-loss", &[("pct", "11")]));
    dough.lacks(&english("product-recipe-no-dough"));

    let chosen = baker
        .htmx(
            &product_field(id, "recipe"),
            &[("recipe", &wit.id.get().to_string())],
        )
        .await;
    assert_eq!(chosen.status, StatusCode::OK, "{}", chosen.text);
    chosen.shows(&english("product-recipe-no-dough"));

    sqlx::query("UPDATE recipe SET current_version_id = NULL WHERE id = $1")
        .bind(wit.id.get())
        .execute(&pool)
        .await
        .expect("no version in use");
    let page = baker.get(&path).await;
    page.shows(&english("product-recipe-no-version"));

    let weighed = baker
        .htmx(
            &product_field(id, "dough_weight"),
            &[("dough_weight", "1000")],
        )
        .await;
    assert_eq!(weighed.status, StatusCode::OK, "{}", weighed.text);
    weighed.shows(&english_with("product-bake-loss", &[("pct", "20")]));
    weighed.lacks(&english("product-recipe-no-dough"));

    let heavier = baker
        .htmx(
            &product_field(id, "unit_weight"),
            &[("unit_weight", "1200")],
        )
        .await;
    assert_eq!(heavier.status, StatusCode::OK, "{}", heavier.text);
    heavier.lacks("Bake loss");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn choosing_a_recipe_needs_the_role(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let wit = new_recipe(&pool, "Desembrood wit").await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let reply = counter
        .htmx(
            &product_field(id, "recipe"),
            &[("recipe", &wit.id.get().to_string())],
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(product_recipe(&pool, id).await, None);
    let new = counter
        .get(&format!("/staff/products/new?recept={}", wit.id.get()))
        .await;
    assert_eq!(new.status, StatusCode::FORBIDDEN);
    let create = counter
        .post(
            "/staff/products/new",
            &[
                ("name", "Gestolen"),
                ("unit_weight", "800"),
                ("recept", &wit.id.get().to_string()),
            ],
        )
        .await;
    assert_eq!(create.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_product_is_made_from_a_recipe_page(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let wit = new_recipe(&pool, "Desembrood wit").await;
    let new_href = format!("/staff/products/new?recept={}", wit.id.get());

    baker
        .get(&format!("/staff/recipes/{}", wit.id.get()))
        .await
        .shows(&format!("href=\"{new_href}\""));

    let form = baker.get(&new_href).await;
    assert_eq!(form.status, StatusCode::OK);
    form.shows("value=\"Desembrood wit\"");
    form.shows(&format!("name=\"recept\" value=\"{}\"", wit.id.get()));
    form.shows("name=\"dough_weight\"");
    form.shows(&english_with(
        "product-new-from-recipe",
        &[("recipe", "Desembrood wit")],
    ));
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        products::list_all(&mut conn)
            .await
            .expect("list")
            .is_empty(),
        "nothing is made yet"
    );
    drop(conn);

    assert_eq!(
        baker.get("/staff/products/new?recept=999").await.status,
        StatusCode::NOT_FOUND
    );
    let bad_dough = baker
        .post(
            "/staff/products/new",
            &[
                ("name", "Desembrood wit"),
                ("unit_weight", "800"),
                ("dough_weight", "veel"),
                ("recept", &wit.id.get().to_string()),
            ],
        )
        .await;
    assert_eq!(bad_dough.status, StatusCode::UNPROCESSABLE_ENTITY);
    bad_dough.shows(&english("product-error-dough-weight"));
    bad_dough.shows(&format!("name=\"recept\" value=\"{}\"", wit.id.get()));

    let id = baker
        .post(
            "/staff/products/new",
            &[
                ("name", "Desembrood wit"),
                ("unit_weight", "800"),
                ("dough_weight", "900"),
                ("recept", &wit.id.get().to_string()),
            ],
        )
        .await
        .opens_new("/staff/products");
    assert_eq!(product_recipe(&pool, id).await, Some(wit.id));
    let stored = stored_product(&pool, id).await;
    assert_eq!(stored.dough_g_per_piece, 900);
    assert_eq!(stored.unit_weight_g, 800);
    assert_eq!(stored.approval, None);
    assert!(!stored.sold_online);

    let gone = baker
        .post(
            "/staff/products/new",
            &[("name", "Weg"), ("unit_weight", "800"), ("recept", "999")],
        )
        .await;
    assert_eq!(gone.status, StatusCode::UNPROCESSABLE_ENTITY);
    gone.shows(&english("product-error-recipe-gone"));
    gone.lacks("name=\"recept\"");
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        products::list_all(&mut conn).await.expect("list").len(),
        1,
        "no product without its recipe"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unused_product_is_deleted_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let id = new_product(&baker, "Spelt").await;
    let page = format!("/staff/products/{id}");
    let delete = format!("{page}/verwijderen");

    let quiet = baker.get(&page).await;
    quiet.shows(&format!("href=\"{page}?verwijderen=1\""));
    quiet.lacks(&format!("action=\"{delete}\""));
    let asked = baker.get(&format!("{page}?verwijderen=1")).await;
    asked.shows(&english("inline-delete-ask"));
    asked.shows(&format!("action=\"{delete}\""));

    assert_eq!(
        counter.post(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    baker
        .post(&delete, &[])
        .await
        .redirects_to("/staff/products?verwijderd=1");
    baker
        .get("/staff/products?verwijderd=1")
        .await
        .shows(&english("product-deleted"));
    assert_eq!(baker.get(&page).await.status, StatusCode::NOT_FOUND);
    assert_eq!(baker.post(&delete, &[]).await.status, StatusCode::NOT_FOUND);

    let bread = product(&pool).await;
    let day = saturday(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(12),
        },
    )
    .await
    .expect("range");
    drop(conn);
    let used = format!("/staff/products/{}", bread.get());
    let shown = baker.get(&used).await;
    shown.shows(&english("product-delete-in-use"));
    shown.lacks(&format!("href=\"{used}?verwijderen=1\""));
    let refused = baker.post(&format!("{used}/verwijderen"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    refused.shows(&english("product-delete-in-use"));
    stored_product(&pool, bread.get()).await;
}

/// Nieuw for a charity (ADR 0056): its name and website. Returns its id.
async fn new_charity(owner: &Client<'_>, name: &str) -> i64 {
    owner
        .post(
            "/staff/charities/new",
            &[("name", name), ("url", "https://voedselbank.example")],
        )
        .await
        .opens_new("/staff/charities")
}

/// Where one field of a charity's page saves (ADR 0056).
fn charity_field(id: i64, field: &str) -> String {
    format!("/staff/charities/{id}/veld/{field}")
}

async fn stored_charity(pool: &PgPool, id: i64) -> catalog::Charity {
    let mut conn = pool.acquire().await.expect("conn");
    charities::get(&mut conn, CharityId::new(id))
        .await
        .expect("charity")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_charity_asks_only_the_name_and_website(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    owner.get("/staff/charities").await.shows(
        "href=\"/staff/charities/new\" title=\"New charity\" aria-keyshortcuts=\"n\" data-new",
    );

    let form = owner.get("/staff/charities/new").await;
    assert_eq!(form.status, StatusCode::OK);
    form.shows("name=\"name\"");
    form.shows("name=\"url\"");
    form.lacks("name=\"iban\"");
    form.lacks("name=\"description\"");

    let wrong = owner
        .post(
            "/staff/charities/new",
            &[("name", ""), ("url", "voedselbank.nl")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("form-has-errors"));
    wrong.shows(&english("charity-error-name"));
    wrong.shows(&english("charity-error-url"));
    wrong.shows("value=\"voedselbank.nl\"");
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        charities::list_all(&mut conn)
            .await
            .expect("list")
            .is_empty()
    );
    drop(conn);

    let id = new_charity(&owner, "Voedselbank").await;
    let page = owner.get(&format!("/staff/charities/{id}?nieuw=1")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.text.matches(" autofocus").count(), 1, "{}", page.text);
    page.shows("id=\"description\" name=\"description\" rows=\"3\" autofocus");
    owner
        .get(&format!("/staff/charities/{id}"))
        .await
        .lacks(" autofocus");
    let fresh = stored_charity(&pool, id).await;
    assert_eq!(fresh.name, "Voedselbank");
    assert_eq!(fresh.url, "https://voedselbank.example");
    assert!(fresh.is_active());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_charity_field_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let id = new_charity(&owner, "Voedselbank").await;
    let path = format!("/staff/charities/{id}");

    let page = owner.get(&path).await;
    for field in ["name", "description", "url", "iban", "anbi_rsin"] {
        page.shows(&format!("action=\"{}\"", charity_field(id, field)));
    }
    page.lacks("<button type=\"submit\" class=\"button button-primary\"");
    page.shows("hx-trigger=\"keyup changed delay:600ms, change, submit\"");

    let typing = owner
        .htmx(
            &charity_field(id, "description"),
            &[("description", "Eten voor wie het nodig heeft ")],
        )
        .await;
    assert_eq!(typing.status, StatusCode::OK, "{}", typing.text);
    typing.shows("<form class=\"autosave\" id=\"veld-description\"");
    typing.shows("Eten voor wie het nodig heeft </textarea>");
    typing.lacks("<html");
    typing.lacks("role=\"alert\"");
    assert_eq!(
        stored_charity(&pool, id).await.description,
        "Eten voor wie het nodig heeft",
        "stored trimmed"
    );

    let renamed = owner
        .htmx(
            &charity_field(id, "name"),
            &[("name", " Voedselbank Frederiksoord ")],
        )
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.shows("value=\"Voedselbank Frederiksoord\"");
    renamed.shows("<h1 id=\"detail-titel\">Voedselbank Frederiksoord</h1>");
    renamed.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");
    assert_eq!(renamed.header("hx-redirect"), "");

    let iban = owner
        .htmx(
            &charity_field(id, "iban"),
            &[("iban", "nl00 test 0000 0000 00")],
        )
        .await;
    assert_eq!(iban.status, StatusCode::OK, "{}", iban.text);
    iban.shows("value=\"NL00TEST0000000000\"");
    for (field, value) in [
        ("url", "https://voedselbank-frederiksoord.example"),
        ("anbi_rsin", "123456789"),
    ] {
        let reply = owner
            .htmx(&charity_field(id, field), &[(field, value)])
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
        reply.shows(&format!("id=\"veld-{field}\""));
    }
    let saved = stored_charity(&pool, id).await;
    assert_eq!(saved.name, "Voedselbank Frederiksoord");
    assert_eq!(saved.url, "https://voedselbank-frederiksoord.example");
    assert_eq!(saved.iban.as_deref(), Some("NL00TEST0000000000"));
    assert_eq!(saved.anbi_rsin.as_deref(), Some("123456789"));
    assert_eq!(saved.description, "Eten voor wie het nodig heeft");

    let cleared = owner
        .htmx(&charity_field(id, "iban"), &[("iban", " ")])
        .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(stored_charity(&pool, id).await.iban, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn wrong_charity_input_stays_with_an_error_toast(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let id = new_charity(&owner, "Voedselbank").await;
    let path = format!("/staff/charities/{id}");
    let before = stored_charity(&pool, id).await;

    for (field, value, message) in [
        ("name", "", "charity-error-name"),
        ("url", "voedselbank.nl", "charity-error-url"),
        ("url", "https://voedsel bank.nl", "charity-error-url"),
    ] {
        let reply = owner
            .htmx(&charity_field(id, field), &[(field, value)])
            .await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        reply.shows(&english(message));
        reply.shows(&format!("value=\"{value}\""));
        reply.shows("hx-swap-oob=\"beforeend:#toasts\"");
        reply.shows(&format!(
            "<div class=\"toast toast-error\" id=\"toast-veld-{field}\" role=\"alert\">"
        ));
    }
    assert_eq!(stored_charity(&pool, id).await, before);

    let plain = owner.post(&charity_field(id, "url"), &[("url", "")]).await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("charity-error-url"));
    plain.shows("id=\"veld-name\"");
    owner
        .post(
            &charity_field(id, "description"),
            &[("description", "Eten voor iedereen")],
        )
        .await
        .redirects_to(&path);
    assert_eq!(
        stored_charity(&pool, id).await.description,
        "Eten voor iedereen"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn charity_field_saves_need_the_role_and_a_known_field(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let id = new_charity(&owner, "Voedselbank").await;
    assert_eq!(
        baker
            .htmx(&charity_field(id, "name"), &[("name", "Gestolen")])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    for path in [
        "/staff/charities/999/veld/name".to_owned(),
        "/staff/charities/x/veld/name".to_owned(),
        charity_field(id, "logo_path"),
        charity_field(id, "archived_at"),
        charity_field(id, "archive"),
    ] {
        assert_eq!(
            owner.htmx(&path, &[("name", "Gestolen")]).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let stored = stored_charity(&pool, id).await;
    assert_eq!(stored.name, "Voedselbank");
    assert!(stored.is_active(), "no field archives");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_charity_is_archived_in_place_and_can_be_restored(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let id = new_charity(&owner, "Voedselbank").await;
    let path = format!("/staff/charities/{id}");
    let archive = format!("{path}/archive");
    let restore = format!("{path}/restore");

    let quiet = owner.get(&path).await;
    quiet.shows(&format!("href=\"{path}?archiveren=1\""));
    quiet.shows(&english("charity-archive"));
    quiet.lacks(&format!("action=\"{archive}\""));
    quiet.lacks(&format!("action=\"{restore}\""));
    let asked = owner.get(&format!("{path}?archiveren=1")).await;
    asked.shows(&english("charity-archive-ask"));
    asked.shows(&format!("action=\"{archive}\""));

    assert_eq!(
        baker.post(&archive, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    owner.post(&archive, &[]).await.redirects_to(&path);
    let after = owner.get(&path).await;
    after.shows(&english("charity-is-archived"));
    after.shows(&english("charity-archived"));
    after.shows(&format!("action=\"{restore}\""));
    after.lacks(&format!("href=\"{path}?archiveren=1\""));

    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        charities::list_active(&mut conn)
            .await
            .expect("list")
            .is_empty()
    );
    let all = charities::list_all(&mut conn).await.expect("list");
    assert_eq!(all.len(), 1, "archived, never deleted");
    assert_eq!(all[0].archived_at, Some(app.clock.now()));
    drop(conn);
    owner
        .get("/staff/charities")
        .await
        .shows(&english("charity-archived"));

    let renamed = owner
        .htmx(&charity_field(id, "name"), &[("name", "Voedselbank oud")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    assert!(
        !stored_charity(&pool, id).await.is_active(),
        "stays archived"
    );

    assert_eq!(
        baker.post(&restore, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    owner.post(&restore, &[]).await.redirects_to(&path);
    assert!(stored_charity(&pool, id).await.is_active());
    owner
        .get(&path)
        .await
        .shows(&format!("href=\"{path}?archiveren=1\""));
    assert_eq!(
        owner.post("/staff/charities/999/archive", &[]).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn locations_and_pickup_windows_are_edited(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = baker.get("/staff/locations").await;
    list.shows("De Proef");

    let page = baker
        .get(&format!("/staff/locations/{}", DE_PROEF.get()))
        .await;
    page.shows("Saturday");
    page.shows("11:00–12:00");
    page.shows(&english_with(
        "window-deadline-rule",
        &[("days", "2"), ("time", "20:00")],
    ));

    let id = baker
        .post(
            "/staff/locations/new",
            &[("name", "Markt"), ("address", "Plein 1, Frederiksoord")],
        )
        .await
        .opens_new("/staff/locations");
    let path = format!("/staff/locations/{id}");

    let wrong = baker
        .post(
            &format!("{path}/windows/new"),
            &[
                ("weekday", "5"),
                ("starts", "17:00"),
                ("ends", "16:00"),
                ("days_before", "40"),
                ("deadline_time", "20:00"),
                ("active", "ja"),
            ],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("window-error-order"));
    wrong.shows(&english("window-error-days"));

    let window = baker
        .post(
            &format!("{path}/windows/new"),
            &[
                ("weekday", "5"),
                ("starts", "16:00"),
                ("ends", "17:30"),
                ("days_before", "1"),
                ("deadline_time", "12:00"),
                ("active", "ja"),
            ],
        )
        .await;
    let window_id = window.back_to_list(&path, "toegevoegd");
    let page = baker.get(&format!("{path}?toegevoegd={window_id}")).await;
    page.shows("Friday");
    page.shows("16:00–17:30");

    let check = baker
        .htmx(
            "/staff/locations/windows/check",
            &[("starts", "9:00x"), ("ends", "10:00")],
        )
        .await;
    assert_eq!(check.status, StatusCode::OK);
    check.shows(&english("form-error-time"));
}

/// Nieuw for a pickup location (ADR 0056): its name and address. Returns its id.
async fn new_location(baker: &Client<'_>, name: &str) -> i64 {
    baker
        .post(
            "/staff/locations/new",
            &[("name", name), ("address", "Plein 1, Frederiksoord")],
        )
        .await
        .opens_new("/staff/locations")
}

/// Where one field of a pickup location's page saves (ADR 0056).
fn location_field(id: i64, field: &str) -> String {
    format!("/staff/locations/{id}/veld/{field}")
}

async fn stored_location(pool: &PgPool, id: i64) -> bakedays::PickupLocation {
    let mut conn = pool.acquire().await.expect("conn");
    bakedays::pickup::get_location(&mut conn, PickupLocationId::new(id))
        .await
        .expect("location")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_location_field_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let form = baker.get("/staff/locations/new").await;
    assert_eq!(form.status, StatusCode::OK);
    form.shows("name=\"name\"");
    form.shows("name=\"address\"");
    form.lacks("name=\"notes\"");
    let wrong = baker
        .post(
            "/staff/locations/new",
            &[("name", "Markt"), ("address", " ")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("location-error-address"));
    wrong.shows("value=\"Markt\"");

    let id = new_location(&baker, "Markt").await;
    let path = format!("/staff/locations/{id}");
    let page = baker.get(&format!("{path}?nieuw=1")).await;
    assert_eq!(page.text.matches(" autofocus").count(), 1, "{}", page.text);
    page.shows("id=\"notes\" name=\"notes\" rows=\"3\" autofocus");
    for field in ["name", "address", "notes"] {
        page.shows(&format!("action=\"{}\"", location_field(id, field)));
    }
    page.lacks("<button type=\"submit\" class=\"button button-primary\"");
    page.shows(&format!("href=\"{path}/windows/new\""));

    let typing = baker
        .htmx(&location_field(id, "notes"), &[("notes", "Achterom ")])
        .await;
    assert_eq!(typing.status, StatusCode::OK, "{}", typing.text);
    typing.shows("<form class=\"autosave\" id=\"veld-notes\"");
    typing.shows("Achterom </textarea>");
    typing.lacks("<html");
    assert_eq!(stored_location(&pool, id).await.notes, "Achterom");

    let moved = baker
        .htmx(
            &location_field(id, "address"),
            &[("address", "Markt 2\r\nSteenwijk ")],
        )
        .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.text);
    moved.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");
    assert_eq!(
        stored_location(&pool, id).await.address,
        "Markt 2\r\nSteenwijk"
    );
    let before = stored_location(&pool, id).await;

    for (field, message) in [
        ("name", "location-error-name"),
        ("address", "location-error-address"),
    ] {
        let reply = baker.htmx(&location_field(id, field), &[(field, "")]).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        reply.shows(&english(message));
        reply.shows(&format!(
            "<div class=\"toast toast-error\" id=\"toast-veld-{field}\" role=\"alert\">"
        ));
    }
    let plain = baker
        .post(&location_field(id, "name"), &[("name", "")])
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("location-error-name"));
    plain.shows("id=\"veld-notes\"");
    assert_eq!(stored_location(&pool, id).await, before);

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    assert_eq!(
        counter
            .htmx(&location_field(id, "name"), &[("name", "Gestolen")])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    for path in [
        "/staff/locations/999/veld/name".to_owned(),
        "/staff/locations/x/veld/name".to_owned(),
        location_field(id, "windows"),
        location_field(id, "id"),
    ] {
        assert_eq!(
            baker.htmx(&path, &[("name", "Gestolen")]).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(stored_location(&pool, id).await, before);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unused_location_is_deleted_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let id = new_location(&baker, "Markt").await;
    let page = format!("/staff/locations/{id}");
    let delete = format!("{page}/verwijderen");
    baker
        .post(
            &format!("{page}/windows/new"),
            &[
                ("weekday", "5"),
                ("starts", "16:00"),
                ("ends", "17:30"),
                ("days_before", "1"),
                ("deadline_time", "12:00"),
                ("active", "ja"),
            ],
        )
        .await
        .back_to_list(&page, "toegevoegd");

    let quiet = baker.get(&page).await;
    quiet.shows(&format!("href=\"{page}?verwijderen=1\""));
    quiet.lacks(&format!("action=\"{delete}\""));
    let asked = baker.get(&format!("{page}?verwijderen=1")).await;
    asked.shows(&english("inline-delete-ask"));
    asked.shows(&format!("action=\"{delete}\""));

    assert_eq!(
        counter.post(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    baker
        .post(&delete, &[])
        .await
        .redirects_to("/staff/locations?verwijderd=1");
    baker
        .get("/staff/locations?verwijderd=1")
        .await
        .shows(&english("location-deleted"));
    assert_eq!(baker.get(&page).await.status, StatusCode::NOT_FOUND);
    assert_eq!(baker.post(&delete, &[]).await.status, StatusCode::NOT_FOUND);

    saturday(&pool).await;
    let used = format!("/staff/locations/{}", DE_PROEF.get());
    let shown = baker.get(&used).await;
    shown.shows(&english("location-delete-in-use"));
    shown.lacks(&format!("href=\"{used}?verwijderen=1\""));
    let refused = baker.post(&format!("{used}/verwijderen"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    refused.shows(&english("location-delete-in-use"));
    stored_location(&pool, DE_PROEF.get()).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_bake_day_gets_its_slots_and_deadline_from_the_location(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let page = baker.get("/staff/bake-days/new").await;
    page.shows("De Proef");
    page.lacks("name=\"bake_starts_at\"");

    let friday = baker
        .post(
            "/staff/bake-days/new",
            &[("date", "2026-12-04"), ("location_id", "1")],
        )
        .await;
    assert_eq!(friday.status, StatusCode::UNPROCESSABLE_ENTITY);
    friday.shows(&english_with(
        "day-error-no-window",
        &[("weekday", "Friday")],
    ));

    let created = baker
        .post(
            "/staff/bake-days/new",
            &[("date", "2026-12-05"), ("location_id", "1")],
        )
        .await;
    let day = baker.get(&created.added_path("/staff/bake-days")).await;
    day.shows("Saturday 5 December 2026");
    day.shows("11:00–12:00, De Proef");
    day.shows("value=\"2026-12-03T20:00\"");
    day.lacks("name=\"bake_starts_at\"");
    day.shows(&english("day-status-draft"));

    let taken = baker
        .post(
            "/staff/bake-days/new",
            &[("date", "2026-12-05"), ("location_id", "1")],
        )
        .await;
    assert_eq!(taken.status, StatusCode::UNPROCESSABLE_ENTITY);
    taken.shows(&english_with(
        "day-error-date-taken",
        &[("date", "Saturday 5 December 2026")],
    ));

    let list = baker.get("/staff/bake-days").await;
    list.shows("Saturday 5 December 2026");
    list.shows(&english("day-no-charity"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_only_pickup_location_is_chosen_for_a_new_bake_day(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let placeholder = format!(
        "<option value=\"\">{}</option>",
        english("select-placeholder")
    );
    let location_select = |page: &Reply| {
        let from = page
            .text
            .find("id=\"location_id\"")
            .expect("location select");
        let to = from + page.text[from..].find("</select>").expect("end of select");
        page.text[from..to].to_owned()
    };

    let page = baker.get("/staff/bake-days/new").await;
    let select = location_select(&page);
    assert!(
        select.contains("<option value=\"1\" selected>De Proef</option>"),
        "{select}"
    );
    assert!(!select.contains(&placeholder), "{select}");

    let created = baker
        .post(
            "/staff/bake-days/new",
            &[("date", "2026-12-05"), ("location_id", "1")],
        )
        .await;
    assert_eq!(created.status, StatusCode::SEE_OTHER, "{}", created.text);

    baker
        .post(
            "/staff/locations/new",
            &[("name", "Markt"), ("address", "Plein 1, Frederiksoord")],
        )
        .await;
    let page = baker.get("/staff/bake-days/new").await;
    let select = location_select(&page);
    assert!(select.contains(&placeholder), "{select}");
    assert!(!select.contains(" selected"), "{select}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_only_charity_is_suggested_for_a_new_bake_day_but_can_be_left_out(pool: PgPool) {
    let app = app(pool.clone());
    let mut conn = pool.acquire().await.expect("conn");
    let charity = charities::create(
        &mut conn,
        &CharityInput {
            name: "Voedselbank".to_owned(),
            url: "https://example.org".to_owned(),
            ..CharityInput::default()
        },
    )
    .await
    .expect("charity");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let placeholder = format!(
        "<option value=\"\">{}</option>",
        english("select-placeholder")
    );
    let chosen = format!(
        "<option value=\"{}\" selected>Voedselbank</option>",
        charity.id.get()
    );
    let charity_select = |page: &Reply| {
        let from = page.text.find("id=\"charity_id\"").expect("charity select");
        let to = from + page.text[from..].find("</select>").expect("end of select");
        page.text[from..to].to_owned()
    };

    let page = baker.get("/staff/bake-days/new").await;
    let select = charity_select(&page);
    assert!(select.contains(&chosen), "{select}");
    assert!(select.contains(&placeholder), "{select}");

    let refused = baker
        .post(
            "/staff/bake-days/new",
            &[("date", ""), ("location_id", "1"), ("charity_id", "")],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let select = charity_select(&refused);
    assert!(!select.contains(" selected"), "{select}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_schedule_warns_only_for_the_sourdough_rule_and_refuses_bad_times(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let rye = {
        let mut conn = pool.acquire().await.expect("conn");
        products::create(
            &mut conn,
            &ProductInput {
                name_nl: "Roggebrood".to_owned(),
                ..sourdough()
            },
        )
        .await
        .expect("product")
        .id
    };
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let add = |product: ProductId| {
        let product = product.get().to_string();
        let baker = &baker;
        let path = &path;
        async move {
            baker
                .post(
                    &format!("{path}/range"),
                    &[("product_id", product.as_str()), ("max_qty", "")],
                )
                .await
                .redirects_to(&format!("{path}?opgeslagen=1"));
        }
    };
    let schedule = |cutoff: &'static str| {
        let baker = &baker;
        let path = &path;
        async move {
            baker
                .post(
                    &format!("{path}/schedule"),
                    &[
                        ("menu_publish_at", "2026-12-01T12:00"),
                        ("opens_at", "2026-12-01T12:00"),
                        ("cutoff_at", cutoff),
                    ],
                )
                .await
                .redirects_to(&format!("{path}?opgeslagen=1"));
        }
    };

    add(bread).await;
    baker.get(&path).await.lacks("than the starter allows");

    schedule("2026-12-04T10:00").await;
    baker.get(&path).await.shows(&english_with(
        "day-lead-time-warning-sourdough",
        &[
            ("cutoff", "Fri 4 Dec at 10:00"),
            ("latest", "Thu 3 Dec at 20:00"),
        ],
    ));

    schedule("2026-12-03T15:00").await;
    baker.get(&path).await.lacks("than the starter allows");

    add(rye).await;
    baker.get(&path).await.lacks("than the starter allows");

    schedule("2026-12-03T03:00").await;
    let page = baker.get(&path).await;
    page.lacks("than the starter allows");
    page.shows("value=\"2026-12-03T03:00\"");

    let wrong = baker
        .post(
            &format!("{path}/schedule"),
            &[("cutoff_at", "2026-12-05T05:01")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english_with(
        "day-error-deadline-after-bake",
        &[("time", "05:00")],
    ));
    wrong.shows("value=\"2026-12-05T05:01\"");

    let production_only = baker
        .post(
            &format!("{path}/schedule"),
            &[("opens_at", "2026-12-01T12:00"), ("production_only", "ja")],
        )
        .await;
    assert_eq!(production_only.status, StatusCode::UNPROCESSABLE_ENTITY);
    production_only.shows(&english("day-error-opens-production-only"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn charity_choice_refuses_archived_charities(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    let input = |name: &str| CharityInput {
        name: name.to_owned(),
        url: "https://example.org".to_owned(),
        ..CharityInput::default()
    };
    let active = charities::create(&mut conn, &input("Voedselbank"))
        .await
        .expect("charity");
    let old = charities::create(&mut conn, &input("Oud doel"))
        .await
        .expect("charity");
    charities::archive(&mut conn, old.id, app.clock.as_ref())
        .await
        .expect("archive");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());

    let page = baker.get(&path).await;
    page.shows("Voedselbank");
    page.lacks("Oud doel");

    let refused = baker
        .post(
            &format!("{path}/charity"),
            &[("charity_id", &old.id.get().to_string())],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("day-error-charity-archived"));

    let chosen = baker
        .post(
            &format!("{path}/charity"),
            &[("charity_id", &active.id.get().to_string())],
        )
        .await;
    chosen.redirects_to(&format!("{path}?opgeslagen=1"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        days::get(&mut conn, day).await.expect("day").charity_id,
        Some(active.id)
    );
    let back = baker
        .post(&format!("{path}/charity"), &[("charity_id", "")])
        .await;
    back.redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(
        days::get(&mut conn, day).await.expect("day").charity_id,
        None::<CharityId>
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_range_editor_sets_limits(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());

    let set = baker
        .post(
            &format!("{path}/range"),
            &[("product_id", &bread.get().to_string()), ("max_qty", "12")],
        )
        .await;
    set.redirects_to(&format!("{path}?opgeslagen=1"));
    let page = baker.get(&path).await;
    page.shows(&format!(
        "id=\"max_qty_{}\" name=\"max_qty_{}\" value=\"12\"",
        bread.get(),
        bread.get()
    ));
    page.shows("<td class=\"table-number\">0</td><td class=\"table-number\">12</td>");

    let removed = baker
        .htmx(&format!("{path}/range/{}/remove", bread.get()), &[])
        .await;
    assert_eq!(
        removed.header("hx-redirect"),
        format!("{path}?opgeslagen=1")
    );
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        range::list_products(&mut conn, day)
            .await
            .expect("range")
            .is_empty()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn changing_a_limit_updates_only_the_maximum(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let spelt = {
        let mut conn = pool.acquire().await.expect("conn");
        products::create(
            &mut conn,
            &ProductInput {
                name_nl: "Speltbrood".to_owned(),
                ..sourdough()
            },
        )
        .await
        .expect("product")
        .id
    };
    let mut conn = pool.acquire().await.expect("conn");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(12),
        },
    )
    .await
    .expect("range");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let id = bread.get();

    let page = baker.get(&path).await;
    page.shows(&format!("action=\"{path}/range/{id}\""));
    page.shows(&format!(
        "id=\"max_qty_{id}\" name=\"max_qty_{id}\" value=\"12\""
    ));
    page.lacks(&format!("units_{id}"));
    page.lacks("pool_id");
    page.lacks(">Desembrood wit</option>");
    page.shows(">Speltbrood</option>");

    let max = format!("max_qty_{id}");
    let changed = baker
        .post(&format!("{path}/range/{id}"), &[(&max, "20")])
        .await;
    changed.redirects_to(&format!("{path}?opgeslagen=1"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        range::list_products(&mut conn, day).await.expect("range"),
        [BakeDayProduct {
            product_id: bread,
            max_qty: Some(20),
        }]
    );
    drop(conn);

    let stale_add = baker
        .post(
            &format!("{path}/range"),
            &[("product_id", &id.to_string()), ("max_qty", "8")],
        )
        .await;
    stale_add.redirects_to(&format!("{path}?opgeslagen=1"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        range::list_products(&mut conn, day).await.expect("range")[0].max_qty,
        Some(8)
    );
    drop(conn);

    let absent = baker
        .post(
            &format!("{path}/range/{}", spelt.get()),
            &[(&format!("max_qty_{}", spelt.get()), "5")],
        )
        .await;
    assert_eq!(absent.status, StatusCode::NOT_FOUND);
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        range::list_products(&mut conn, day)
            .await
            .expect("range")
            .len(),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_day_without_pickup_slots_cannot_go_online(pool: PgPool) {
    let app = app(pool.clone());
    let friday = {
        let mut conn = pool.acquire().await.expect("conn");
        days::create(
            &mut conn,
            &NewBakeDay {
                date: date(2026, 12, 4),
                location_id: DE_PROEF,
                online_ordering: false,
                charity_id: None,
            },
        )
        .await
        .expect("bake day")
        .id
    };
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", friday.get());

    let online = baker
        .post(
            &format!("{path}/schedule"),
            &[("cutoff_at", "2026-12-02T20:00")],
        )
        .await;
    assert_eq!(online.status, StatusCode::UNPROCESSABLE_ENTITY);
    online.shows(&english("day-error-no-pickup-slot"));

    sqlx::query(
        "UPDATE bake_day SET online_ordering = true, cutoff_at = '2026-12-02T19:00:00Z' WHERE id = $1",
    )
    .bind(friday.get())
    .execute(&pool)
    .await
    .expect("online");
    let opened = baker.htmx(&format!("{path}/open"), &[]).await;
    assert_eq!(opened.status, StatusCode::OK);
    opened.shows(&english("day-error-no-pickup-slot"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        days::get(&mut conn, friday).await.expect("day").status,
        BakeDayStatus::Draft
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn copy_and_repeat_make_new_drops_and_refuse_taken_dates(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());

    let taken = baker
        .post(&format!("{path}/copy"), &[("copy_date", "2026-12-05")])
        .await;
    assert_eq!(taken.status, StatusCode::UNPROCESSABLE_ENTITY);
    taken.shows(&english_with(
        "day-error-date-taken",
        &[("date", "Saturday 5 December 2026")],
    ));

    let copied = baker
        .post(&format!("{path}/copy"), &[("copy_date", "2026-12-12")])
        .await;
    assert_eq!(copied.status, StatusCode::SEE_OTHER, "{}", copied.text);
    let copy = baker.get(copied.header("location")).await;
    copy.shows("Saturday 12 December 2026");
    copy.shows("value=\"2026-12-10T20:00\"");

    let clash = baker
        .post(&format!("{path}/repeat"), &[("weeks", "2")])
        .await;
    assert_eq!(clash.status, StatusCode::UNPROCESSABLE_ENTITY);
    clash.shows(&english_with(
        "day-error-date-taken",
        &[("date", "Saturday 12 December 2026")],
    ));

    let too_many = baker
        .post(&format!("{path}/repeat"), &[("weeks", "53")])
        .await;
    assert_eq!(too_many.status, StatusCode::UNPROCESSABLE_ENTITY);
    too_many.shows(&english("day-error-weeks"));

    let source = copied
        .header("location")
        .trim_end_matches("?opgeslagen=1")
        .to_owned();
    let repeated = baker
        .post(&format!("{source}/repeat"), &[("weeks", "3")])
        .await;
    repeated.redirects_to("/staff/bake-days?herhaald=3");
    let list = baker.get(repeated.header("location")).await;
    list.shows(&english_count("day-repeated", 3));
    for day in ["19 December", "26 December", "2 January 2027"] {
        list.shows(day);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn opening_and_closing_ask_first_and_follow_the_rules(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    sellable(&pool, day).await;
    let user = staff(&pool, "Bakker Bas", Role::Baker).await;
    let baker = sign_in(&app, &user).await;
    let path = format!("/staff/bake-days/{}", day.get());

    let page = baker.get(&path).await;
    page.shows(&english_with(
        "day-open-text",
        &[("date", "Saturday 5 December 2026")],
    ));
    page.shows("data-dialog-open=\"day-open\"");

    let opened = baker.htmx(&format!("{path}/open"), &[]).await;
    assert_eq!(opened.header("hx-redirect"), format!("{path}?opgeslagen=1"));
    baker.get(&path).await.shows(&english_with(
        "day-close-text",
        &[("date", "Saturday 5 December 2026")],
    ));

    let again = baker.htmx(&format!("{path}/open"), &[]).await;
    assert_eq!(again.status, StatusCode::OK);
    again.shows(&english("day-error-transition"));
    again.shows("role=\"alert\"");

    let closed = baker.post(&format!("{path}/close"), &[]).await;
    closed.redirects_to(&format!("{path}?opgeslagen=1"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        days::get(&mut conn, day).await.expect("day").status,
        BakeDayStatus::Closed
    );

    let next = days::copy_to(&mut conn, day, date(2026, 12, 12))
        .await
        .expect("copy")
        .day;
    drop(conn);
    app.clock.set(ts("2026-12-11T12:00:00Z"));
    let baker = sign_in(&app, &user).await;
    let late = baker
        .post(&format!("/staff/bake-days/{}/open", next.id.get()), &[])
        .await;
    assert_eq!(late.status, StatusCode::CONFLICT);
    late.shows(&english("day-error-deadline-passed"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn extra_production_counts_against_capacity(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(10),
        },
    )
    .await
    .expect("range");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}/extras", day.get());
    let bread_id = bread.get().to_string();

    let page = baker.get(&path).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("Desembrood wit");

    let added = baker
        .post(
            &path,
            &[
                ("product_id", &bread_id),
                ("qty", "4"),
                ("purpose", "freezer"),
                ("note", "voor de vriezer"),
            ],
        )
        .await;
    added.redirects_to(&format!("{path}?opgeslagen=1"));

    let too_many = baker
        .post(
            &path,
            &[
                ("product_id", &bread_id),
                ("qty", "7"),
                ("purpose", "sumup"),
            ],
        )
        .await;
    assert_eq!(too_many.status, StatusCode::UNPROCESSABLE_ENTITY);
    too_many.shows(&english_count("extra-error-capacity", 6));

    let mut conn = pool.acquire().await.expect("conn");
    let extra = extras::list(&mut conn, day).await.expect("extras")[0].clone();
    drop(conn);
    let n = extra.id.get();
    let row = format!("{path}/{n}");
    let qty = format!("qty-{n}");
    let purpose = format!("purpose-{n}");
    let note = format!("note-{n}");

    let changed = baker
        .htmx(&row, &[(&qty, "6"), (&purpose, "samples"), (&note, "")])
        .await;
    assert_eq!(changed.status, StatusCode::OK);
    changed.shows(&format!("id=\"extra-{n}\""));
    changed.shows(&english("saved"));

    let over = baker
        .htmx(&row, &[(&qty, "11"), (&purpose, "samples"), (&note, "")])
        .await;
    assert_eq!(over.status, StatusCode::OK);
    over.shows(&english_count("extra-error-capacity-line", 10));
    over.shows("value=\"11\"");

    let mut conn = pool.acquire().await.expect("conn");
    let stored = extras::list(&mut conn, day).await.expect("extras");
    assert_eq!(stored[0].qty, 6);
    assert_eq!(stored[0].purpose, Purpose::Samples);
    drop(conn);

    let removed = baker.htmx(&format!("{row}/remove"), &[]).await;
    assert_eq!(
        removed.header("hx-redirect"),
        format!("{path}?opgeslagen=1")
    );
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        extras::list(&mut conn, day)
            .await
            .expect("extras")
            .is_empty()
    );
    extras::add(
        &mut conn,
        day,
        bread,
        &ExtraInput {
            qty: 1,
            purpose: Purpose::Other,
            note: None,
        },
        &bakedays::NoOrders,
    )
    .await
    .expect("extras still fit");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unknown_ids_get_the_dutch_404(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    for path in [
        "/staff/products/999",
        "/staff/products/abc",
        "/staff/bake-days/999",
        "/staff/bake-days/999/extras",
        "/staff/locations/999",
        "/staff/locations/1/windows/999",
    ] {
        let reply = baker.get(path).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
        reply.shows(&english("error-not-found-title"));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_cannot_change_anything(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let bread_id = bread.get().to_string();
    for (url, fields) in [
        (
            "/staff/locations/new".to_owned(),
            vec![("name", "X"), ("address", "Y")],
        ),
        (
            format!("{path}/range"),
            vec![("product_id", bread_id.as_str()), ("max_qty", "1")],
        ),
        (format!("{path}/range/{bread_id}"), vec![("max_qty", "1")]),
        (format!("{path}/open"), vec![]),
        (format!("{path}/close"), vec![]),
        (format!("{path}/copy"), vec![("copy_date", "2026-12-12")]),
        (
            format!("{path}/extras"),
            vec![
                ("product_id", bread_id.as_str()),
                ("qty", "1"),
                ("purpose", "other"),
            ],
        ),
    ] {
        let reply = counter.post(&url, &fields).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{url}");
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        range::list_products(&mut conn, day)
            .await
            .expect("range")
            .is_empty()
    );
    assert!(
        extras::list(&mut conn, day)
            .await
            .expect("extras")
            .is_empty()
    );
    assert_eq!(
        days::get(&mut conn, day).await.expect("day").status,
        BakeDayStatus::Draft
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_extra_of_another_day_is_not_found_and_a_refused_removal_shows_an_alert(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    let other = days::copy_to(&mut conn, day, date(2026, 12, 12))
        .await
        .expect("copy")
        .day;
    let extra = extras::add(
        &mut conn,
        day,
        bread,
        &ExtraInput {
            qty: 2,
            purpose: Purpose::Freezer,
            note: None,
        },
        &bakedays::NoOrders,
    )
    .await
    .expect("extra");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let n = extra.id.get();
    let foreign = baker
        .post(
            &format!("/staff/bake-days/{}/extras/{n}/remove", other.id.get()),
            &[],
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    let mut conn = pool.acquire().await.expect("conn");
    days::cancel(
        &mut conn,
        app.clock.as_ref(),
        day,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .expect("cancel");
    drop(conn);
    let refused = baker
        .htmx(
            &format!("/staff/bake-days/{}/extras/{n}/remove", day.get()),
            &[],
        )
        .await;
    assert_eq!(refused.status, StatusCode::OK);
    refused.shows(&english("day-error-final"));
    refused.lacks("<html");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn orders_take_capacity_and_lock_the_charity(pool: PgPool) {
    let app = app(pool.clone());
    company_details(&pool).await;
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let approver = staff(&pool, "Keurder Karin", Role::Owner).await;
    let mut conn = pool.acquire().await.expect("conn");
    products::approve_allergens(
        &mut conn,
        bread,
        &sourdough().allergen_info,
        0,
        approver.id,
        app.clock.as_ref(),
    )
    .await
    .expect("approve");
    catalog::company::approve_kitchen_may_contain(
        &mut conn,
        &std::collections::BTreeSet::new(),
        approver.id,
        app.clock.as_ref(),
    )
    .await
    .expect("approve the kitchen list");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(10),
        },
    )
    .await
    .expect("range");
    let stored = days::get(&mut conn, day).await.expect("day");
    days::update_schedule(
        &mut conn,
        day,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-11-20T08:00:00Z")),
            cutoff_at: stored.cutoff_at,
        },
    )
    .await
    .expect("schedule");
    days::open(&mut conn, app.clock.as_ref(), day, Actor::System("test"))
        .await
        .expect("open");
    let slot = days::list_slots(&mut conn, day).await.expect("slots")[0].id;
    let mut cart = orders::Cart::new(day);
    cart.set(bread, 3, None).expect("cart");
    orders::checkout(
        &mut conn,
        app.clock.as_ref(),
        &cart,
        &orders::CustomerInput {
            email: "klant@example.org".to_owned(),
            name: "Test Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        slot,
        orders::OrderedBy::Guest,
    )
    .await
    .expect("order");
    let charity = charities::create(
        &mut conn,
        &CharityInput {
            name: "Voedselbank".to_owned(),
            url: "https://example.org".to_owned(),
            ..CharityInput::default()
        },
    )
    .await
    .expect("charity");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());

    baker
        .get(&path)
        .await
        .shows("<td class=\"table-number\">7</td>");

    let too_many = baker
        .post(
            &format!("{path}/extras"),
            &[
                ("product_id", &bread.get().to_string()),
                ("qty", "8"),
                ("purpose", "sumup"),
            ],
        )
        .await;
    assert_eq!(too_many.status, StatusCode::UNPROCESSABLE_ENTITY);
    too_many.shows(&english_count("extra-error-capacity", 7));

    let refused = baker
        .post(
            &format!("{path}/charity"),
            &[("charity_id", &charity.id.get().to_string())],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("day-error-orders-exist"));
}

/// An open drop on Saturday 5 December with bread on the range, a second slot at another
/// location, and a paid order of two loaves.
struct PaidOrder {
    day: BakeDayId,
    order: orders::Order,
    markt_slot: domain::PickupSlotId,
    payment: domain::ProviderPaymentId,
}

async fn paid_order(app: &App) -> PaidOrder {
    paid_order_for(app, None).await
}

/// [`paid_order`] on a drop for `charity`.
async fn paid_order_for(app: &App, charity: Option<CharityId>) -> PaidOrder {
    let pool = &app.pool;
    company_details(pool).await;
    let day = saturday_for(pool, charity).await;
    let bread = product(pool).await;
    let approver = staff(pool, "Keurder Karin", Role::Owner).await;
    let mut conn = pool.acquire().await.expect("conn");
    products::approve_allergens(
        &mut conn,
        bread,
        &sourdough().allergen_info,
        0,
        approver.id,
        app.clock.as_ref(),
    )
    .await
    .expect("approve");
    catalog::company::approve_kitchen_may_contain(
        &mut conn,
        &std::collections::BTreeSet::new(),
        approver.id,
        app.clock.as_ref(),
    )
    .await
    .expect("approve the kitchen list");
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
    let stored = days::get(&mut conn, day).await.expect("day");
    days::update_schedule(
        &mut conn,
        day,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-11-20T08:00:00Z")),
            cutoff_at: stored.cutoff_at,
        },
    )
    .await
    .expect("schedule");
    days::open(&mut conn, app.clock.as_ref(), day, Actor::System("test"))
        .await
        .expect("open");
    let slot = days::list_slots(&mut conn, day).await.expect("slots")[0].id;
    let markt: i64 = sqlx::query_scalar(
        "INSERT INTO pickup_location (name, address) VALUES ('Markt Vledder', 'Brink 1, 8381 AA Vledder')
        RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("location");
    let markt_slot = days::add_slot(
        &mut conn,
        day,
        PickupLocationId::new(markt),
        &bakedays::PickupSlotInput {
            starts_at: ts("2026-12-05T12:00:00Z"),
            ends_at: ts("2026-12-05T13:00:00Z"),
            max_orders: Some(1),
        },
    )
    .await
    .expect("slot");
    let mut cart = orders::Cart::new(day);
    cart.set(bread, 2, None).expect("cart");
    let order = orders::checkout(
        &mut conn,
        app.clock.as_ref(),
        &cart,
        &orders::CustomerInput {
            email: "klant@example.org".to_owned(),
            name: "Test Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        slot,
        orders::OrderedBy::Guest,
    )
    .await
    .expect("order");
    let payment = pay_at_mollie(app, &order).await;
    let outcome = orders::mark_paid(
        &mut conn,
        app.clock.as_ref(),
        order.id,
        &orders::PaymentReceived {
            reference: payment.to_string(),
            amount: order.total,
        },
    )
    .await
    .expect("paid");
    assert!(matches!(outcome, orders::PaidOutcome::Paid { .. }));
    let order = orders::order::get(&mut conn, order.id)
        .await
        .expect("order");
    PaidOrder {
        day,
        order,
        markt_slot,
        payment,
    }
}

/// Creates and pays a payment for `order` at the fake Mollie.
async fn pay_at_mollie(app: &App, order: &orders::Order) -> domain::ProviderPaymentId {
    use domain::PaymentProvider as _;
    let created = app
        .mollie
        .create_payment(&domain::NewPayment {
            amount: order.total,
            description: format!("Bestelling {}", order.number),
            redirect_url: "https://shop.test/bestelling".into(),
            webhook_url: "https://shop.test/webhooks/mollie".into(),
            order: order.id,
            methods: Vec::new(),
            idempotency_key: None,
        })
        .await
        .expect("payment");
    app.mollie.pay(&created.id);
    created.id
}

async fn stored_order(pool: &PgPool, id: domain::OrderId) -> orders::Order {
    let mut conn = pool.acquire().await.expect("conn");
    orders::order::get(&mut conn, id).await.expect("order")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_sees_orders_and_ticks_off_pickups_but_cannot_change_them(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let order_path = format!("/staff/orders/{}", paid.order.id.get());

    let list = counter
        .get(&format!("/staff/bake-days/{}/orders", paid.day.get()))
        .await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text);
    list.shows("Test Klant");
    list.shows(&paid.order.number.to_string());
    list.shows(&english("staff-order-status-paid"));
    let detail = counter.get(&order_path).await;
    assert_eq!(detail.status, StatusCode::OK);
    detail.shows("klant@example.org");
    detail.lacks(&english("staff-order-cancel"));
    detail.lacks(&english("staff-order-move-save"));

    let markt = paid.markt_slot.get().to_string();
    for (url, fields) in [
        (format!("{order_path}/cancel"), vec![]),
        (
            format!("{order_path}/pickup"),
            vec![("slot", markt.as_str())],
        ),
    ] {
        let reply = counter.post(&url, &fields).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{url}");
    }
    let unchanged = stored_order(&pool, paid.order.id).await;
    assert_eq!(unchanged.status, orders::OrderStatus::Paid);
    assert_eq!(unchanged.pickup_slot_id, paid.order.pickup_slot_id);

    counter
        .post(&format!("{order_path}/picked-up"), &[])
        .await
        .redirects_to(&format!("{order_path}?opgeslagen=1"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::PickedUp
    );
    let history = counter.get(&order_path).await;
    history.shows(&english("staff-order-action-picked_up"));
    history.shows("Toonbank Tineke");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn order_changes_need_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let order_path = format!("/staff/orders/{}", paid.order.id.get());
    for action in ["cancel", "picked-up", "pickup"] {
        let reply = owner
            .send(
                Request::post(format!("{order_path}/{action}"))
                    .header(COOKIE, &owner.cookie)
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(format!("slot={}", paid.markt_slot.get())))
                    .expect("request"),
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{action}");
    }
    let unchanged = stored_order(&pool, paid.order.id).await;
    assert_eq!(unchanged.status, orders::OrderStatus::Paid);
    assert_eq!(unchanged.pickup_slot_id, paid.order.pickup_slot_id);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_baker_cancels_an_unpaid_order(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;

    let mut conn = pool.acquire().await.expect("conn");
    let mut cart = orders::Cart::new(paid.day);
    cart.set(paid.order.lines[0].product_id, 1, None)
        .expect("cart");
    let pending = orders::checkout(
        &mut conn,
        app.clock.as_ref(),
        &cart,
        &orders::CustomerInput {
            email: "later@example.org".to_owned(),
            name: "Late Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        paid.order.pickup_slot_id,
        orders::OrderedBy::Guest,
    )
    .await
    .expect("order");
    drop(conn);
    let pending_path = format!("/staff/orders/{}", pending.id.get());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    baker.get(&pending_path).await.shows(&english_with(
        "staff-order-cancel-text",
        &[
            ("number", &pending.number.to_string()),
            ("name", "Late Klant"),
        ],
    ));
    baker
        .post(&format!("{pending_path}/cancel"), &[])
        .await
        .redirects_to(&format!("{pending_path}?opgeslagen=1"));
    let cancelled = stored_order(&pool, pending.id).await;
    assert_eq!(cancelled.status, orders::OrderStatus::Cancelled);
    assert_eq!(cancelled.cancel_reason, Some(orders::CancelReason::Staff));
    let after = baker.get(&pending_path).await;
    after.shows(&english("staff-order-status-cancelled"));
    after.shows(&english("staff-order-action-cancelled"));
    after.shows("Bakker Bas");
    after.lacks(&english("staff-order-cancel"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_baker_moves_an_order_and_the_list_filters_by_location_and_status(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let order_path = format!("/staff/orders/{}", paid.order.id.get());
    let list_path = format!("/staff/bake-days/{}/orders", paid.day.get());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let markt = paid.markt_slot.get().to_string();

    baker
        .post(&format!("{order_path}/pickup"), &[("slot", &markt)])
        .await
        .redirects_to(&format!("{order_path}?opgeslagen=1"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.pickup_slot_id,
        paid.markt_slot
    );
    baker
        .get(&order_path)
        .await
        .shows(&english("staff-order-action-pickup_moved"));

    let mut conn = pool.acquire().await.expect("conn");
    let markt_id: i64 =
        sqlx::query_scalar("SELECT id FROM pickup_location WHERE name = 'Markt Vledder'")
            .fetch_one(&mut *conn)
            .await
            .expect("markt");
    drop(conn);
    baker
        .get(&format!("{list_path}?locatie={markt_id}"))
        .await
        .shows("Test Klant");
    baker
        .get(&format!("{list_path}?locatie={}", DE_PROEF.get()))
        .await
        .lacks("Test Klant");
    baker
        .get(&format!("{list_path}?status=cancelled"))
        .await
        .lacks("Test Klant");
    baker
        .get(&format!("{list_path}?status=paid&locatie="))
        .await
        .shows("Test Klant");
    let bad = baker.get(&format!("{list_path}?status=kwijt")).await;
    assert_eq!(bad.status, StatusCode::OK);
    bad.shows("Test Klant");

    let other = baker
        .post(&format!("{order_path}/pickup"), &[("slot", "999999")])
        .await;
    assert_eq!(other.status, StatusCode::UNPROCESSABLE_ENTITY);
    other.shows(&english("staff-order-error-slot"));
}

async fn company_details(pool: &PgPool) {
    sqlx::query("UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'")
        .execute(pool)
        .await
        .expect("company");
}

/// Kind and plain text of every queued email to `to`, oldest first.
async fn emails_to(pool: &PgPool, to: &str) -> Vec<(String, String)> {
    sqlx::query_as("SELECT kind, text_body FROM email_outbox WHERE to_address = $1 ORDER BY id")
        .bind(to)
        .fetch_all(pool)
        .await
        .expect("outbox")
}

async fn queue_confirmation(app: &App, order: domain::OrderId) {
    let emails = jobs::OrderEmails::new(
        Arc::new(Translator::dutch().unwrap()),
        "https://shop.example.org",
    );
    jobs::order_emails::enqueue_confirmation(
        &mut app.pool.acquire().await.unwrap(),
        app.clock.as_ref(),
        &emails,
        order,
        None,
    )
    .await
    .unwrap()
    .expect("queued confirmation");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_baker_cancels_a_paid_order_and_mollie_refunds_it_once(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    queue_confirmation(&app, paid.order.id).await;
    let path = format!("/staff/orders/{}", paid.order.id.get());
    let amount = english_money(paid.order.total.cents());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    baker.get(&path).await.shows(&english_with(
        "staff-order-cancel-paid-text",
        &[
            ("number", &paid.order.number.to_string()),
            ("name", "Test Klant"),
            ("amount", &amount),
        ],
    ));
    baker
        .post(&format!("{path}/cancel"), &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let cancelled = stored_order(&pool, paid.order.id).await;
    assert_eq!(cancelled.status, orders::OrderStatus::Cancelled);
    assert_eq!(cancelled.cancel_reason, Some(orders::CancelReason::Staff));
    assert_eq!(app.mollie.refunds(&paid.payment), [paid.order.total]);
    let emails = emails_to(&pool, "klant@example.org").await;
    assert!(!emails.iter().any(|(kind, _)| kind == "order_confirmation"));
    let cancellation: Vec<_> = emails
        .iter()
        .filter(|(kind, _)| kind == "order_cancelled")
        .collect();
    assert_eq!(cancellation.len(), 1);
    assert!(
        cancellation[0]
            .1
            .contains(&i18n::money(paid.order.total.cents())),
        "{}",
        cancellation[0].1
    );

    let page = baker.get(&path).await;
    page.shows(&english("staff-order-refund-done"));
    page.shows(&english("staff-order-action-refund_done"));
    page.lacks(&english("staff-order-refund-retry"));

    let again = baker.post(&format!("{path}/cancel"), &[]).await;
    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);
    again.shows(&english("staff-order-error-status"));
    assert_eq!(app.mollie.refunds(&paid.payment).len(), 1);
    assert_eq!(
        emails_to(&pool, "klant@example.org").await.len(),
        emails.len()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_refund_shows_and_is_retried_once(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let path = format!("/staff/orders/{}", paid.order.id.get());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    app.mollie.refuse_refunds(true);
    owner
        .post(&format!("{path}/cancel"), &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::Cancelled
    );
    assert!(app.mollie.refunds(&paid.payment).is_empty());
    let page = owner.get(&path).await;
    page.shows(&english("staff-order-refund-failed"));
    page.shows(&english("staff-order-refund-retry"));
    let refund: i64 = sqlx::query_scalar("SELECT id FROM refund")
        .fetch_one(&pool)
        .await
        .expect("refund");
    let retry = format!("{path}/refunds/{refund}/retry");

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    assert_eq!(
        counter.post(&retry, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    let no_token = owner
        .send(
            Request::post(&retry)
                .header(COOKIE, &owner.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
    assert_eq!(no_token.status, StatusCode::FORBIDDEN);
    assert_eq!(
        owner
            .post(&format!("{path}/refunds/999999/retry"), &[])
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    app.mollie.refuse_refunds(false);
    owner
        .post(&retry, &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    owner
        .post(&retry, &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(app.mollie.refunds(&paid.payment), [paid.order.total]);
    owner
        .get(&path)
        .await
        .shows(&english("staff-order-refund-done"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f9_staff_can_move_pickup_when_a_stale_receipt_cannot_be_rebuilt(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    queue_confirmation(&app, paid.order.id).await;
    sqlx::query("UPDATE company SET address = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/orders/{}", paid.order.id.get());
    baker
        .post(
            &format!("{path}/pickup"),
            &[("slot", &paid.markt_slot.get().to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let mut conn = pool.acquire().await.unwrap();
    let moved = orders::order::get(&mut conn, paid.order.id).await.unwrap();
    assert_eq!(moved.pickup_slot_id, paid.markt_slot);
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM outstanding_confirmation WHERE id=$1 AND mail_status IS NULL)",
    )
    .bind(moved.id.get())
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert!(missing);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn moving_an_order_withdraws_its_unsent_reminder(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let path = format!("/staff/orders/{}", paid.order.id.get());
    queue_confirmation(&app, paid.order.id).await;
    sqlx::query("UPDATE email_outbox SET status='sent', sent_at=created_at WHERE dedupe_key=$1")
        .bind(jobs::order_emails::confirmation_key(paid.order.id))
        .execute(&pool)
        .await
        .unwrap();
    let key = jobs::order_emails::reminder_key(paid.order.id);
    sqlx::query(
        "INSERT INTO email_outbox (dedupe_key, kind, to_address, subject, text_body, html_body,
            next_attempt_at, created_at)
        VALUES ($1, 'pickup_reminder', 'klant@example.org', 'Morgen', 'Hoi', '<p>Hoi</p>', now(),
            now())",
    )
    .bind(&key)
    .execute(&pool)
    .await
    .expect("reminder");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let before = emails_to(&pool, "klant@example.org").await;
    assert!(before.iter().any(|(kind, _)| kind == "pickup_reminder"));
    baker
        .post(
            &format!("{path}/pickup"),
            &[("slot", &paid.order.pickup_slot_id.get().to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(emails_to(&pool, "klant@example.org").await, before);
    baker
        .post(
            &format!("{path}/pickup"),
            &[("slot", &paid.markt_slot.get().to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM email_outbox WHERE dedupe_key = $1")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(left, 0);
    let moved = emails_to(&pool, "klant@example.org").await;
    assert_eq!(moved.len(), 2);
    assert_eq!(moved[0], before[0]);
    assert_eq!(moved[1].0, "pickup_moved");
    assert!(moved[1].1.contains("Markt Vledder"));
    assert!(moved[1].1.contains("13:00–14:00"));
    baker
        .post(
            &format!("{path}/pickup"),
            &[("slot", &paid.markt_slot.get().to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(emails_to(&pool, "klant@example.org").await, moved);
    baker
        .post(&format!("{path}/cancel"), &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let cancelled = emails_to(&pool, "klant@example.org").await;
    assert_eq!(cancelled.len(), 2);
    assert_eq!(cancelled[0], before[0]);
    assert_eq!(cancelled[1].0, "order_cancelled");
    let refused = baker
        .post(
            &format!("{path}/pickup"),
            &[("slot", &paid.order.pickup_slot_id.get().to_string())],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(emails_to(&pool, "klant@example.org").await, cancelled);
}

async fn slots_of(pool: &PgPool, day: BakeDayId) -> Vec<bakedays::PickupSlot> {
    let mut conn = pool.acquire().await.expect("conn");
    days::list_slots(&mut conn, day).await.expect("slots")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_baker_edits_adds_and_removes_pickup_slots(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let slot = slots_of(&pool, day).await[0];
    let id = slot.id.get();
    let edit = format!("{path}/slots/{id}");
    let date_field = format!("slot_date_{id}");
    let starts_field = format!("slot_starts_{id}");
    let ends_field = format!("slot_ends_{id}");

    let page = baker.get(&path).await;
    page.shows(&format!(r#"name="{date_field}" value="2026-12-05""#));
    page.shows(&format!(r#"name="{starts_field}" value="11:00""#));
    page.shows(&format!(r#"name="{ends_field}" value="12:00""#));
    page.shows(&english("slot-add"));
    page.lacks(&english("slot-remove"));

    let fields = |date: &'static str, starts: &'static str, ends: &'static str| {
        vec![
            (date_field.as_str(), date),
            (starts_field.as_str(), starts),
            (ends_field.as_str(), ends),
        ]
    };
    for (date, starts, ends, message) in [
        ("2026-12-05", "13:00", "12:00", english("slot-error-order")),
        (
            "2026-12-05",
            "04:30",
            "06:00",
            english_with("slot-error-before-bake", &[("time", "05:00")]),
        ),
        ("", "13:00", "14:00", english("form-error-date")),
        ("2026-12-05", "", "14:00", english("form-error-time")),
    ] {
        let refused = baker.post(&edit, &fields(date, starts, ends)).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{starts}");
        refused.shows(&message);
        refused.shows(&format!(r#"name="{starts_field}" value="{starts}""#));
    }
    assert_eq!(slots_of(&pool, day).await, [slot]);

    baker
        .post(&edit, &fields("2026-12-06", "13:00", "14:30"))
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let moved = slots_of(&pool, day).await[0];
    assert_eq!(
        (moved.starts_at, moved.ends_at),
        (ts("2026-12-06T12:00:00Z"), ts("2026-12-06T13:30:00Z"))
    );
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM email_outbox")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(queued, 0, "no orders, so no emails");

    let add = format!("{path}/slots");
    let refused = baker
        .post(
            &add,
            &[
                ("slot_location_new", "1"),
                ("slot_date_new", "2026-12-05"),
                ("slot_starts_new", "16:00"),
                ("slot_ends_new", "15:00"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("slot-error-order"));
    baker
        .post(
            &add,
            &[
                ("slot_location_new", "1"),
                ("slot_date_new", "2026-12-05"),
                ("slot_starts_new", "15:00"),
                ("slot_ends_new", "16:00"),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let slots = slots_of(&pool, day).await;
    assert_eq!(slots.len(), 2);
    let added = slots[0];
    assert_eq!(
        (added.starts_at, added.ends_at, added.location_id),
        (
            ts("2026-12-05T14:00:00Z"),
            ts("2026-12-05T15:00:00Z"),
            DE_PROEF
        )
    );
    baker.get(&path).await.shows(&english("slot-remove"));

    let removed = baker
        .htmx(&format!("{path}/slots/{}/remove", added.id.get()), &[])
        .await;
    assert_eq!(
        removed.header("hx-redirect"),
        format!("{path}?opgeslagen=1")
    );
    assert_eq!(slots_of(&pool, day).await, [moved]);

    let last = format!("{edit}/remove");
    let refused = baker.htmx(&last, &[]).await;
    assert_eq!(refused.status, StatusCode::OK);
    refused.shows(&english("day-error-no-pickup-slot"));
    let refused = baker.post(&last, &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    refused.shows(&english("day-error-no-pickup-slot"));
    assert_eq!(slots_of(&pool, day).await, [moved]);

    // Saturday 5 December, 12:00 in Frederiksoord: baking has started.
    app.clock.set(ts("2026-12-05T11:00:00Z"));
    let late = staff(&pool, "Bakker Bea", Role::Baker).await;
    let baker = sign_in(&app, &late).await;
    for url in [edit.clone(), add.clone()] {
        let refused = baker
            .post(
                &url,
                &[
                    (date_field.as_str(), "2026-12-05"),
                    (starts_field.as_str(), "10:30"),
                    (ends_field.as_str(), "11:30"),
                    ("slot_location_new", "1"),
                    ("slot_date_new", "2026-12-05"),
                    ("slot_starts_new", "10:30"),
                    ("slot_ends_new", "12:00"),
                ],
            )
            .await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{url}");
        refused.shows(&english("slot-error-past"));
    }
    assert_eq!(slots_of(&pool, day).await, [moved]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_owner_and_baker_change_slots_and_only_with_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let slot = slots_of(&pool, day).await[0];
    let id = slot.id.get();
    let date_field = format!("slot_date_{id}");
    let starts_field = format!("slot_starts_{id}");
    let ends_field = format!("slot_ends_{id}");
    let edit_fields = vec![
        (date_field.as_str(), "2026-12-05"),
        (starts_field.as_str(), "13:00"),
        (ends_field.as_str(), "14:00"),
    ];
    let add_fields = vec![
        ("slot_location_new", "1"),
        ("slot_date_new", "2026-12-05"),
        ("slot_starts_new", "15:00"),
        ("slot_ends_new", "16:00"),
    ];
    let requests = [
        (format!("{path}/slots/{id}"), edit_fields),
        (format!("{path}/slots"), add_fields),
        (format!("{path}/slots/{id}/remove"), Vec::new()),
    ];

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    for (url, fields) in &requests {
        let reply = counter.post(url, fields).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{url}");
    }
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    for (url, fields) in &requests {
        let body = fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let reply = owner
            .send(
                Request::post(url.as_str())
                    .header(COOKIE, &owner.cookie)
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .expect("request"),
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{url}");
    }
    assert_eq!(slots_of(&pool, day).await, [slot]);

    owner
        .post(&requests[0].0, &requests[0].1)
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn moving_a_slot_with_orders_asks_first_emails_the_customers_and_withdraws_reminders(
    pool: PgPool,
) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let path = format!("/staff/bake-days/{}", paid.day.get());
    let slot = paid.order.pickup_slot_id;
    let id = slot.get();
    queue_confirmation(&app, paid.order.id).await;
    let confirmation = async || {
        let texts: Vec<_> = emails_to(&pool, "klant@example.org")
            .await
            .into_iter()
            .filter_map(|(kind, text)| (kind == "order_confirmation").then_some(text))
            .collect();
        assert_eq!(texts.len(), 1);
        texts.into_iter().next().unwrap()
    };
    assert!(confirmation().await.contains("11:00"));
    let key = jobs::order_emails::reminder_key(paid.order.id);
    sqlx::query(
        "INSERT INTO email_outbox (dedupe_key, kind, to_address, subject, text_body, html_body,
            next_attempt_at, created_at)
        VALUES ($1, 'pickup_reminder', 'klant@example.org', 'Morgen', 'Hoi', '<p>Hoi</p>', now(),
            now())",
    )
    .bind(&key)
    .execute(&pool)
    .await
    .expect("reminder");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let page = baker.get(&path).await;
    page.shows(&english_count("slot-move-text", 1));
    page.shows(&format!(r#"data-dialog-open="slot-{id}""#));
    page.shows(&format!(r#"id="slot-{id}""#));
    page.shows(r#"name="bevestigd" value="ja""#);

    let date_field = format!("slot_date_{id}");
    let starts_field = format!("slot_starts_{id}");
    let ends_field = format!("slot_ends_{id}");
    let move_to = |starts: &'static str| {
        vec![
            (date_field.as_str(), "2026-12-05"),
            (starts_field.as_str(), starts),
            (ends_field.as_str(), "15:30"),
            ("bevestigd", "ja"),
        ]
    };
    let pickup_moved = async || -> Vec<String> {
        emails_to(&pool, "klant@example.org")
            .await
            .into_iter()
            .filter(|(kind, _)| kind == "pickup_moved")
            .map(|(_, text)| text)
            .collect()
    };
    let refused = baker
        .htmx(&format!("{path}/slots/{id}"), &move_to("16:00"))
        .await;
    assert_eq!(refused.status, StatusCode::OK);
    refused.shows(&english("slot-error-order"));
    assert!(pickup_moved().await.is_empty());

    let unconfirmed = baker
        .post(&format!("{path}/slots/{id}"), &move_to("14:00")[..3])
        .await;
    assert_eq!(unconfirmed.status, StatusCode::CONFLICT);
    unconfirmed.shows(&english("slot-error-confirm"));
    assert!(pickup_moved().await.is_empty());
    assert_eq!(
        slots_of(&pool, paid.day).await[0].starts_at,
        ts("2026-12-05T10:00:00Z")
    );

    let moved = baker
        .htmx(&format!("{path}/slots/{id}"), &move_to("14:00"))
        .await;
    assert_eq!(moved.header("hx-redirect"), format!("{path}?opgeslagen=1"));
    let notices = pickup_moved().await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("14:00"), "{}", notices[0]);
    assert!(confirmation().await.contains("14:00"));
    assert!(notices[0].contains(&paid.order.number.to_string()));
    assert!(
        !emails_to(&pool, "klant@example.org")
            .await
            .iter()
            .any(|(kind, _)| kind == "pickup_reminder"),
        "the unsent reminder is withdrawn, so the job queues one with the new time"
    );

    baker
        .htmx(&format!("{path}/slots/{id}"), &move_to("15:00"))
        .await;
    let notices = pickup_moved().await;
    assert_eq!(
        notices.len(),
        1,
        "the unsent notice is replaced: {notices:?}"
    );
    assert!(notices[0].contains("15:00–15:30"), "{}", notices[0]);
    assert!(confirmation().await.contains("15:00–15:30"));

    baker
        .htmx(&format!("{path}/slots/{id}"), &move_to("15:00"))
        .await;
    assert_eq!(
        pickup_moved().await,
        notices,
        "saving the same times again sends nothing"
    );

    let refused = baker.htmx(&format!("{path}/slots/{id}/remove"), &[]).await;
    refused.shows(&english("slot-error-has-orders"));

    let markt = paid.markt_slot.get();
    baker
        .get(&path)
        .await
        .shows(&format!(r#"data-dialog-open="slot-remove-{markt}""#));
    sqlx::query(
        r#"INSERT INTO "order" (number_year, number_seq, customer_id, customer_name, bake_day_id,
            pickup_slot_id, channel, payment_mode, status, cancel_reason, total_cents, created_at)
        SELECT number_year, number_seq + 1, customer_id, customer_name, bake_day_id, $2, channel,
            payment_mode, 'cancelled', 'hold_expired', total_cents, created_at
        FROM "order" WHERE id = $1"#,
    )
    .bind(paid.order.id.get())
    .bind(markt)
    .execute(&pool)
    .await
    .expect("cancelled order");
    baker
        .get(&path)
        .await
        .lacks(&format!(r#"data-dialog-open="slot-remove-{markt}""#));
    assert_eq!(slots_of(&pool, paid.day).await.len(), 2);

    let order_path = format!("/staff/orders/{}", paid.order.id.get());
    baker
        .post(
            &format!("{order_path}/pickup"),
            &[("slot", &markt.to_string())],
        )
        .await
        .redirects_to(&format!("{order_path}?opgeslagen=1"));
    let notices = pickup_moved().await;
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("Markt Vledder"));
    assert!(notices[0].contains("13:00–14:00"));
    assert!(!notices[0].contains("15:00–15:30"));
    assert!(confirmation().await.contains("Markt Vledder"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn bake_day_page_links_the_sick_day_cancel_for_the_owner_only(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let page = format!("/staff/bake-days/{}", day.get());
    let link = format!("href=\"/staff/bake-days/{}/cancel\"", day.get());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let shown = owner.get(&page).await;
    shown.shows(&english("staff-day-cancel-sick"));
    shown.shows(&link);
    let hidden = baker.get(&page).await;
    assert_eq!(hidden.status, StatusCode::OK);
    hidden.lacks(&english("staff-day-cancel-sick"));
    hidden.lacks(&link);

    let mut conn = pool.acquire().await.expect("conn");
    days::cancel(
        &mut conn,
        app.clock.as_ref(),
        day,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .expect("cancel");
    owner.get(&page).await.lacks(&link);

    sqlx::query("UPDATE bake_day SET status = 'done', cancel_message = NULL WHERE id = $1")
        .bind(day.get())
        .execute(&mut *conn)
        .await
        .expect("done");
    drop(conn);
    owner.get(&page).await.lacks(&link);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_cancels_a_bake_day_and_can_run_it_again(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    queue_confirmation(&app, paid.order.id).await;
    let cancel = format!("/staff/bake-days/{}/cancel", paid.day.get());
    let list = format!("/staff/bake-days/{}/orders", paid.day.get());

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    baker
        .get(&list)
        .await
        .lacks(&english("staff-orders-cancel-day"));
    assert_eq!(baker.get(&cancel).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        baker.post(&cancel, &[("bericht", "Ziek")]).await.status,
        StatusCode::FORBIDDEN
    );

    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    owner
        .get(&list)
        .await
        .shows(&english("staff-orders-cancel-day"));
    let page = owner.get(&cancel).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("staff-sick-day-warning"));
    page.shows(&english_money(paid.order.total.cents()));
    let no_token = owner
        .send(
            Request::post(&cancel)
                .header(COOKIE, &owner.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("bericht=Ziek"))
                .expect("request"),
        )
        .await;
    assert_eq!(no_token.status, StatusCode::FORBIDDEN);
    let empty = owner.post(&cancel, &[("bericht", " ")]).await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    empty.shows(&english("staff-sick-day-error-message"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::Paid
    );

    app.mollie.refuse_refunds(true);
    owner
        .post(&cancel, &[("bericht", "Ik ben ziek, sorry!")])
        .await
        .redirects_to(&format!("{cancel}?opgeslagen=1"));
    let mut conn = pool.acquire().await.expect("conn");
    let day = days::get(&mut conn, paid.day).await.expect("day");
    drop(conn);
    assert_eq!(day.status, BakeDayStatus::Cancelled);
    assert_eq!(day.cancel_message.as_deref(), Some("Ik ben ziek, sorry!"));
    let order = stored_order(&pool, paid.order.id).await;
    assert_eq!(order.status, orders::OrderStatus::Cancelled);
    assert_eq!(
        order.cancel_reason,
        Some(orders::CancelReason::DayCancelled)
    );
    let emails = emails_to(&pool, "klant@example.org").await;
    assert!(!emails.iter().any(|(kind, _)| kind == "order_confirmation"));
    let after = owner.get(&cancel).await;
    after.shows(&english("staff-sick-day-cancelled"));
    after.shows("Ik ben ziek, sorry!");
    after.shows(&english("staff-order-refund-failed"));
    after.shows(&english("staff-sick-day-retry"));
    assert!(app.mollie.refunds(&paid.payment).is_empty());

    app.mollie.refuse_refunds(false);
    for _ in 0..2 {
        owner
            .post(&cancel, &[])
            .await
            .redirects_to(&format!("{cancel}?opgeslagen=1"));
    }
    assert_eq!(app.mollie.refunds(&paid.payment), [paid.order.total]);
    owner
        .get(&cancel)
        .await
        .shows(&english("staff-sick-day-all-done"));
    let sick: Vec<_> = emails_to(&pool, "klant@example.org")
        .await
        .into_iter()
        .filter(|(kind, _)| kind == "sick_day_cancelled")
        .collect();
    assert_eq!(sick.len(), 1);
    assert!(sick[0].1.contains("Ik ben ziek, sorry!"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_production_list_adds_extras_to_orders_on_screen_and_as_pdf(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let bread = paid.order.lines[0].product_id;
    let mut conn = pool.acquire().await.expect("conn");
    extras::add(
        &mut conn,
        paid.day,
        bread,
        &ExtraInput {
            qty: 3,
            purpose: Purpose::Freezer,
            note: None,
        },
        &bakedays::NoOrders,
    )
    .await
    .expect("extra");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}/production", paid.day.get());

    let page = baker.get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("production-title"));
    page.shows("Desembrood wit");
    page.shows(&english("production-extra-freezer"));
    page.shows("<td class=\"table-number\">2</td><td class=\"table-number\">3</td>");
    page.shows("<td class=\"table-number\">5</td></tr>");
    page.shows(&format!("href=\"{path}/pdf\""));

    let pdf = baker.get(&format!("{path}/pdf")).await;
    assert_eq!(pdf.status, StatusCode::OK);
    assert_eq!(pdf.header("content-type"), "application/pdf");
    assert_eq!(
        pdf.header("content-disposition"),
        "inline; filename=\"production-list-2026-12-05.pdf\""
    );
    assert!(pdf.text.starts_with("%PDF-"));

    let day_page = baker
        .get(&format!("/staff/bake-days/{}", paid.day.get()))
        .await;
    day_page.shows(&format!("href=\"{path}\""));
    day_page.shows(&format!(
        "href=\"/staff/bake-days/{}/pickup-list\"",
        paid.day.get()
    ));

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    for url in [path.clone(), format!("{path}/pdf")] {
        assert_eq!(
            counter.get(&url).await.status,
            StatusCode::FORBIDDEN,
            "{url}"
        );
    }
    let orders = counter
        .get(&format!("/staff/bake-days/{}/orders", paid.day.get()))
        .await;
    orders.lacks(&format!("href=\"{path}\""));
    orders.shows(&format!(
        "href=\"/staff/bake-days/{}/pickup-list\"",
        paid.day.get()
    ));
    assert_eq!(
        baker.get("/staff/bake-days/999999/production").await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ingredient_needs_show_as_a_shopping_list_with_pdf_and_csv(pool: PgPool) {
    use recipes::{
        DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput,
        RecipeKind, ingredients, recipes as store,
    };

    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let bread = paid.order.lines[0].product_id;
    let mut conn = pool.acquire().await.expect("conn");
    let granola = products::create(
        &mut conn,
        &ProductInput {
            name_nl: "Granola".to_owned(),
            ..sourdough()
        },
    )
    .await
    .expect("product")
    .id;
    for (product, qty) in [(bread, 3), (granola, 4)] {
        extras::add(
            &mut conn,
            paid.day,
            product,
            &ExtraInput {
                qty,
                purpose: Purpose::Freezer,
                note: None,
            },
            &bakedays::NoOrders,
        )
        .await
        .expect("extra");
    }
    let mut ingredient = async |name: &str, role| {
        ingredients::create(
            &mut conn,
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
        .expect("ingredient")
        .id
    };
    let flour = ingredient("Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient("Water", IngredientRole::Water).await;
    let (recipe, version) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Wit".to_owned(),
            kind: RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    store::save_draft(
        &mut conn,
        version.id,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: Pct::from_thousandths(100_000),
                    part: LinePart::Ingredient(flour),
                },
                LineInput {
                    pct: Pct::from_thousandths(80_000),
                    part: LinePart::Ingredient(water),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("lines");
    store::link_product(&mut conn, recipe.id, bread)
        .await
        .expect("link");
    drop(conn);

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let day = format!("/staff/bake-days/{}", paid.day.get());
    let path = format!("{day}/ingredients");
    // 2 ordered + 3 extra × 900 g = 4500 g at 180%.
    let page = baker.get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("needs-title"));
    page.shows("<td>Tarwebloem</td><td class=\"table-number\">2.500 kg</td>");
    page.shows("<td>Water</td><td class=\"table-number\">2.000 kg</td>");
    page.shows("4.500 kg");
    page.shows(&english_with(
        "needs-dough-name",
        &[("recipe", "Wit"), ("version", "1")],
    ));
    page.shows(&english("needs-missing"));
    page.shows("<td>Granola</td><td class=\"table-number\">4</td>");
    page.shows(&english("needs-reason-no-recipe"));
    page.shows(&format!("href=\"{path}/pdf\""));
    page.shows(&format!("href=\"{path}/csv\""));
    page.shows(&format!("href=\"{day}/production\""));

    let pdf = baker.get(&format!("{path}/pdf")).await;
    assert_eq!(pdf.status, StatusCode::OK);
    assert_eq!(pdf.header("content-type"), "application/pdf");
    assert_eq!(
        pdf.header("content-disposition"),
        "inline; filename=\"shopping-list-2026-12-05.pdf\""
    );
    assert!(pdf.text.starts_with("%PDF-"));

    let csv = baker.get(&format!("{path}/csv")).await;
    assert_eq!(csv.status, StatusCode::OK);
    assert_eq!(csv.header("content-type"), "text/csv; charset=utf-8");
    assert_eq!(
        csv.header("content-disposition"),
        "attachment; filename=\"shopping-list-2026-12-05.csv\""
    );
    assert!(
        csv.text.contains("Tarwebloem;2500\r\nWater;2000\r\n"),
        "{}",
        csv.text
    );
    assert!(csv.text.contains("Granola, 4 pieces"), "{}", csv.text);

    baker.get(&day).await.shows(&format!("href=\"{path}\""));
    baker
        .get(&format!("{day}/production"))
        .await
        .shows(&format!("href=\"{path}\""));

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    for url in [path.clone(), format!("{path}/pdf"), format!("{path}/csv")] {
        assert_eq!(
            counter.get(&url).await.status,
            StatusCode::FORBIDDEN,
            "{url}"
        );
    }
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    assert_eq!(owner.get(&path).await.status, StatusCode::OK);
    for url in [
        "/staff/bake-days/999999/ingredients",
        "/staff/bake-days/999999/ingredients/pdf",
        "/staff/bake-days/999999/ingredients/csv",
    ] {
        assert_eq!(baker.get(url).await.status, StatusCode::NOT_FOUND, "{url}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn summary_separates_pickup_counts_from_owner_metrics(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let path = format!("/staff/bake-days/{}/summary", paid.day.get());
    let owner = client(&app, "Owner", Role::Owner).await;
    let baker = client(&app, "Baker", Role::Baker).await;
    let counter = client(&app, "Counter", Role::Counter).await;
    let page = owner.get(&path).await;
    page.shows(&english("summary-metrics"));
    page.shows(&english("summary-untracked"));
    page.shows(&english("summary-unlimited"));
    page.lacks("Test Klant");
    let view = baker.get(&path).await;
    view.shows(&english("summary-uncollected"));
    view.lacks(&english("summary-metrics"));
    assert_eq!(counter.get(&path).await.status, StatusCode::FORBIDDEN);
    assert_eq!(counter.post(&path, &[]).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        counter.post(&format!("{path}/finish"), &[]).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_counter_ticks_off_pickups_on_the_pickup_list_and_can_undo(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let list = format!("/staff/bake-days/{}/pickup-list", paid.day.get());
    let n = paid.order.id.get();
    let card = format!("bestelling-{n}");
    let tick = format!("{list}/{n}/picked-up");
    let undo = format!("{list}/{n}/undo");

    let page = counter.get(&list).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("pickup-list-title"));
    page.shows("Test Klant");
    page.shows(&paid.order.number.to_string());
    page.shows("2× Desembrood wit");
    page.shows(&english("pickup-list-status-paid"));
    page.shows("Markt Vledder");
    page.shows(&english("pickup-list-empty"));
    page.shows(&format!("id=\"{card}\""));
    page.shows(&format!("action=\"{tick}\""));
    page.shows(&format!("href=\"{list}/pdf\""));

    counter
        .post(&tick, &[])
        .await
        .redirects_to(&format!("{list}?opgeslagen=1#{card}"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::PickedUp
    );
    counter
        .post(&tick, &[])
        .await
        .redirects_to(&format!("{list}?opgeslagen=1#{card}"));

    let undone = counter.htmx(&undo, &[]).await;
    assert_eq!(undone.status, StatusCode::OK);
    undone.shows(&format!("id=\"{card}\""));
    undone.shows(&format!("action=\"{tick}\""));
    undone.shows(&english("saved"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::Paid
    );

    let ticked = counter.htmx(&tick, &[]).await;
    assert_eq!(ticked.status, StatusCode::OK);
    ticked.shows(&format!("action=\"{undo}\""));
    ticked.shows(&english("pickup-list-status-picked-up"));

    let history = counter.get(&format!("/staff/orders/{n}")).await;
    history.shows(&english("staff-order-action-picked_up_undone"));

    let pdf = counter.get(&format!("{list}/pdf")).await;
    assert_eq!(pdf.status, StatusCode::OK);
    assert_eq!(pdf.header("content-type"), "application/pdf");
    assert_eq!(
        pdf.header("content-disposition"),
        "inline; filename=\"pickup-list-2026-12-05.pdf\""
    );
    assert!(pdf.text.starts_with("%PDF-"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn pickup_ticks_need_the_token_and_an_order_of_that_day(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = format!("/staff/bake-days/{}/pickup-list", paid.day.get());
    let n = paid.order.id.get();
    for action in ["picked-up", "undo"] {
        let reply = baker
            .send(
                Request::post(format!("{list}/{n}/{action}"))
                    .header(COOKIE, &baker.cookie)
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{action}");
    }
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::Paid
    );

    let other = saturday_after(&pool).await;
    let elsewhere = format!("/staff/bake-days/{}/pickup-list/{n}/picked-up", other.get());
    assert_eq!(
        baker.post(&elsewhere, &[]).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        baker
            .post(&format!("{list}/999999/picked-up"), &[])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::Paid
    );
}

/// A paid order of one loaf of `paid`'s bread in `slot` of `day`, for `name`.
async fn paid_by(
    app: &App,
    paid: &PaidOrder,
    day: BakeDayId,
    slot: domain::PickupSlotId,
    name: &str,
    email: &str,
) -> orders::Order {
    let mut conn = app.pool.acquire().await.expect("conn");
    let mut cart = orders::Cart::new(day);
    cart.set(paid.order.lines[0].product_id, 1, None)
        .expect("cart");
    let order = orders::checkout(
        &mut conn,
        app.clock.as_ref(),
        &cart,
        &orders::CustomerInput {
            email: email.to_owned(),
            name: name.to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        slot,
        orders::OrderedBy::Guest,
    )
    .await
    .expect("order");
    let payment = pay_at_mollie(app, &order).await;
    orders::mark_paid(
        &mut conn,
        app.clock.as_ref(),
        order.id,
        &orders::PaymentReceived {
            reference: payment.to_string(),
            amount: order.total,
        },
    )
    .await
    .expect("paid");
    order
}

/// The pickup list of [`paid_order`] with three more orders: Anna Jansen and Zoë Çelik
/// next to Test Klant in the first slot, Bram Brink alone at Markt Vledder.
struct Counter {
    paid: PaidOrder,
    list: String,
    slot: domain::PickupSlotId,
    anna: orders::Order,
    zoe: orders::Order,
    bram: orders::Order,
}

async fn busy_counter(app: &App) -> Counter {
    let paid = paid_order(app).await;
    let slot = paid.order.pickup_slot_id;
    let day = paid.day;
    let anna = paid_by(app, &paid, day, slot, "Anna Jansen", "anna@example.org").await;
    let zoe = paid_by(app, &paid, day, slot, "Zoë Çelik", "zoe@example.org").await;
    let bram = paid_by(
        app,
        &paid,
        day,
        paid.markt_slot,
        "Bram Brink",
        "bram@example.org",
    )
    .await;
    Counter {
        list: format!("/staff/bake-days/{}/pickup-list", day.get()),
        paid,
        slot,
        anna,
        zoe,
        bram,
    }
}

fn picked_up_of(done: &str, total: &str) -> String {
    english_with("pickup-list-progress", &[("done", done), ("total", total)])
}

fn card_of(order: &orders::Order) -> String {
    format!("id=\"bestelling-{}\"", order.id.get())
}

#[track_caller]
fn position(reply: &Reply, text: &str) -> usize {
    reply
        .text
        .find(text)
        .unwrap_or_else(|| panic!("expected {text:?} in:\n{}", reply.text))
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pickup_list_counts_pickups_per_slot_and_for_the_drop(pool: PgPool) {
    let app = app(pool.clone());
    let c = busy_counter(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let all = "id=\"voortgang\"";
    let slot = format!("id=\"voortgang-{}\"", c.slot.get());
    let markt = format!("id=\"voortgang-{}\"", c.paid.markt_slot.get());

    let page = counter.get(&c.list).await;
    page.shows(&format!("{all}>{}<", picked_up_of("0", "4")));
    page.shows(&format!("{slot}>{}<", picked_up_of("0", "3")));
    page.shows(&format!("{markt}>{}<", picked_up_of("0", "1")));
    assert!(position(&page, "id=\"resultaten\"") < position(&page, all));
    page.shows("hx-disabled-elt=\"find button[type=submit]\"");

    let n = c.anna.id.get();
    let ticked = counter
        .htmx(&format!("{}/{n}/picked-up", c.list), &[])
        .await;
    assert_eq!(ticked.status, StatusCode::OK);
    ticked.shows(&format!(
        "hx-select-oob=\"#voortgang, #voortgang-{}\"",
        c.slot.get()
    ));
    ticked.shows(&format!("{all}>{}<", picked_up_of("1", "4")));
    ticked.shows(&format!("{slot}>{}<", picked_up_of("1", "3")));
    ticked.shows(&format!("{markt}>{}<", picked_up_of("0", "1")));

    let reloaded = counter.get(&c.list).await;
    reloaded.shows(&format!("{all}>{}<", picked_up_of("1", "4")));
    reloaded.shows(&format!("{slot}>{}<", picked_up_of("1", "3")));

    let undone = counter.htmx(&format!("{}/{n}/undo", c.list), &[]).await;
    assert_eq!(undone.status, StatusCode::OK);
    undone.shows(&format!("{all}>{}<", picked_up_of("0", "4")));
    undone.shows(&format!("{slot}>{}<", picked_up_of("0", "3")));

    let m = c.bram.id.get();
    counter
        .post(&format!("{}/{m}/picked-up", c.list), &[])
        .await
        .redirects_to(&format!("{}?opgeslagen=1#bestelling-{m}", c.list));
    let plain = counter.get(&c.list).await;
    plain.shows(&format!("{all}>{}<", picked_up_of("1", "4")));
    plain.shows(&format!("{slot}>{}<", picked_up_of("0", "3")));
    plain.shows(&format!("{markt}>{}<", picked_up_of("1", "1")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn picked_up_orders_look_done_and_sort_after_the_open_ones(pool: PgPool) {
    let app = app(pool.clone());
    let c = busy_counter(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let anna = card_of(&c.anna);
    let klant = card_of(&c.paid.order);
    let zoe = card_of(&c.zoe);

    let before = counter.get(&c.list).await;
    assert!(position(&before, &anna) < position(&before, &klant));
    assert!(position(&before, &klant) < position(&before, &zoe));
    before.lacks("pickup-done");
    before.shows(&format!(
        "<span class=\"pill\">{}</span>",
        english("pickup-list-status-paid")
    ));
    before.shows("hx-disabled-elt=\"find button[type=submit]\"");

    let n = c.anna.id.get();
    let ticked = counter
        .htmx(&format!("{}/{n}/picked-up", c.list), &[])
        .await;
    ticked.shows(&format!(
        "<article {anna} class=\"pickup-card pickup-done\">"
    ));

    let after = counter.get(&c.list).await;
    after.shows(&format!(
        "<article {anna} class=\"pickup-card pickup-done\">"
    ));
    after.shows(&format!("<article {klant} class=\"pickup-card\">"));
    after.shows(&format!(
        "<span class=\"pill pill-ok\">{}</span>",
        english("pickup-list-status-picked-up")
    ));
    assert!(position(&after, &klant) < position(&after, &zoe));
    assert!(position(&after, &zoe) < position(&after, &anna));
    assert!(position(&after, &anna) < position(&after, &card_of(&c.bram)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pickup_list_searches_this_drop_by_name_and_order_number(pool: PgPool) {
    let app = app(pool.clone());
    let c = busy_counter(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;

    let mut conn = pool.acquire().await.expect("conn");
    let other = saturday_after(&pool).await;
    range::set_product(
        &mut conn,
        other,
        &BakeDayProduct {
            product_id: c.paid.order.lines[0].product_id,
            max_qty: None,
        },
    )
    .await
    .expect("range");
    let stored = days::get(&mut conn, other).await.expect("day");
    days::update_schedule(
        &mut conn,
        other,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-11-20T08:00:00Z")),
            cutoff_at: stored.cutoff_at,
        },
    )
    .await
    .expect("schedule");
    days::open(&mut conn, app.clock.as_ref(), other, Actor::System("test"))
        .await
        .expect("open");
    let other_slot = days::list_slots(&mut conn, other).await.expect("slots")[0].id;
    drop(conn);
    let elsewhere = paid_by(
        &app,
        &c.paid,
        other,
        other_slot,
        "Anna Elders",
        "elders@example.org",
    )
    .await;

    let n = c.anna.id.get();
    counter
        .post(&format!("{}/{n}/picked-up", c.list), &[])
        .await
        .redirects_to(&format!("{}?opgeslagen=1#bestelling-{n}", c.list));

    let page = counter.get(&c.list).await;
    page.shows(&format!("hx-get=\"{}\"", c.list));
    page.shows("id=\"resultaten\"");

    let by_part = counter.get(&format!("{}?q=JANS", c.list)).await;
    assert_eq!(by_part.status, StatusCode::OK);
    by_part.shows(&card_of(&c.anna));
    by_part.lacks(&card_of(&c.paid.order));
    by_part.lacks(&card_of(&c.zoe));
    by_part.lacks(&card_of(&c.bram));
    by_part.lacks(&format!("id=\"voortgang-{}\"", c.paid.markt_slot.get()));
    by_part.shows(&english_count("search-count", 1));
    by_part.shows(&format!("id=\"voortgang\">{}<", picked_up_of("1", "4")));
    by_part.shows(&format!(
        "id=\"voortgang-{}\">{}<",
        c.slot.get(),
        picked_up_of("1", "3")
    ));

    let accents = counter.get(&format!("{}?q=zoe+CELIK", c.list)).await;
    accents.shows(&card_of(&c.zoe));
    accents.lacks(&card_of(&c.anna));

    let number = c.paid.order.number.to_string();
    let by_number = counter
        .get(&format!("{}?q={}", c.list, encode(&number)))
        .await;
    by_number.shows(&card_of(&c.paid.order));
    by_number.lacks(&card_of(&c.anna));
    by_number.lacks(&card_of(&c.zoe));

    let only_here = counter.get(&format!("{}?q=anna", c.list)).await;
    only_here.shows(&card_of(&c.anna));
    only_here.lacks(&card_of(&elsewhere));
    only_here.lacks("Anna Elders");
    only_here.lacks(&elsewhere.number.to_string());

    sqlx::query("UPDATE pickup_slot SET starts_at = '2026-12-11 23:15:00+00', ends_at = '2026-12-11 23:45:00+00' WHERE id = $1")
        .bind(c.slot.get())
        .execute(&pool)
        .await
        .expect("move Saturday pickup to just after local midnight the following week");
    let pickups = counter.get("/staff/pickups?date=2026-12-12&q=anna").await;
    pickups.shows(&card_of(&c.anna));
    pickups.shows(&card_of(&elsewhere));
    pickups.lacks(&card_of(&c.zoe));
    pickups.lacks(&card_of(&c.bram));
    pickups.shows(&picked_up_of("1", "4"));
    let left = counter
        .get("/staff/pickups?date=2026-12-12&q=anna&remaining=ja")
        .await;
    left.lacks(&card_of(&c.anna));
    left.shows(&card_of(&elsewhere));
    let earlier = counter.get("/staff/pickups?date=2026-12-11").await;
    earlier.lacks(&card_of(&c.anna));
    earlier.lacks(&card_of(&elsewhere));
    let old = counter.get("/staff/pickups?date=2026-12-05").await;
    old.lacks(&card_of(&c.anna));
    old.shows(&card_of(&c.bram));
    old.shows("Markt Vledder");
    let picked_up = format!(
        "{}/{}/picked-up?date=2026-12-05&remaining=ja",
        c.list,
        c.bram.id.get()
    );
    let undo = format!(
        "{}/{}/undo?date=2026-12-05&remaining=ja",
        c.list,
        c.bram.id.get()
    );
    let ticked = counter.htmx(&picked_up, &[]).await;
    ticked.shows(&english("lists-undo"));
    ticked.shows(&picked_up_of("1", "1"));
    let remaining = counter
        .get("/staff/pickups?date=2026-12-05&remaining=ja")
        .await;
    remaining.lacks(&card_of(&c.bram));
    remaining.shows(&english("pickup-list-no-remaining"));
    let undone = counter.htmx(&undo, &[]).await;
    undone.shows(&card_of(&c.bram));
    undone.shows(&picked_up_of("0", "1"));

    let none = counter.get(&format!("{}?q=nobody", c.list)).await;
    assert_eq!(none.status, StatusCode::OK);
    none.shows(&english_with("search-none", &[("q", "nobody")]));
    none.shows(&format!(
        "<a href=\"{}\">{}</a>",
        c.list,
        english("pickup-list-search-clear")
    ));
    none.lacks(&card_of(&c.paid.order));
    none.shows(&format!("id=\"voortgang\">{}<", picked_up_of("1", "4")));

    let anonymous = Client {
        app: &app,
        cookie: String::new(),
        token: String::new(),
    };
    let refused = anonymous.get(&format!("{}?q=anna", c.list)).await;
    assert_eq!(refused.status, StatusCode::SEE_OTHER);
    assert_eq!(refused.header("location"), "/staff/login");
}

/// A draft drop on Saturday 12 December.
async fn saturday_after(pool: &PgPool) -> BakeDayId {
    let mut conn = pool.acquire().await.expect("conn");
    days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 12),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .expect("bake day")
    .id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn refused_pickup_ticks_say_why(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let list = format!("/staff/bake-days/{}/pickup-list", paid.day.get());

    let mut conn = pool.acquire().await.expect("conn");
    let mut cart = orders::Cart::new(paid.day);
    cart.set(paid.order.lines[0].product_id, 1, None)
        .expect("cart");
    let pending = orders::checkout(
        &mut conn,
        app.clock.as_ref(),
        &cart,
        &orders::CustomerInput {
            email: "later@example.org".to_owned(),
            name: "Late Klant".to_owned(),
            phone: None,
            marketing_opt_in: false,
        },
        paid.order.pickup_slot_id,
        orders::OrderedBy::Guest,
    )
    .await
    .expect("order");
    drop(conn);
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let off_list = counter
        .htmx(&format!("{list}/{}/picked-up", pending.id.get()), &[])
        .await;
    assert_eq!(off_list.status, StatusCode::OK);
    assert_eq!(off_list.header("hx-retarget"), "#status");
    assert_eq!(off_list.header("hx-reselect"), "#status");
    off_list.shows(&english("staff-order-error-status"));

    let n = paid.order.id.get();
    counter
        .post(&format!("{list}/{n}/picked-up"), &[])
        .await
        .redirects_to(&format!("{list}?opgeslagen=1#bestelling-{n}"));
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    owner
        .post(
            &format!("/staff/bake-days/{}/cancel", paid.day.get()),
            &[("bericht", "Ik ben ziek, sorry!")],
        )
        .await;
    let undo = counter.post(&format!("{list}/{n}/undo"), &[]).await;
    assert_eq!(undo.status, StatusCode::UNPROCESSABLE_ENTITY);
    undo.shows(&english("staff-order-error-day"));
    assert_eq!(
        stored_order(&pool, paid.order.id).await.status,
        orders::OrderStatus::PickedUp
    );
}

/// A paid order of two loaves (€ 13,00) on a drop for the Voedselbank.
async fn charity_order(app: &App) -> (CharityId, PaidOrder) {
    let mut conn = app.pool.acquire().await.expect("conn");
    let charity = charities::create(
        &mut conn,
        &CharityInput {
            name: "Voedselbank".to_owned(),
            url: "https://example.org".to_owned(),
            ..CharityInput::default()
        },
    )
    .await
    .expect("charity")
    .id;
    drop(conn);
    (charity, paid_order_for(app, Some(charity)).await)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_opens_the_reports(pool: PgPool) {
    let app = app(pool.clone());
    let (charity, _) = charity_order(&app).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let payout = format!("/staff/reports/payouts/{}", charity.get());
    let pages = [
        "/staff/reports",
        "/staff/reports/sales",
        "/staff/reports/sales.csv",
        "/staff/reports/pay-what-you-want.csv",
        "/staff/reports/average-paid",
        "/staff/reports/average-paid.csv",
        "/staff/reports/average-paid/drops.csv",
        "/staff/reports/donations",
        "/staff/reports/donations/drops.csv",
        "/staff/reports/donations/charities.csv",
        "/staff/reports/contribution",
        "/staff/reports/payouts",
        payout.as_str(),
    ];
    for url in pages {
        for who in [&baker, &counter] {
            assert_eq!(who.get(url).await.status, StatusCode::FORBIDDEN, "{url}");
        }
        assert_eq!(owner.get(url).await.status, StatusCode::OK, "{url}");
    }
    owner
        .get("/staff/reports")
        .await
        .shows("href=\"/staff/reports/sales\"");
    for url in [
        format!("{payout}/transfers"),
        "/staff/reports/contribution/costs".to_owned(),
    ] {
        assert_eq!(
            baker.post(&url, &[]).await.status,
            StatusCode::FORBIDDEN,
            "{url}"
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_sales_report_shows_btw_per_month_and_exports_csv(pool: PgPool) {
    let app = app(pool.clone());
    paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    let page = owner.get("/staff/reports/sales").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows("value=\"2026-01-01\"");
    page.shows("value=\"2026-12-31\"");
    page.shows(&english_money(1300));
    page.shows(&english_money(107));
    page.shows(&english_money(1193));
    page.shows("href=\"/staff/reports/sales.csv?van=2026-01-01&tot=2026-12-31&per=maand\"");
    page.shows(&english("reports-pwyw-note"));
    page.shows("href=\"/staff/reports/average-paid?van=2026-01-01&tot=2026-12-31\"");

    let days = owner
        .get("/staff/reports/sales?van=2026-11-01&tot=2026-11-30&per=dag")
        .await;
    days.shows("24 Nov 2026");

    let csv = owner
        .get("/staff/reports/sales.csv?van=2026-11-01&tot=2026-11-30&per=maand")
        .await;
    assert_eq!(csv.status, StatusCode::OK);
    assert_eq!(csv.header("content-type"), "text/csv; charset=utf-8");
    assert_eq!(
        csv.header("content-disposition"),
        "attachment; filename=\"omzet-2026-11-01-2026-11-30.csv\""
    );
    csv.shows("Van;Tot en met;BTW-tarief");
    csv.shows("13,00;1,07;11,93");

    let wrong = owner
        .get("/staff/reports/sales?van=gisteren&tot=2026-01-01")
        .await;
    assert_eq!(wrong.status, StatusCode::OK);
    wrong.shows(&english("reports-error-date"));
    let backwards = owner
        .get("/staff/reports/sales?van=2026-12-01&tot=2026-01-01")
        .await;
    backwards.shows(&english("reports-error-order"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_average_paid_report_shows_products_and_drops(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    owner
        .get("/staff/reports")
        .await
        .shows("href=\"/staff/reports/average-paid\"");
    let page = owner.get("/staff/reports/average-paid").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("reports-average-paid-title"));
    page.shows("value=\"2026-01-01\"");
    page.shows("Desembrood wit");
    page.shows(&english_money(650));
    page.shows(&format!(
        "<a href=\"/staff/bake-days/{}\">5 Dec 2026</a>",
        paid.day.get()
    ));
    page.shows("href=\"/staff/reports/average-paid.csv?van=2026-01-01&tot=2026-12-31\"");
    page.shows("href=\"/staff/reports/average-paid/drops.csv?van=2026-01-01&tot=2026-12-31\"");

    let before = owner
        .get("/staff/reports/average-paid?van=2026-01-01&tot=2026-12-04")
        .await;
    before.shows(&english("reports-empty"));
    before.lacks("Desembrood wit");

    let csv = owner.get("/staff/reports/average-paid.csv").await;
    assert_eq!(csv.status, StatusCode::OK);
    assert_eq!(csv.header("content-type"), "text/csv; charset=utf-8");
    assert_eq!(
        csv.header("content-disposition"),
        "attachment; filename=\"gemiddeld-betaald-2026-01-01-2026-12-31.csv\""
    );
    csv.shows("Product;Aantal;Gemiddeld betaald");
    csv.shows("Desembrood wit;2;6,50;;6,50;6,50");
    let drops = owner.get("/staff/reports/average-paid/drops.csv").await;
    assert_eq!(
        drops.header("content-disposition"),
        "attachment; filename=\"gemiddeld-betaald-per-drop-2026-01-01-2026-12-31.csv\""
    );
    drops.shows("05-12-2026;Desembrood wit;2;6,50;;6,50;6,50");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_bread_drop_shows_its_money_and_average_paid(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", paid.day.get());

    let page = owner.get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("day-paid-title"));
    page.shows(&english("day-paid-sales"));
    page.shows(&english("day-paid-to-charities"));
    page.shows(&english_money(1300));
    page.shows("id=\"betaald-gemiddeld-caption\"");
    page.shows(&english_money(650));
    page.lacks(&english("day-paid-on-account"));
    page.shows("href=\"/staff/reports/average-paid?van=2026-12-05&tot=2026-12-05\"");
    page.shows("href=\"/staff/reports/donations?van=2026-12-05&tot=2026-12-05\"");

    let hidden = baker.get(&path).await;
    assert_eq!(hidden.status, StatusCode::OK, "{}", hidden.text);
    hidden.lacks(&english("day-paid-title"));
    hidden.lacks("/staff/reports/");

    let business: i64 = sqlx::query_scalar(
        r#"INSERT INTO "order" (number_year, number_seq, customer_id, customer_name, bake_day_id,
            pickup_slot_id, channel, payment_mode, status, total_cents, created_at)
        SELECT number_year, number_seq + 1000, customer_id, customer_name, bake_day_id,
            pickup_slot_id, 'manual', 'on_account', 'confirmed', 1950, created_at
        FROM "order" WHERE id = $1 RETURNING id"#,
    )
    .bind(paid.order.id.get())
    .fetch_one(&pool)
    .await
    .expect("order on account");
    sqlx::query(
        "INSERT INTO order_line (order_id, product_id, qty, unit_price_cents, vat_rate)
        SELECT $2, product_id, 3, unit_price_cents, vat_rate FROM order_line WHERE order_id = $1",
    )
    .bind(paid.order.id.get())
    .bind(business)
    .execute(&pool)
    .await
    .expect("line on account");
    let with_business = owner.get(&path).await;
    with_business.shows(&english("day-paid-on-account"));
    with_business.shows(&english_money(1950));
    with_business.shows(&english_money(3250));
    with_business.shows("Desembrood wit</td><td class=\"table-number\">2</td>");

    sqlx::query("UPDATE payment SET refunded_cents = amount_cents WHERE order_id = $1")
        .bind(paid.order.id.get())
        .execute(&pool)
        .await
        .expect("refund");
    let refunded = owner.get(&path).await;
    refunded.shows(&english("day-paid-refunds"));
    refunded.lacks("id=\"betaald-gemiddeld-caption\"");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_bread_drop_without_orders_has_no_money_card(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday_for(&pool, None).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner.get(&format!("/staff/bake-days/{}", day.get())).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.lacks(&english("day-paid-title"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn donation_reports_show_drops_charities_and_charts(pool: PgPool) {
    let app = app(pool.clone());
    charity_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    let page = owner.get("/staff/reports/donations").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows("Voedselbank");
    page.shows(&english_money(1300));
    page.shows("<svg class=\"chart-svg\"");
    page.shows(&english("reports-donations-drops-chart"));
    page.shows("class=\"chart-bar\" x=\"0\" y=\"26\" width=\"480\"");
    page.shows(&format!("<li>5 Dec 2026: {}</li>", english_money(1300)));

    let drops = owner.get("/staff/reports/donations/drops.csv").await;
    assert_eq!(drops.header("content-type"), "text/csv; charset=utf-8");
    drops.shows("05-12-2026;Voedselbank;1;13,00;0,00;13,00;13,00;0,00;0,00");
    let charities = owner.get("/staff/reports/donations/charities.csv").await;
    charities.shows("Voedselbank;13,00;13,00;0,00;13,00");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_records_a_transfer_of_the_amount_due(pool: PgPool) {
    let app = app(pool.clone());
    let (charity, _) = charity_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    let today = owner.get("/staff/reports/payouts").await;
    today.shows("value=\"2026-11-24\"");
    let list = owner
        .get("/staff/reports/payouts?van=2026-01-01&tot=2026-12-31")
        .await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text);
    list.shows("Voedselbank");
    list.shows(&english_money(1300));
    let detail_path = format!("/staff/reports/payouts/{}", charity.get());
    list.shows(&format!(
        "href=\"{detail_path}?van=2026-01-01&tot=2026-12-31\""
    ));

    let detail = owner
        .get(&format!("{detail_path}?van=2026-01-01&tot=2026-12-31"))
        .await;
    assert_eq!(detail.status, StatusCode::OK);
    detail.shows("value=\"13.00\"");
    detail.shows(&english("reports-prepare"));
    detail.lacks("name=\"bank_reference\"");
    let transfers = format!("{detail_path}/transfers");
    let prepare = |amount: &'static str| {
        vec![
            ("van", "2026-01-01"),
            ("tot", "2026-12-31"),
            ("step", "prepare"),
            ("amount", amount),
        ]
    };
    let wrong = owner.post(&transfers, &prepare("12.00")).await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english_with(
        "reports-error-amount",
        &[("due", &english_money(1300))],
    ));
    let mut early = prepare("13.00");
    early[1] = ("tot", "2026-12-01");
    let before_the_drop = owner.post(&transfers, &early).await;
    assert_eq!(before_the_drop.status, StatusCode::UNPROCESSABLE_ENTITY);
    before_the_drop.shows(&english("reports-nothing-due"));
    assert_eq!(
        owner.post(&transfers, &prepare("13.00")).await.status,
        StatusCode::SEE_OTHER
    );
    let prepared = owner
        .get(&format!("{detail_path}?van=2026-01-01&tot=2026-12-31"))
        .await;
    prepared.shows(&english("reports-transfer-title"));
    let draft: i64 = sqlx::query_scalar("SELECT id FROM prepared_transfer")
        .fetch_one(&pool)
        .await
        .unwrap();
    let draft = draft.to_string();
    prepared.shows(&format!("name=\"prepared\" value=\"{draft}\""));
    let fields = |amount: &'static str, reference: &'static str| {
        vec![
            ("van", "2026-01-01"),
            ("tot", "2026-12-31"),
            ("amount", amount),
            ("transferred_on", "2026-11-24"),
            ("bank_reference", reference),
            ("prepared", draft.as_str()),
        ]
    };

    let no_token = owner
        .send(
            Request::post(&transfers)
                .header(COOKIE, &owner.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("amount=13%2C00"))
                .expect("request"),
        )
        .await;
    assert_eq!(no_token.status, StatusCode::FORBIDDEN);

    let wrong = owner.post(&transfers, &fields("12,00", "BVW-1")).await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english_with(
        "reports-error-amount",
        &[("due", &english_money(1300))],
    ));
    let mut future = fields("13,00", "BVW-1");
    future[3] = ("transferred_on", "2026-11-25");
    let future = owner.post(&transfers, &future).await;
    assert_eq!(future.status, StatusCode::UNPROCESSABLE_ENTITY);
    future.shows(&english("reports-error-future"));
    let mut garbled = fields("13,00", "BVW-1");
    garbled[1] = ("tot", "kerst");
    let bad_period = owner.post(&transfers, &garbled).await;
    assert_eq!(bad_period.status, StatusCode::UNPROCESSABLE_ENTITY);
    bad_period.shows(&english("reports-error-period"));
    let no_reference = owner.post(&transfers, &fields("13,00", " ")).await;
    assert_eq!(no_reference.status, StatusCode::UNPROCESSABLE_ENTITY);
    no_reference.shows(&english("reports-error-reference"));

    owner
        .post(&transfers, &fields("13,00", "BVW-1"))
        .await
        .redirects_to(&format!(
            "{detail_path}?van=2026-01-01&tot=2026-12-31&opgeslagen=1"
        ));
    let after = owner
        .get(&format!("{detail_path}?van=2026-01-01&tot=2026-12-31"))
        .await;
    after.shows("BVW-1");
    after.shows("24 Nov 2026");
    after.shows(&english("reports-nothing-due"));

    let again = owner.post(&transfers, &fields("13,00", "BVW-2")).await;
    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);
    again.shows(&english("reports-nothing-due"));
    assert_eq!(
        owner.get("/staff/reports/payouts/999999").await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_contribution_shows_what_the_bakery_covers(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let costs = "/staff/reports/contribution/costs";
    let day = paid.day.get().to_string();

    let page = owner.get("/staff/reports/contribution").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english_money(107));
    page.shows(&english_count("reports-unknown-fees", 1));
    page.shows("Desembrood wit");

    let wrong = owner
        .post(
            costs,
            &[
                ("bake_day_id", &day),
                ("kind", "packaging"),
                ("amount", "nul"),
            ],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("reports-error-cost"));

    owner
        .post(
            costs,
            &[
                ("bake_day_id", &day),
                ("kind", "packaging"),
                ("amount", "2,50"),
                ("note", "zakken"),
            ],
        )
        .await
        .redirects_to("/staff/reports/contribution?van=2026-01-01&tot=2026-12-31&opgeslagen=1");
    let after = owner.get("/staff/reports/contribution").await;
    after.shows(&english_money(250));
    after.shows(&english_money(357));
    after.lacks(&english_with(
        "reports-per-euro",
        &[("amount", &english_money(27))],
    ));
    sqlx::query("UPDATE payment SET fee_cents = 0")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE product SET estimated_cost_cents = 0")
        .execute(&pool)
        .await
        .unwrap();
    let complete = owner.get("/staff/reports/contribution").await;
    complete.shows(&english_with(
        "reports-per-euro",
        &[("amount", &english_money(27))],
    ));
}

/// An open drop on Saturday 5 December with the approved sourdough (€ 6,50, 9%) on its range.
async fn open_drop(app: &App) -> (BakeDayId, ProductId) {
    let pool = &app.pool;
    company_details(pool).await;
    let day = saturday(pool).await;
    let bread = product(pool).await;
    let approver = staff(pool, "Keurder Karin", Role::Owner).await;
    let mut conn = pool.acquire().await.expect("conn");
    products::approve_allergens(
        &mut conn,
        bread,
        &sourdough().allergen_info,
        0,
        approver.id,
        app.clock.as_ref(),
    )
    .await
    .expect("approve");
    catalog::company::approve_kitchen_may_contain(
        &mut conn,
        &std::collections::BTreeSet::new(),
        approver.id,
        app.clock.as_ref(),
    )
    .await
    .expect("approve the kitchen list");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(10),
        },
    )
    .await
    .expect("range");
    let stored = days::get(&mut conn, day).await.expect("day");
    days::update_schedule(
        &mut conn,
        day,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts("2026-11-20T08:00:00Z")),
            cutoff_at: stored.cutoff_at,
        },
    )
    .await
    .expect("schedule");
    days::open(&mut conn, app.clock.as_ref(), day, Actor::System("test"))
        .await
        .expect("open");
    (day, bread)
}

fn business_form<'a>(extra: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut fields = vec![
        ("contact_email", "inkoop@dehoek.example"),
        ("contact_name", "Inkoop De Hoek"),
        ("company_name", "Café De Hoek"),
        ("kvk", "12345678"),
        ("btw_id", "NL123456789B01"),
        ("invoice_address", "Dorpsstraat 1, 8382 AA Frederiksoord"),
        ("invoice_email", "factuur@dehoek.example"),
        ("on_account_allowed", "ja"),
    ];
    fields.retain(|(name, _)| !extra.iter().any(|(other, _)| other == name));
    fields.extend_from_slice(extra);
    fields
}

/// Opens the account through Nieuw and returns its page.
async fn business_account(owner: &Client<'_>) -> String {
    let id = owner
        .post("/staff/business-accounts/new", &business_form(&[]))
        .await
        .opens_new("/staff/business-accounts");
    format!("/staff/business-accounts/{id}")
}

/// Where one field of a business account's page saves (ADR 0056).
fn account_field(page: &str, field: &str) -> String {
    format!("{page}/veld/{field}")
}

async fn stored_account(pool: &PgPool, page: &str) -> reports::invoices::BusinessAccount {
    let id: i64 = page
        .rsplit('/')
        .next()
        .and_then(|id| id.parse().ok())
        .expect("account id");
    let mut conn = pool.acquire().await.expect("conn");
    reports::invoices::account_by_id(&mut conn, domain::BusinessAccountId::new(id))
        .await
        .expect("account")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_manages_business_accounts_and_invoices(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;

    let without_token = owner
        .send(
            Request::post("/staff/business-accounts/new")
                .header(COOKIE, &owner.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("company_name=X"))
                .expect("request"),
        )
        .await;
    assert_eq!(without_token.status, StatusCode::FORBIDDEN);
    assert_eq!(
        baker
            .post("/staff/business-accounts/new", &business_form(&[]))
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    let account = business_account(&owner).await;
    let invoice = format!("{account}/invoice");
    let csv = format!("{account}/invoice.csv");
    let pdf = format!("{account}/invoice.pdf");
    for download in [&csv, &pdf] {
        assert_eq!(
            owner.get(&format!("{download}?van=gisteren")).await.status,
            StatusCode::BAD_REQUEST
        );
    }
    let list = baker.get("/staff/business-accounts").await;
    assert_eq!(list.status, StatusCode::OK);
    list.shows(&format!("href=\"{account}/order\""));
    list.lacks(&format!("href=\"{account}\""));
    list.lacks("href=\"/staff/business-accounts/new\"");
    assert_eq!(
        counter.get("/staff/business-accounts").await.status,
        StatusCode::FORBIDDEN
    );
    owner
        .get("/staff/business-accounts")
        .await
        .shows(&format!("href=\"{account}/invoice\""));
    for url in [
        "/staff/business-accounts/new",
        account.as_str(),
        invoice.as_str(),
        csv.as_str(),
        pdf.as_str(),
    ] {
        for who in [&baker, &counter] {
            assert_eq!(who.get(url).await.status, StatusCode::FORBIDDEN, "{url}");
        }
        assert_eq!(owner.get(url).await.status, StatusCode::OK, "{url}");
    }
    for url in [
        account_field(&account, "company_name"),
        format!("{account}/verwijderen"),
        format!("{account}/invoices"),
    ] {
        assert_eq!(
            baker.post(&url, &business_form(&[])).await.status,
            StatusCode::FORBIDDEN,
            "{url}"
        );
    }
    let order = format!("{account}/order");
    assert_eq!(baker.get(&order).await.status, StatusCode::OK);
    assert_eq!(counter.get(&order).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        counter.post(&order, &[]).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn wrong_business_account_input_gets_dutch_messages(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let reply = owner
        .post(
            "/staff/business-accounts/new",
            &business_form(&[
                ("kvk", "1234"),
                ("invoice_email", "geen mail"),
                ("company_name", " "),
            ]),
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    reply.shows(&english("b2b-error-kvk"));
    reply.shows(&english("b2b-error-email"));
    reply.shows(&english("b2b-error-required"));

    business_account(&owner).await;
    let again = owner
        .post("/staff/business-accounts/new", &business_form(&[]))
        .await;
    assert_eq!(again.status, StatusCode::UNPROCESSABLE_ENTITY);
    again.shows(&english("b2b-error-exists"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_order_on_account_says_when_the_kitchen_list_is_unapproved(pool: PgPool) {
    let app = app(pool.clone());
    let (day, bread) = open_drop(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let account = business_account(&owner).await;
    owner.post(KITCHEN, &[("may_milk", "ja")]).await;
    let mut conn = pool.acquire().await.expect("conn");
    let slot = days::list_slots(&mut conn, day).await.expect("slots")[0].id;
    drop(conn);
    let pieces = format!("qty_{}", bread.get());
    let refused = owner
        .post(
            &format!("{account}/order"),
            &[
                ("dag", &day.get().to_string()),
                ("slot", &slot.get().to_string()),
                ("product", &bread.get().to_string()),
                (&pieces, "1"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("b2b-error-kitchen"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_owner_records_a_charity_invoice_payment_or_refund(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let owner = client(&app, "Eva", Role::Owner).await;
    let baker = client(&app, "Bas", Role::Baker).await;
    let account = business_account(&owner).await;
    let bread = paid.order.lines[0].product_id.get();
    let order = owner
        .post(
            &format!("{account}/order"),
            &[
                ("dag", &paid.day.get().to_string()),
                ("slot", &paid.order.pickup_slot_id.get().to_string()),
                ("product", &bread.to_string()),
                (&format!("qty_{bread}"), "3"),
            ],
        )
        .await;
    assert_eq!(order.status, StatusCode::SEE_OTHER, "{}", order.text);
    let id: i64 = sqlx::query_scalar(r#"SELECT id FROM "order" WHERE payment_mode='on_account'"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    let order = domain::OrderId::new(id);
    let key = jobs::order_emails::confirmation_key(order);
    let pending: String = sqlx::query_scalar(
        "SELECT text_body FROM email_outbox WHERE dedupe_key=$1 AND status='pending'",
    )
    .bind(&key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(pending.contains("Zodra je factuur is betaald"));
    assert!(pending.contains("Voedselbank"));
    let invoice = format!("{account}/invoice");
    owner
        .get(&invoice)
        .await
        .shows(&english("b2b-charity-pending"));
    let result = owner
        .post(
            &format!("{account}/invoices"),
            &[
                ("van", "2026-01-01"),
                ("tot", "2026-12-31"),
                ("order", &id.to_string()),
                ("invoice_date", "2026-11-23"),
                ("invoice_number", "2026-19"),
            ],
        )
        .await;
    assert_eq!(result.status, StatusCode::SEE_OTHER, "{}", result.text);
    let bill: i64 = sqlx::query_scalar("SELECT id FROM manual_invoice")
        .fetch_one(&pool)
        .await
        .unwrap();
    let action = format!("{account}/payments");
    let fields = [
        ("invoice", bill.to_string()),
        ("amount", "19.50".into()),
        ("paid_on", "2026-11-24".into()),
    ];
    let fields = fields.each_ref().map(|(k, v)| (*k, v.as_str()));
    assert_eq!(
        baker.post(&action, &fields).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        owner.post(&action, &fields).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        owner.post(&action, &fields).await.status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    owner
        .get(&invoice)
        .await
        .shows(&english("b2b-charity-received"));
    let refreshed: String = sqlx::query_scalar(
        "UPDATE email_outbox SET status='failed', failed_at=created_at
        WHERE dedupe_key=$1 AND status='pending' RETURNING text_body",
    )
    .bind(&key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(refreshed.contains("Je factuur is betaald."));
    assert!(refreshed.contains("gereserveerd voor Voedselbank"));
    assert!(!refreshed.contains("volgende factuur"));
    owner
        .post(&format!("/staff/operations/mail/{id}"), &[])
        .await
        .redirects_to("/staff/operations?opgeslagen=1");
    let (text, html): (String, String) = sqlx::query_as(
        "SELECT text_body, html_body FROM email_outbox WHERE dedupe_key=$1 AND status='pending'",
    )
    .bind(&key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(text, refreshed);
    for body in [text, html] {
        assert!(body.contains("Je factuur is betaald."));
        assert!(body.contains("gereserveerd voor Voedselbank"));
        assert!(!body.contains("Zodra je factuur is betaald"));
        assert!(!body.contains("volgende factuur"));
    }
    let mail = jobs::OrderEmails::new(
        Arc::new(Translator::dutch().unwrap()),
        "https://shop.example.org",
    );
    let clock = FakeClock::new(ts("2026-12-04T17:00:00Z"));
    let mut conn = pool.acquire().await.unwrap();
    jobs::order_emails::enqueue_pickup_moved(&mut conn, &clock, &mail, order)
        .await
        .unwrap()
        .expect("queued pickup change");
    let reminders = jobs::order_emails::enqueue_due_reminders(&mut conn, &clock, &mail)
        .await
        .unwrap();
    assert!(reminders.contains(&order));
    drop(conn);
    assert_eq!(
        baker
            .post(&action, &[("refund", &id.to_string())])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        owner
            .post(&action, &[("refund", &id.to_string())])
            .await
            .status,
        StatusCode::SEE_OTHER
    );
    owner
        .get(&invoice)
        .await
        .shows(&english("b2b-charity-refunded"));
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox WHERE dedupe_key=$1 AND status='pending'",
    )
    .bind(&key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining, 0);
    assert!(emails_to(&pool, "inkoop@dehoek.example").await.is_empty());
    assert!(
        emails_to(&pool, "klant@example.org")
            .await
            .iter()
            .any(|(kind, _)| kind == "pickup_reminder")
    );
    owner
        .get(&format!("/staff/orders/{id}"))
        .await
        .shows(&english("staff-order-action-invoice_refund"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_baker_orders_on_account_and_the_owner_invoices_it(pool: PgPool) {
    let app = app(pool.clone());
    let (day, bread) = open_drop(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let account = business_account(&owner).await;
    owner
        .get("/staff/business-accounts")
        .await
        .shows("Café De Hoek");

    let order_page = format!("{account}/order");
    let form = baker.get(&format!("{order_page}?dag={}", day.get())).await;
    assert_eq!(form.status, StatusCode::OK, "{}", form.text);
    form.shows("Desembrood wit");
    let mut conn = pool.acquire().await.expect("conn");
    let slot = days::list_slots(&mut conn, day).await.expect("slots")[0].id;
    drop(conn);
    let day_id = day.get().to_string();
    let slot_id = slot.get().to_string();
    let pieces = format!("qty_{}", bread.get());
    let bread_id = bread.get().to_string();

    let empty = baker
        .post(
            &order_page,
            &[
                ("dag", &day_id),
                ("slot", &slot_id),
                ("product", &bread_id),
                (&pieces, "0"),
            ],
        )
        .await;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    empty.shows(&english("b2b-error-empty"));
    let gone = baker
        .post(
            &order_page,
            &[
                ("dag", &day_id),
                ("slot", &slot_id),
                ("product", "999999"),
                ("qty_999999", "1"),
            ],
        )
        .await;
    assert_eq!(gone.status, StatusCode::UNPROCESSABLE_ENTITY);
    gone.shows(&english("b2b-error-product"));
    let too_many = baker
        .post(
            &order_page,
            &[
                ("dag", &day_id),
                ("slot", &slot_id),
                ("product", &bread_id),
                (&pieces, "11"),
            ],
        )
        .await;
    assert_eq!(too_many.status, StatusCode::UNPROCESSABLE_ENTITY);
    too_many.shows(&english_with(
        "b2b-error-capacity",
        &[("product", "Desembrood wit"), ("n", "10")],
    ));

    let placed = baker
        .post(
            &order_page,
            &[
                ("dag", &day_id),
                ("slot", &slot_id),
                ("product", &bread_id),
                (&pieces, "2"),
            ],
        )
        .await;
    assert_eq!(placed.status, StatusCode::SEE_OTHER, "{}", placed.text);
    let order_id: i64 = sqlx::query_scalar(
        r#"SELECT id FROM "order" WHERE payment_mode = 'on_account' AND status = 'confirmed'"#,
    )
    .fetch_one(&pool)
    .await
    .expect("order on account");
    placed.redirects_to(&format!("/staff/orders/{order_id}?opgeslagen=1"));
    let queued: Vec<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT kind, to_address, cc_address, text_body FROM email_outbox ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .expect("outbox");
    assert_eq!(queued.len(), 1, "{queued:?}");
    let (kind, to, cc, text) = &queued[0];
    assert_eq!(kind, "order_confirmation");
    assert_eq!(to, "inkoop@dehoek.example");
    assert_eq!(cc.as_deref(), Some("factuur@dehoek.example"));
    assert!(text.contains("op rekening"), "{text}");
    let order = stored_order(&pool, domain::OrderId::new(order_id)).await;
    assert_eq!(order.total, Money::from_cents(1300));

    let overview = owner
        .get(&format!("{account}/invoice?van=2026-12-01&tot=2026-12-31"))
        .await;
    assert_eq!(overview.status, StatusCode::OK, "{}", overview.text);
    overview.shows(&order.number.to_string());
    overview.shows(&english_money(1193));
    overview.shows(&english_money(107));
    overview.shows(&english_money(1300));
    overview.shows(&format!(
        "href=\"{account}/invoice.csv?van=2026-12-01&tot=2026-12-31\""
    ));
    let november = owner
        .get(&format!("{account}/invoice?van=2026-11-01&tot=2026-11-30"))
        .await;
    november.lacks(&order.number.to_string());
    november.shows(&english("b2b-invoice-none"));

    let csv = owner
        .get(&format!(
            "{account}/invoice.csv?van=2026-12-01&tot=2026-12-31"
        ))
        .await;
    assert_eq!(csv.status, StatusCode::OK);
    assert_eq!(csv.header("content-type"), "text/csv; charset=utf-8");
    csv.shows("Desembrood wit;2;5,96;9%;11,93;1,07;13,00");

    overview.shows(&format!(
        "href=\"{account}/invoice.pdf?van=2026-12-01&tot=2026-12-31\""
    ));
    let pdf = owner
        .get(&format!(
            "{account}/invoice.pdf?van=2026-12-01&tot=2026-12-31"
        ))
        .await;
    assert_eq!(pdf.status, StatusCode::OK);
    assert_eq!(pdf.header("content-type"), "application/pdf");
    assert_eq!(pdf.header("cache-control"), "private, no-store");
    assert!(pdf.text.starts_with("%PDF-"));

    let mark = format!("{account}/invoices");
    let id = order_id.to_string();
    let fields = |number: &'static str| {
        vec![
            ("van", "2026-12-01"),
            ("tot", "2026-12-31"),
            ("invoice_number", number),
            ("invoice_date", "2026-12-06"),
        ]
    };
    let mut without_number = fields("");
    without_number.push(("order", &id));
    let refused = owner.post(&mark, &without_number).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("b2b-error-number"));

    let mut good = fields("2026-F001");
    good.push(("order", &id));
    owner.post(&mark, &good).await.redirects_to(&format!(
        "{account}/invoice?van=2026-12-01&tot=2026-12-31&opgeslagen=1"
    ));
    let after = owner
        .get(&format!("{account}/invoice?van=2026-12-01&tot=2026-12-31"))
        .await;
    after.shows(&english("b2b-invoice-none"));
    after.shows("2026-F001");
    let twice = owner.post(&mark, &good).await;
    assert_eq!(twice.status, StatusCode::UNPROCESSABLE_ENTITY);
    twice.shows(&english("b2b-error-changed"));

    let closed = owner
        .post(&account_field(&account, "on_account_allowed"), &[])
        .await;
    assert_eq!(closed.status, StatusCode::SEE_OTHER, "{}", closed.text);
    let refused = baker
        .post(
            &order_page,
            &[
                ("dag", &day_id),
                ("slot", &slot_id),
                ("product", &bread_id),
                (&pieces, "1"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("b2b-error-not-on-account"));
}

const KITCHEN: &str = "/staff/products/may-contain";

async fn kitchen_list(pool: &PgPool) -> catalog::KitchenMayContain {
    let mut conn = pool.acquire().await.expect("conn");
    catalog::company::kitchen_may_contain(&mut conn)
        .await
        .expect("kitchen list")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_edits_and_approves_the_kitchen_may_contain_list(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let unapproved = english("kitchen-may-contain-unapproved");
    baker.get("/staff").await.shows(&unapproved);
    baker.get("/staff/products").await.shows(&unapproved);

    let page = baker.get(KITCHEN).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&unapproved);
    page.shows("name=\"may_molluscs\"");
    page.shows(&english("approve-no-may-contain"));

    let reply = baker
        .post(KITCHEN, &[("may_nuts", "ja"), ("may_sesame_seeds", "ja")])
        .await;
    reply.redirects_to(&format!("{KITCHEN}?opgeslagen=1"));
    let saved = baker.get(reply.header("location")).await;
    saved.shows(&english("saved"));
    saved.shows("name=\"may_contain\" value=\"nuts\"");
    saved.shows("name=\"may_contain\" value=\"sesame_seeds\"");
    assert_eq!(
        kitchen_list(&pool).await.allergens,
        [Allergen::Nuts, Allergen::SesameSeeds].into()
    );

    let approve = baker
        .post(
            &format!("{KITCHEN}/approve"),
            &[("may_contain", "nuts"), ("may_contain", "sesame_seeds")],
        )
        .await;
    approve.redirects_to(&format!("{KITCHEN}?opgeslagen=1"));
    let approved = baker.get(KITCHEN).await;
    approved.shows("Approved by Bakker Bas on Tuesday 24 November 2026 at 11:00.");
    approved.lacks(&unapproved);
    baker.get("/staff").await.lacks(&unapproved);
    baker.get("/staff/products").await.lacks(&unapproved);
    assert_eq!(
        kitchen_list(&pool).await.approval.map(|a| a.at),
        Some(app.clock.now())
    );

    baker.post(KITCHEN, &[("may_nuts", "ja")]).await;
    assert_eq!(kitchen_list(&pool).await.approval, None);
    baker.get("/staff/products").await.shows(&unapproved);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn approving_a_kitchen_list_that_changed_meanwhile_is_refused(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    owner.post(KITCHEN, &[("may_milk", "ja")]).await;
    let reply = owner.post(&format!("{KITCHEN}/approve"), &[]).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    reply.shows(&english("kitchen-may-contain-changed"));
    reply.shows("name=\"may_contain\" value=\"milk\"");
    assert_eq!(kitchen_list(&pool).await.approval, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_cannot_see_or_change_the_kitchen_list(pool: PgPool) {
    let app = app(pool.clone());
    let counter = client(&app, "Balie Bo", Role::Counter).await;
    let home = counter.get("/staff").await;
    home.shows(&english("kitchen-may-contain-unapproved"));
    home.lacks(&english("kitchen-may-contain-link"));
    assert_eq!(counter.get(KITCHEN).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        counter.post(KITCHEN, &[("may_nuts", "ja")]).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter
            .post(&format!("{KITCHEN}/approve"), &[])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        kitchen_list(&pool).await,
        catalog::KitchenMayContain::default()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_kitchen_list_needs_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    for (path, body) in [
        (KITCHEN.to_owned(), "may_nuts=ja"),
        (format!("{KITCHEN}/approve"), ""),
    ] {
        let reply = owner
            .send(
                Request::post(&path)
                    .header(COOKIE, &owner.cookie)
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::from(body))
                    .expect("request"),
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(
        kitchen_list(&pool).await,
        catalog::KitchenMayContain::default()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_order_on_account_is_placed_without_its_email_when_company_details_are_missing(
    pool: PgPool,
) {
    let app = app(pool.clone());
    let (day, bread) = open_drop(&app).await;
    sqlx::query("UPDATE company SET kvk = NULL")
        .execute(&pool)
        .await
        .expect("clear KvK");
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let account = business_account(&owner).await;
    let mut conn = pool.acquire().await.expect("conn");
    let slot = days::list_slots(&mut conn, day).await.expect("slots")[0].id;
    drop(conn);
    let pieces = format!("qty_{}", bread.get());
    let placed = owner
        .post(
            &format!("{account}/order"),
            &[
                ("dag", day.get().to_string().as_str()),
                ("slot", slot.get().to_string().as_str()),
                ("product", bread.get().to_string().as_str()),
                (pieces.as_str(), "1"),
            ],
        )
        .await;
    assert_eq!(placed.status, StatusCode::SEE_OTHER, "{}", placed.text);
    let orders: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "order" WHERE payment_mode = 'on_account'"#)
            .fetch_one(&pool)
            .await
            .expect("orders");
    assert_eq!(orders, 1);
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM email_outbox")
        .fetch_one(&pool)
        .await
        .expect("outbox");
    assert_eq!(queued, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_product_form_sets_the_dough_per_piece(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let id = new_product(&baker, "Spelt").await;
    let field = product_field(id, "dough_weight");
    let wrong = baker.htmx(&field, &[("dough_weight", "veel")]).await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("product-error-dough-weight"));
    let reply = baker.htmx(&field, &[("dough_weight", "900")]).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    assert_eq!(stored_product(&pool, id).await.dough_g_per_piece, 900);
    let page = baker.get(&format!("/staff/products/{id}")).await;
    page.shows("value=\"900\"");
    let cleared = baker.htmx(&field, &[("dough_weight", "")]).await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(stored_product(&pool, id).await.dough_g_per_piece, 0);
}

/// `n` more paid orders of one bread on `paid`'s drop, each from another guest.
async fn more_orders_on(app: &App, paid: &PaidOrder, n: usize) -> Vec<orders::Order> {
    let mut conn = app.pool.acquire().await.expect("conn");
    let bread: i64 = sqlx::query_scalar("SELECT product_id FROM order_line WHERE order_id = $1")
        .bind(paid.order.id.get())
        .fetch_one(&mut *conn)
        .await
        .expect("line");
    let slot = days::list_slots(&mut conn, paid.day).await.expect("slots")[0].id;
    let mut placed = Vec::new();
    for i in 0..n {
        let mut cart = orders::Cart::new(paid.day);
        cart.set(ProductId::new(bread), 1, None).expect("cart");
        let order = orders::checkout(
            &mut conn,
            app.clock.as_ref(),
            &cart,
            &orders::CustomerInput {
                email: format!("gever{i}@example.org"),
                name: format!("Gever Nummer{i}"),
                phone: None,
                marketing_opt_in: false,
            },
            slot,
            orders::OrderedBy::Guest,
        )
        .await
        .expect("order");
        let payment = pay_at_mollie(app, &order).await;
        orders::mark_paid(
            &mut conn,
            app.clock.as_ref(),
            order.id,
            &orders::PaymentReceived {
                reference: payment.to_string(),
                amount: order.total,
            },
        )
        .await
        .expect("paid");
        placed.push(order);
    }
    placed
}

async fn close_day(app: &App, day: BakeDayId) {
    let mut conn = app.pool.acquire().await.expect("conn");
    days::close(&mut conn, app.clock.as_ref(), day, Actor::System("test"))
        .await
        .expect("close");
}

fn visitor(app: &App) -> Client<'_> {
    Client {
        app,
        cookie: String::new(),
        token: String::new(),
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_switches_the_public_donation_page_on_and_off(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    close_day(&app, paid.day).await;
    let visitor = visitor(&app);
    assert_eq!(visitor.get("/giften").await.status, StatusCode::NOT_FOUND);
    visitor.get("/faq").await.lacks("href=\"/giften\"");

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    assert_eq!(
        baker.get("/staff/settings").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        baker
            .post(
                "/staff/settings/veld/public_donations",
                &[("public_donations", "ja")]
            )
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let forged = Client {
        app: &app,
        cookie: owner.cookie.clone(),
        token: "verkeerd".to_owned(),
    };
    assert_eq!(
        forged
            .post(
                "/staff/settings/veld/public_donations",
                &[("public_donations", "ja")]
            )
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(visitor.get("/giften").await.status, StatusCode::NOT_FOUND);

    let settings = owner.get("/staff/settings").await;
    assert_eq!(settings.status, StatusCode::OK, "{}", settings.text);
    settings.shows(&english("settings-public-donations"));
    owner
        .post(
            "/staff/settings/veld/public_donations",
            &[("public_donations", "ja")],
        )
        .await
        .redirects_to("/staff/settings");
    owner
        .get("/staff/settings")
        .await
        .shows("name=\"public_donations\" value=\"ja\" checked");

    let page = visitor.get("/giften").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    assert_eq!(page.header("cache-control"), "private, max-age=60");
    page.shows(&dutch("giften-title"));
    page.shows("Voedselbank");
    page.shows(&dutch("giften-total-hidden"));
    page.shows(&dutch("giften-hidden"));
    page.lacks(&i18n::money(paid.order.total.cents()));
    page.lacks("Test Klant");
    page.lacks("klant@example.org");
    visitor.get("/faq").await.shows("href=\"/giften\"");

    let off = owner
        .htmx("/staff/settings/veld/public_donations", &[])
        .await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.text);
    off.shows("<form class=\"autosave\" id=\"veld-public_donations\"");
    off.lacks(" checked");
    off.lacks("href=\"/giften\"");
    assert_eq!(visitor.get("/giften").await.status, StatusCode::NOT_FOUND);
    visitor.get("/faq").await.lacks("href=\"/giften\"");
}

async fn drop_alerts(pool: &PgPool, on: bool) {
    sqlx::query("UPDATE company SET drop_alerts = $1")
        .bind(on)
        .execute(pool)
        .await
        .expect("switch");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f4a_self_service_switches_are_independent_and_owner_only(pool: PgPool) {
    let app = app(pool);
    let owner = client(&app, "Eva", Role::Owner).await;
    let baker = client(&app, "Bas", Role::Baker).await;
    let settings = owner.get("/staff/settings").await;
    for field in ["pickup_changes", "waitlist_enabled"] {
        let path = format!("/staff/settings/veld/{field}");
        let checked = format!("name=\"{field}\" value=\"ja\" checked");
        settings.lacks(&checked);
        assert_eq!(
            baker.post(&path, &[(field, "ja")]).await.status,
            StatusCode::FORBIDDEN
        );
        owner.htmx(&path, &[(field, "ja")]).await.shows(&checked);
    }
    owner.htmx("/staff/settings/veld/pickup_changes", &[]).await;
    let after = owner.get("/staff/settings").await;
    after.shows("name=\"waitlist_enabled\" value=\"ja\" checked");
    after.lacks("name=\"pickup_changes\" value=\"ja\" checked");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_switches_drop_alerts_off_and_sets_the_newsletter_link(pool: PgPool) {
    drop_alerts(&pool, true).await;
    let app = app(pool.clone());
    let visitor = visitor(&app);
    let alerts = "/staff/settings/veld/drop_alerts";
    let link = "/staff/settings/veld/newsletter_url";
    let newsletter = "https://nieuws.example.org/aanmelden";
    let footer = format!(
        "<a href=\"{newsletter}\" rel=\"noopener\">{}</a>",
        dutch("footer-newsletter")
    );
    visitor
        .get("/meldingen")
        .await
        .shows("action=\"/meldingen\"");
    visitor.get("/faq").await.lacks(&dutch("footer-newsletter"));

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    for (path, fields) in [
        (alerts, &[][..]),
        (link, &[("newsletter_url", newsletter)][..]),
    ] {
        assert_eq!(baker.post(path, fields).await.status, StatusCode::FORBIDDEN);
    }
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner.get("/staff/settings").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("settings-drop-alerts-title"));
    page.shows(&english("settings-newsletter-url"));
    page.shows("<form class=\"autosave\" id=\"veld-drop_alerts\"");
    page.shows("name=\"drop_alerts\" value=\"ja\" checked");
    page.shows("<form class=\"autosave\" id=\"veld-newsletter_url\"");
    page.shows("name=\"newsletter_url\" value=\"\"");

    for bad in [
        "http://nieuws.example.org",
        "nieuws.example.org",
        "javascript:alert(1)",
    ] {
        let refused = owner.htmx(link, &[("newsletter_url", bad)]).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        refused.shows(&english("settings-newsletter-url-error"));
        refused.shows(&format!("value=\"{bad}\""));
    }
    let refused = owner
        .post(link, &[("newsletter_url", "http://nieuws.example.org")])
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("settings-newsletter-url-error"));
    let mut conn = app.pool.acquire().await.expect("conn");
    assert_eq!(
        catalog::company::newsletter_url(&mut conn)
            .await
            .expect("link"),
        None
    );
    visitor.get("/faq").await.lacks(&dutch("footer-newsletter"));

    let saved = owner
        .htmx(link, &[("newsletter_url", &format!(" {newsletter} "))])
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows(&format!("name=\"newsletter_url\" value=\"{newsletter}\""));
    visitor.get("/faq").await.shows(&footer);
    visitor
        .get("/meldingen")
        .await
        .shows("action=\"/meldingen\"");

    let off = owner.htmx(alerts, &[]).await;
    assert_eq!(off.status, StatusCode::OK, "{}", off.text);
    off.shows("<form class=\"autosave\" id=\"veld-drop_alerts\"");
    off.lacks(" checked");
    assert!(
        !catalog::company::drop_alerts(&mut conn)
            .await
            .expect("switch")
    );
    let page = visitor.get("/meldingen").await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&dutch("alerts-off-title"));
    page.lacks("action=\"/meldingen\"");
    page.shows(&footer);
    let votes = visitor.get("/stemmen").await;
    votes.lacks("href=\"/meldingen\"");
    votes.lacks("Bread Drop-alerts");
    votes.shows(&dutch("votes-empty-text-off"));

    owner
        .post(alerts, &[("drop_alerts", "ja")])
        .await
        .redirects_to("/staff/settings");
    assert!(
        catalog::company::drop_alerts(&mut conn)
            .await
            .expect("switch")
    );
    visitor
        .get("/meldingen")
        .await
        .shows("action=\"/meldingen\"");
    visitor.get("/stemmen").await.shows("href=\"/meldingen\"");

    owner
        .htmx(link, &[("newsletter_url", "")])
        .await
        .shows("name=\"newsletter_url\" value=\"\"");
    assert_eq!(
        catalog::company::newsletter_url(&mut conn)
            .await
            .expect("link"),
        None
    );
    visitor.get("/faq").await.lacks(&dutch("footer-newsletter"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn public_results_and_share_text_follow_both_switches_and_refunds(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let more = more_orders_on(&app, &paid, 4).await;
    let owner = client(&app, "Eva", Role::Owner).await;
    let baker = client(&app, "Bert", Role::Baker).await;
    let day = paid.day.get();
    let action = format!("/staff/reports/donations/{day}/publish");
    let path = format!("/giften/{day}");
    let report = "/staff/reports/donations?van=2026-01-01&tot=2026-12-31";
    let on = [("publish", "yes")];
    let mut conn = pool.acquire().await.unwrap();
    let bread = paid.order.lines[0].product_id;
    catalog::showcase::save_photo(
        &mut conn,
        bread,
        catalog::showcase::Kind::Loaf,
        b"test",
        b"small",
    )
    .await
    .unwrap();
    let next = days::create(
        &mut conn,
        &NewBakeDay {
            date: date(2026, 12, 12),
            location_id: DE_PROEF,
            online_ordering: true,
            charity_id: None,
        },
    )
    .await
    .unwrap();
    catalog::company::set_public_donations(&mut conn, true)
        .await
        .unwrap();
    assert_eq!(owner.post(&action, &on).await.status, StatusCode::NOT_FOUND);
    close_day(&app, paid.day).await;
    assert_eq!(visitor(&app).get(&path).await.status, StatusCode::NOT_FOUND);
    assert_eq!(baker.post(&action, &on).await.status, StatusCode::FORBIDDEN);
    let preview = owner.get(report).await;
    let before_publish = preview.text.split_once(&action).unwrap().0;
    let card = before_publish.rsplit_once("<section").unwrap().1;
    assert!(card.contains(&format!("href=\"/staff/bake-days/{day}\"")));
    assert_eq!(owner.post(&action, &on).await.status, StatusCode::SEE_OTHER);
    visitor(&app)
        .get("/giften")
        .await
        .shows(&format!("href=\"{path}\""));
    let total = paid.order.total.cents() + 4 * more[0].total.cents();
    let page = visitor(&app).get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&i18n::money(total));
    page.shows(&dutch("giften-pending"));
    page.shows("6 broden besteld");
    let photos = catalog::showcase::photo_edits(&mut conn, bread)
        .await
        .unwrap();
    let revision = photos[&catalog::showcase::Kind::Loaf].revision;
    page.shows(&format!(
        "src=\"/drops/{day}/foto/{}/loaf/small?v={revision}\"",
        bread.get()
    ));
    page.shows(&format!("href=\"/drops/{}\"", next.id.get()));
    page.lacks("klant@example.org");
    let share = owner.get(report).await;
    share.shows(&format!("id=\"newsletter-{day}\""));
    share.shows(&format!("id=\"instagram-{day}\""));
    share.shows(&path);
    share.lacks("klant@example.org");
    for kind in ["newsletter", "instagram"] {
        let id = format!("id=\"{kind}-{day}\"");
        let text = share
            .text
            .split_once(&id)
            .unwrap()
            .1
            .split_once("</textarea>")
            .unwrap()
            .0;
        assert!(text.contains(&path));
        assert!(text.contains(&i18n::money(total)));
        assert!(!text.contains(&i18n::money(paid.order.total.cents())));
        assert!(!text.contains("Gever"));
    }
    catalog::company::set_public_donations(&mut conn, false)
        .await
        .unwrap();
    owner
        .get(report)
        .await
        .lacks(&format!("id=\"instagram-{day}\""));
    assert_eq!(visitor(&app).get(&path).await.status, StatusCode::NOT_FOUND);
    catalog::company::set_public_donations(&mut conn, true)
        .await
        .unwrap();
    let actor = staff(&pool, "Eigenaar", Role::Owner).await;
    orders::cancel_paid(&mut conn, app.clock.as_ref(), more[0].id, actor.id)
        .await
        .unwrap();
    let hidden = visitor(&app).get(&path).await;
    hidden.lacks(&i18n::money(total - more[0].total.cents()));
    hidden.shows(&dutch("giften-total-hidden"));
    hidden.lacks("broden besteld");
    owner
        .get(report)
        .await
        .lacks(&format!("id=\"newsletter-{day}\""));
    catalog::company::set_public_donations(&mut conn, false)
        .await
        .unwrap();
    assert_eq!(visitor(&app).get(&path).await.status, StatusCode::NOT_FOUND);
    catalog::company::set_public_donations(&mut conn, true)
        .await
        .unwrap();
    assert_eq!(
        owner.post(&action, &[("publish", "no")]).await.status,
        StatusCode::SEE_OTHER
    );
    assert_eq!(visitor(&app).get(&path).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_public_donation_page_shows_totals_only_from_five_orders(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let more = more_orders_on(&app, &paid, 4).await;
    let mut conn = pool.acquire().await.expect("conn");
    catalog::company::set_public_donations(&mut conn, true)
        .await
        .expect("switch on");
    let owner = staff(&pool, "Eigenaar Eva", Role::Owner).await;

    let open = visitor(&app).get("/giften").await;
    open.shows(&dutch("giften-empty-title"));
    open.lacks("Voedselbank");
    close_day(&app, paid.day).await;

    let page = visitor(&app).get("/giften").await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    let total = paid.order.total.cents() + 4 * more[0].total.cents();
    page.shows(&format!(
        "<p class=\"giving\"><span>{}</span><strong class=\"giving-amount\">{}</strong><span>met 1 Bread Drop</span></p>",
        dutch("giften-total"),
        i18n::money(total)
    ));
    page.shows("<main id=\"inhoud\" class=\"site-main site-main-bands\">");
    page.shows("<div class=\"panel\" data-tone=\"sage\">");
    page.shows(&format!(
        "<article class=\"card charity\">
<h3>Voedselbank</h3>
<p class=\"charity-amount\">{}</p>",
        i18n::money(total)
    ));
    assert_eq!(page.text.matches(&dutch("giften-drops-title")).count(), 1);
    page.shows("<svg class=\"chart-svg\"");
    page.shows(&format!("<li>Voedselbank: {}</li>", i18n::money(total)));
    page.shows(&dutch("giften-col-drop"));
    page.lacks(&dutch("giften-hidden"));
    page.lacks(&i18n::money(more[0].total.cents()));
    page.lacks(&i18n::money(paid.order.total.cents()));
    for personal in ["Test Klant", "klant@example.org", "Gever", "@example.org"] {
        page.lacks(personal);
    }

    orders::cancel_paid(&mut conn, app.clock.as_ref(), more[0].id, owner.id)
        .await
        .expect("cancel");
    let page = visitor(&app).get("/giften").await;
    page.shows(&dutch("giften-total-hidden"));
    page.shows(&dutch("giften-hidden"));
    page.lacks(&i18n::money(total - more[0].total.cents()));
    page.lacks("<svg class=\"chart-svg\"");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pickup_list_shows_approved_ingredients_with_allergens_in_bold(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let list = format!("/staff/bake-days/{}/pickup-list", paid.day.get());
    let page = counter.get(&list).await;
    page.shows(&english("pickup-list-allergens"));
    page.shows(&english("allergen-cereals_containing_gluten"));

    for change in [
        "UPDATE product SET ingredient_names = '{tarwebloem,water}',
            ingredient_emphasis = '{t,f}', ingredient_text = 'tarwebloem, water'",
        "UPDATE product SET allergens_approved_by = (SELECT id FROM staff_user LIMIT 1),
            allergens_approved_at = now()",
    ] {
        sqlx::query(change).execute(&pool).await.expect("update");
    }
    counter
        .get(&list)
        .await
        .shows("<strong>tarwebloem</strong>, water");

    sqlx::query("UPDATE product SET allergens_approved_by = NULL, allergens_approved_at = NULL")
        .execute(&pool)
        .await
        .expect("unapprove");
    let pending = counter.get(&list).await;
    pending.shows(&english("product-allergens-pending"));
    pending.lacks("<strong>tarwebloem</strong>");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pickup_list_shows_a_compound_ingredient_with_its_parts(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    for change in [
        "UPDATE product SET ingredient_names = '{tarwebloem,vulling,suiker,boter}',
            ingredient_emphasis = '{t,f,f,t}', ingredient_depth = '{0,0,1,1}',
            ingredient_text = 'tarwebloem, vulling (suiker, boter)'",
        "UPDATE product SET allergens_approved_by = (SELECT id FROM staff_user LIMIT 1),
            allergens_approved_at = now()",
    ] {
        sqlx::query(change).execute(&pool).await.expect("update");
    }
    counter
        .get(&format!("/staff/bake-days/{}/pickup-list", paid.day.get()))
        .await
        .shows("<strong>tarwebloem</strong>, vulling (suiker, <strong>boter</strong>)");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_pickup_list_warns_about_a_batch_with_other_allergens(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let list = format!("/staff/bake-days/{}/pickup-list", paid.day.get());
    let mut conn = pool.acquire().await.expect("conn");
    let product: i64 = sqlx::query_scalar("SELECT product_id FROM order_line LIMIT 1")
        .fetch_one(&mut *conn)
        .await
        .expect("product");
    let product = domain::ProductId::new(product);
    let sesame = recipes::ingredients::create(
        &mut conn,
        &recipes::IngredientInput {
            name: "Sesam".to_owned(),
            label_name: "sesamzaad".to_owned(),
            role: recipes::IngredientRole::Other,
            hydration: None,
            supplier_name: String::new(),
            allergens: std::collections::BTreeSet::from([domain::Allergen::SesameSeeds]),
        },
    )
    .await
    .expect("ingredient");
    let (recipe, version) = recipes::recipes::create(
        &mut conn,
        &recipes::RecipeInput {
            name: "Sesambrood".to_owned(),
            kind: recipes::RecipeKind::Dough,
        },
    )
    .await
    .expect("recipe");
    recipes::recipes::save_draft(
        &mut conn,
        version.id,
        &recipes::DraftInput {
            lines: vec![recipes::LineInput {
                pct: recipes::Pct::HUNDRED,
                part: recipes::LinePart::Ingredient(sesame.id),
            }],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("draft");
    recipes::recipes::link_product(&mut conn, recipe.id, product)
        .await
        .expect("link");
    let batch = production::batches::start_manual(
        &mut conn,
        paid.day,
        product,
        2,
        orders::audit::Actor::System("test"),
        app.clock.as_ref(),
    )
    .await
    .expect("batch");
    let code = production::batches::get(&mut conn, batch)
        .await
        .expect("batch")
        .code
        .to_string();
    drop(conn);

    let page = counter.get(&list).await;
    page.shows(&english_with(
        "pickup-list-batch-differs",
        &[("code", &code)],
    ));
    let warning = format!("Desembrood wit · {code}");
    let button = english("staff-order-picked-up");
    assert!(position(&page, &warning) < position(&page, &button));
    let detail = counter
        .get(&format!("/staff/orders/{}", paid.order.id.get()))
        .await;
    assert!(position(&detail, &warning) < position(&detail, &button));
    detail.lacks("sesamzaad");
    page.shows(&english("allergen-sesame_seeds"));
    page.shows("<strong>sesamzaad</strong>");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_range_is_a_table_whose_limits_save_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    products::create(
        &mut conn,
        &ProductInput {
            name_nl: "Speltbrood".to_owned(),
            ..sourdough()
        },
    )
    .await
    .expect("product");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(12),
        },
    )
    .await
    .expect("range");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let id = bread.get();
    let row = format!("aanbod-{id}");

    let page = baker.get(&path).await;
    page.shows(&format!("<tr id=\"{row}\">"));
    page.shows(&format!("hx-post=\"{path}/range/{id}\""));
    page.shows(&format!("hx-target=\"#{row}\" hx-select=\"#{row}\""));
    page.shows("<form id=\"aanbod-nieuw\"");
    page.shows("form=\"aanbod-nieuw\"");

    let max = format!("max_qty_{id}");
    let changed = baker
        .htmx(&format!("{path}/range/{id}"), &[(&max, "20")])
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.text);
    assert_eq!(changed.header("hx-redirect"), "");
    changed.shows(&format!("<tr id=\"{row}\">"));
    changed.shows(&format!("id=\"{max}\" name=\"{max}\" value=\"20\""));
    changed.shows("<td class=\"table-number\">0</td><td class=\"table-number\">20</td>");
    changed.shows(&english("saved"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        range::list_products(&mut conn, day).await.expect("range")[0].max_qty,
        Some(20)
    );
    drop(conn);

    let wrong = baker
        .htmx(&format!("{path}/range/{id}"), &[(&max, "veel")])
        .await;
    assert_eq!(wrong.status, StatusCode::OK, "{}", wrong.text);
    wrong.shows(&format!("id=\"{max}-error\""));
    wrong.shows(&english("form-error-count"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refused_limit_on_a_final_day_reloads_the_page(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    range::set_product(
        &mut conn,
        day,
        &BakeDayProduct {
            product_id: bread,
            max_qty: Some(12),
        },
    )
    .await
    .expect("range");
    drop(conn);
    sqlx::query("UPDATE bake_day SET status = 'done' WHERE id = $1")
        .bind(day.get())
        .execute(&pool)
        .await
        .expect("done");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let id = bread.get();

    let refused = baker
        .htmx(
            &format!("{path}/range/{id}"),
            &[(&format!("max_qty_{id}"), "20")],
        )
        .await;
    assert_eq!(refused.status, StatusCode::OK, "{}", refused.text);
    assert_eq!(refused.header("hx-redirect"), path);
    baker.get(&path).await.shows(&english("day-final"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn bake_day_page_is_titled_bread_drop_and_its_date(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner.get(&format!("/staff/bake-days/{}", day.get())).await;
    page.shows("<title>Bread Drop Saturday 5 December 2026 ·");
    page.shows("<h1 id=\"detail-titel\">Bread Drop Saturday 5 December 2026</h1>");
}

/// Every form action and htmx request target on `page`, with its attribute.
fn form_targets(page: &Reply) -> std::collections::BTreeSet<String> {
    let mut targets = std::collections::BTreeSet::new();
    for attribute in [" action=\"", " hx-post=\"", " hx-get=\""] {
        for (at, _) in page.text.match_indices(attribute) {
            let rest = &page.text[at + attribute.len()..];
            let end = rest.find('"').expect("closing quote");
            targets.insert(format!("{}{}", attribute.trim(), &rest[..end]));
        }
    }
    targets
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bread_drop_page_puts_the_range_first_and_the_promotion_last(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", paid.day.get());
    let h2 = |id: &str| format!(">{}</h2>", english(id));

    let page = owner.get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows("<a class=\"detail-back\" href=\"/staff/bake-days\">");
    page.shows("<h1 id=\"detail-titel\">Bread Drop Saturday 5 December 2026</h1>");
    page.shows(&format!(
        "<span class=\"pill pill-ok\">{}</span>",
        english("day-status-open")
    ));
    page.shows(&format!(
        "<a href=\"{path}/orders\">{}</a>",
        english_count("day-orders-link", 1)
    ));
    let mut markers = vec![
        "class=\"detail-header\"".to_owned(),
        english("day-close"),
        format!("href=\"{path}/orders\""),
        "<h2 id=\"aanbod-titel\">".to_owned(),
        h2("day-schedule"),
        h2("day-slots"),
        h2("day-charity"),
        "<h2 id=\"betaald\">".to_owned(),
        "<details class=\"disclosure\">".to_owned(),
        "<h2 id=\"nieuwsbrief-mail\">".to_owned(),
    ];
    if cfg!(feature = "ai") {
        markers.push("<h2 id=\"instagram\">".to_owned());
    }
    markers.push("</details>".to_owned());
    markers.push(h2("day-copy-title"));
    let order: Vec<usize> = markers.iter().map(|m| position(&page, m)).collect();
    assert!(order.is_sorted(), "{order:?}");

    let mine = baker.get(&path).await;
    assert_eq!(mine.status, StatusCode::OK, "{}", mine.text);
    mine.lacks("<h2 id=\"betaald\">");
    mine.shows("<h2 id=\"nieuwsbrief-mail\">");
    mine.shows(&format!("href=\"{path}/orders\""));
    drop_alerts(&pool, true).await;
    let alerting = baker.get(&path).await;
    alerting.lacks("<h2 id=\"nieuwsbrief-mail\">");
    if cfg!(feature = "ai") {
        mine.shows("<h2 id=\"instagram\">");
        alerting.shows("<details class=\"disclosure\">");
        alerting.shows("<h2 id=\"instagram\">");
    } else {
        alerting.lacks("<details class=\"disclosure\"");
    }

    sqlx::query(
        r#"INSERT INTO "order" (number_year, number_seq, customer_id, customer_name, bake_day_id,
            pickup_slot_id, channel, payment_mode, status, total_cents, created_at)
        SELECT number_year, number_seq + 1000, customer_id, customer_name, bake_day_id,
            pickup_slot_id, 'manual', 'on_account', 'confirmed', 650, created_at
        FROM "order" WHERE id = $1"#,
    )
    .bind(paid.order.id.get())
    .execute(&pool)
    .await
    .expect("order on account");
    owner.get(&path).await.shows(&format!(
        "<a href=\"{path}/orders\">{}</a>",
        english_count("day-orders-link", 2)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bread_drop_page_keeps_every_form_and_link(pool: PgPool) {
    let app = app(pool.clone());
    let (_, paid) = charity_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let path = format!("/staff/bake-days/{}", paid.day.get());
    let page = owner.get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    let targets = form_targets(&page);
    for link in [
        "extras",
        "batches",
        "production",
        "ingredients",
        "pickup-list",
    ] {
        page.shows(&format!("href=\"{path}/{link}\""));
    }
    page.shows(&format!(
        "href=\"/staff/bake-days/{}/cancel",
        paid.day.get()
    ));
    page.shows("href=\"/staff/reports/average-paid?van=2026-12-05&tot=2026-12-05\"");
    page.shows("href=\"/staff/reports/donations?van=2026-12-05&tot=2026-12-05\"");
    let mut expected: std::collections::BTreeSet<String> =
        ["action=\"/staff/zoeken", "hx-post=\"/staff/zoeken"]
            .into_iter()
            .map(str::to_owned)
            .collect();
    for (attribute, suffix) in [
        ("action", "charity"),
        ("action", "close"),
        ("action", "copy"),
        ("action", "range"),
        ("action", "range/1"),
        ("action", "range/1/remove"),
        ("action", "repeat"),
        ("action", "schedule"),
        ("action", "slots"),
        ("action", "slots/1"),
        ("action", "slots/2"),
        ("action", "slots/2/remove"),
        ("hx-post", "close"),
        ("hx-post", "range/1"),
        ("hx-post", "range/1/remove"),
        ("hx-post", "slots/1"),
        ("hx-post", "slots/2/remove"),
    ] {
        expected.insert(format!("{attribute}=\"{path}/{suffix}"));
    }
    assert_eq!(targets, expected);
}

fn added(name: &str) -> String {
    english_with("added-row", &[("name", name)])
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_product_opens_its_page_where_each_field_stays_in_place(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = "/staff/products";
    baker.get(list).await.shows(
        "href=\"/staff/products/new\" title=\"New product\" aria-keyshortcuts=\"n\" data-new",
    );

    let id = new_product(&baker, "Spelt").await;
    let path = format!("{list}/{id}");
    let edited = baker
        .post(&product_field(id, "name"), &[("name", "Spelt rond")])
        .await;
    edited.redirects_to(&path);
    let renamed = baker
        .htmx(&product_field(id, "name"), &[("name", "Spelt vierkant")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    assert_eq!(renamed.header("hx-redirect"), "");
    renamed.shows("<h1 id=\"detail-titel\">Spelt vierkant</h1>");
    baker.get(list).await.lacks("table-row-saved");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_location_opens_its_page_and_windows_go_back_to_it(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = "/staff/locations";
    baker.get(list).await.shows(
        "href=\"/staff/locations/new\" title=\"New pickup location\" aria-keyshortcuts=\"n\" data-new",
    );

    let id = new_location(&baker, "Markt").await;
    let path = format!("{list}/{id}");
    baker
        .post(&location_field(id, "name"), &[("name", "Markt Steenwijk")])
        .await
        .redirects_to(&path);
    let renamed = baker
        .htmx(&location_field(id, "name"), &[("name", "Markt Meppel")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    assert_eq!(renamed.header("hx-redirect"), "");
    renamed.shows("<h1 id=\"detail-titel\">Markt Meppel</h1>");
    baker.get(list).await.lacks("table-row-saved");

    let window = |starts| {
        [
            ("weekday", "5"),
            ("starts", starts),
            ("ends", "17:30"),
            ("days_before", "1"),
            ("deadline_time", "12:00"),
            ("active", "ja"),
        ]
    };
    let window_id = baker
        .post(&format!("{path}/windows/new"), &window("16:00"))
        .await
        .back_to_list(&path, "toegevoegd");
    let window_path = format!("{path}/windows/{window_id}");
    baker
        .get(&format!("{path}?toegevoegd={window_id}"))
        .await
        .names_saved_row(&added("Friday"), &window_path);
    let moved = baker.post(&window_path, &window("15:00")).await;
    assert_eq!(moved.back_to_list(&path, "opgeslagen"), window_id);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_bread_drop_goes_back_to_the_list(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = "/staff/bake-days";
    let id = baker
        .post(
            "/staff/bake-days/new",
            &[("date", "2026-12-05"), ("location_id", "1")],
        )
        .await
        .back_to_list(list, "toegevoegd");
    baker
        .get(&format!("{list}?toegevoegd={id}"))
        .await
        .names_saved_row(&added("Saturday 5 December 2026"), &format!("{list}/{id}"));
}

fn page_header(title: &str, description: &str) -> String {
    format!(
        "<header class=\"page-header\">\n<h1>{title}</h1><p class=\"page-header-text\">{}</p>",
        english(description)
    )
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bread_drops_list_has_a_header_and_a_toolbar_with_new(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = baker.get("/staff/bake-days").await;
    list.shows(&page_header("Bread Drops", "days-description"));
    list.shows("<div class=\"list-toolbar\">");
    list.shows(
        "href=\"/staff/bake-days/new\" title=\"New Bread Drop\" aria-keyshortcuts=\"n\" data-new",
    );
    list.lacks("<p><a href=\"/staff/bake-days/new\">");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_orders_list_has_a_header_and_a_search_without_new(pool: PgPool) {
    let app = app(pool);
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let list = counter.get("/staff/orders").await;
    list.shows(&page_header("Orders", "staff-orders-description"));
    list.shows("<div class=\"list-toolbar\">");
    list.shows("<form class=\"search\" method=\"get\" action=\"/staff/orders\"");
    list.lacks("data-new");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_customer_lookup_stays_an_exact_email_search_in_the_toolbar(pool: PgPool) {
    let app = app(pool);
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    for page in [
        owner.get("/staff/customers").await,
        owner
            .post("/staff/customers", &[("email", "niemand@example.nl")])
            .await,
    ] {
        assert_eq!(page.status, StatusCode::OK, "{}", page.text);
        page.shows(&page_header("Customers", "staff-customers-intro"));
        page.shows(
            "<div class=\"list-toolbar\">\n<form class=\"search\" method=\"post\" \
             action=\"/staff/customers\"",
        );
        page.shows("type=\"email\" id=\"email\" name=\"email\"");
        page.lacks("hx-get=\"/staff/customers\"");
        page.lacks("data-new");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_order_history_uses_the_staff_date_format(pool: PgPool) {
    let app = app(pool);
    let paid = paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = owner
        .get(&format!("/staff/orders/{}", paid.order.id.get()))
        .await;
    page.shows("24 Nov 2026 11:00");
    page.lacks("24-11-2026");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_business_account_asks_what_the_store_needs_and_opens_its_page(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let list = "/staff/business-accounts";
    owner.get(list).await.shows(
        "href=\"/staff/business-accounts/new\" title=\"New business customer\" \
         aria-keyshortcuts=\"n\" data-new",
    );
    let form = owner.get("/staff/business-accounts/new").await;
    assert_eq!(form.status, StatusCode::OK);
    for field in [
        "company_name",
        "contact_email",
        "contact_name",
        "kvk",
        "invoice_address",
        "invoice_email",
    ] {
        form.shows(&format!("name=\"{field}\""));
    }
    form.lacks("name=\"btw_id\"");
    form.lacks("name=\"on_account_allowed\"");

    let wrong = owner
        .post(
            "/staff/business-accounts/new",
            &business_form(&[("company_name", ""), ("kvk", "12")]),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("form-has-errors"));
    wrong.shows(&english("b2b-error-required"));
    wrong.shows(&english("b2b-error-kvk"));
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        reports::invoices::list_accounts(&mut conn)
            .await
            .expect("list")
            .is_empty()
    );
    drop(conn);

    let page = business_account(&owner).await;
    let fresh = owner.get(&format!("{page}?nieuw=1")).await;
    assert_eq!(fresh.status, StatusCode::OK);
    assert_eq!(
        fresh.text.matches(" autofocus").count(),
        1,
        "{}",
        fresh.text
    );
    fresh.shows("id=\"btw_id\" name=\"btw_id\" value=\"\" autofocus");
    fresh.shows("<h1 id=\"detail-titel\">Café De Hoek</h1>");
    fresh.shows("inkoop@dehoek.example");
    owner.get(&page).await.lacks(" autofocus");
    let account = stored_account(&pool, &page).await;
    assert_eq!(account.btw_id, None);
    assert!(account.on_account_allowed);
    assert_eq!(account.invoice_email, "factuur@dehoek.example");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_business_account_field_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = business_account(&owner).await;

    let shown = owner.get(&page).await;
    for field in [
        "company_name",
        "kvk",
        "btw_id",
        "invoice_address",
        "invoice_email",
        "on_account_allowed",
    ] {
        shown.shows(&format!("action=\"{}\"", account_field(&page, field)));
    }
    shown.lacks("name=\"contact_email\"");
    shown.lacks("<button type=\"submit\" class=\"button button-primary\"");
    shown.shows("hx-trigger=\"keyup changed delay:600ms, change, submit\"");

    let renamed = owner
        .htmx(
            &account_field(&page, "company_name"),
            &[("company_name", " Café De Hoek BV ")],
        )
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.shows("value=\"Café De Hoek BV\"");
    renamed.shows("<h1 id=\"detail-titel\">Café De Hoek BV</h1>");
    renamed.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");
    renamed.lacks("<html");
    renamed.lacks("role=\"alert\"");

    let typing = owner
        .htmx(
            &account_field(&page, "invoice_address"),
            &[("invoice_address", "Dorpsstraat 2\r\n")],
        )
        .await;
    assert_eq!(typing.status, StatusCode::OK, "{}", typing.text);
    typing.shows("Dorpsstraat 2\n</textarea>");
    assert_eq!(
        stored_account(&pool, &page).await.invoice_address,
        "Dorpsstraat 2",
        "stored trimmed"
    );

    for (field, value) in [
        ("kvk", "8765 4321"),
        ("btw_id", " NL123456789B01 "),
        ("invoice_email", "Boeken@DeHoek.example"),
        ("on_account_allowed", ""),
    ] {
        let fields: Vec<(&str, &str)> = if value.is_empty() {
            Vec::new()
        } else {
            vec![(field, value)]
        };
        let reply = owner.htmx(&account_field(&page, field), &fields).await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
        reply.shows(&format!("id=\"veld-{field}\""));
    }
    let saved = stored_account(&pool, &page).await;
    assert_eq!(saved.company_name, "Café De Hoek BV");
    assert_eq!(saved.kvk, "87654321");
    assert_eq!(saved.btw_id.as_deref(), Some("NL123456789B01"));
    assert_eq!(saved.invoice_email, "boeken@dehoek.example");
    assert!(!saved.on_account_allowed);
    assert_eq!(saved.invoice_address, "Dorpsstraat 2", "other fields stay");
    assert_eq!(saved.contact_email, "inkoop@dehoek.example");

    let cleared = owner
        .htmx(&account_field(&page, "btw_id"), &[("btw_id", " ")])
        .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(stored_account(&pool, &page).await.btw_id, None);

    let before = stored_account(&pool, &page).await;
    for (field, value, message) in [
        ("company_name", " ", "b2b-error-required"),
        ("kvk", "1234", "b2b-error-kvk"),
        ("invoice_address", "", "b2b-error-required"),
        ("invoice_email", "geen mail", "b2b-error-email"),
    ] {
        let reply = owner
            .htmx(&account_field(&page, field), &[(field, value)])
            .await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        reply.shows(&english(message));
        reply.shows("hx-swap-oob=\"beforeend:#toasts\"");
        reply.shows(&format!("id=\"toast-veld-{field}\" role=\"alert\""));
    }
    let long = "B".repeat(201);
    let refused = owner
        .htmx(
            &account_field(&page, "company_name"),
            &[("company_name", &long)],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("b2b-error-text"));
    assert_eq!(stored_account(&pool, &page).await, before);

    let plain = owner
        .post(&account_field(&page, "kvk"), &[("kvk", "12")])
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("b2b-error-kvk"));
    plain.shows("id=\"veld-company_name\"");
    owner
        .post(&account_field(&page, "kvk"), &[("kvk", "11223344")])
        .await
        .redirects_to(&page);
    assert_eq!(stored_account(&pool, &page).await.kvk, "11223344");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn business_account_saves_need_the_owner_and_a_known_field(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = business_account(&owner).await;
    assert_eq!(
        baker
            .htmx(
                &account_field(&page, "company_name"),
                &[("company_name", "Gestolen")]
            )
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    for path in [
        "/staff/business-accounts/999/veld/company_name".to_owned(),
        "/staff/business-accounts/x/veld/company_name".to_owned(),
        account_field(&page, "contact_email"),
        account_field(&page, "contact_name"),
        account_field(&page, "invoices"),
        account_field(&page, "order"),
    ] {
        assert_eq!(
            owner
                .htmx(
                    &path,
                    &[
                        ("company_name", "Gestolen"),
                        ("contact_email", "ander@example.org")
                    ]
                )
                .await
                .status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let account = stored_account(&pool, &page).await;
    assert_eq!(account.company_name, "Café De Hoek");
    assert_eq!(account.contact_email, "inkoop@dehoek.example");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn invoicing_and_ordering_on_account_stay_explicit_buttons(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let page = business_account(&owner).await;
    let shown = owner.get(&page).await;
    shown.shows(&format!("href=\"{page}/invoice\""));
    shown.shows(&format!("href=\"{page}/order\""));
    for form in shown.text.split("<form ").skip(1) {
        let head = form.split('>').next().unwrap_or_default();
        assert!(!head.contains("/invoices"), "{head}");
        assert!(!head.contains("/order\""), "{head}");
        if head.contains("class=\"autosave\"") {
            assert!(head.contains(&format!("action=\"{page}/veld/")), "{head}");
        }
    }
    for path in [format!("{page}/invoice"), format!("{page}/order")] {
        let action = owner.get(&path).await;
        assert_eq!(action.status, StatusCode::OK, "{path}");
        action.lacks("class=\"autosave\"");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unused_business_account_is_deleted_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let (day, bread) = open_drop(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = business_account(&owner).await;
    let delete = format!("{page}/verwijderen");

    let quiet = owner.get(&page).await;
    quiet.shows(&format!("href=\"{page}?verwijderen=1\""));
    quiet.lacks(&format!("action=\"{delete}\""));
    let asked = owner.get(&format!("{page}?verwijderen=1")).await;
    asked.shows(&english("inline-delete-ask"));
    asked.shows(&format!("action=\"{delete}\""));
    assert_eq!(baker.post(&delete, &[]).await.status, StatusCode::FORBIDDEN);
    owner
        .post(&delete, &[])
        .await
        .redirects_to("/staff/business-accounts?verwijderd=1");
    owner
        .get("/staff/business-accounts?verwijderd=1")
        .await
        .shows(&english("b2b-deleted"));
    assert_eq!(owner.get(&page).await.status, StatusCode::NOT_FOUND);
    assert_eq!(owner.post(&delete, &[]).await.status, StatusCode::NOT_FOUND);

    let used = business_account(&owner).await;
    let mut conn = pool.acquire().await.expect("conn");
    let slot = days::list_slots(&mut conn, day).await.expect("slots")[0].id;
    drop(conn);
    let pieces = format!("qty_{}", bread.get());
    let ordered = owner
        .post(
            &format!("{used}/order"),
            &[
                ("dag", &day.get().to_string()),
                ("slot", &slot.get().to_string()),
                ("product", &bread.get().to_string()),
                (&pieces, "1"),
            ],
        )
        .await;
    assert_eq!(ordered.status, StatusCode::SEE_OTHER, "{}", ordered.text);
    let shown = owner.get(&used).await;
    shown.shows(&english("b2b-delete-in-use"));
    shown.lacks(&format!("href=\"{used}?verwijderen=1\""));
    let refused = owner.post(&format!("{used}/verwijderen"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    refused.shows(&english("b2b-delete-in-use"));
    stored_account(&pool, &used).await;
}

/// Nieuw for a poll (ADR 0056): the question and the candidates. Returns its id.
async fn new_poll(baker: &Client<'_>, title: &str) -> i64 {
    baker
        .post(
            "/staff/polls/new",
            &[("title", title), ("options", "Spelt\nRogge")],
        )
        .await
        .opens_new("/staff/polls")
}

/// Where one setting of a poll's page saves (ADR 0056).
fn poll_field(id: i64, field: &str) -> String {
    format!("/staff/polls/{id}/veld/{field}")
}

async fn stored_poll(pool: &PgPool, id: i64) -> notify::polls::Poll {
    let mut conn = pool.acquire().await.expect("conn");
    notify::polls::get(&mut conn, domain::PollId::new(id))
        .await
        .expect("poll")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_poll_asks_the_question_and_candidates_and_opens_its_page(pool: PgPool) {
    let app = app(pool.clone());
    let bread = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    baker
        .get("/staff/polls")
        .await
        .shows("href=\"/staff/polls/new\" title=\"New poll\" aria-keyshortcuts=\"n\" data-new");
    let form = baker.get("/staff/polls/new").await;
    assert_eq!(form.status, StatusCode::OK);
    form.shows("name=\"title\"");
    form.shows("name=\"options\"");
    form.shows(&format!("name=\"product-{}\"", bread.get()));
    for later in ["closes_at", "bake_day", "public"] {
        form.lacks(&format!("name=\"{later}\""));
    }

    let few = baker
        .post(
            "/staff/polls/new",
            &[("title", "Welk brood?"), ("options", "Spelt")],
        )
        .await;
    assert_eq!(few.status, StatusCode::UNPROCESSABLE_ENTITY);
    few.shows(&english("poll-error-few"));
    let untitled = baker
        .post(
            "/staff/polls/new",
            &[("title", " "), ("options", "Spelt\nRogge")],
        )
        .await;
    assert_eq!(untitled.status, StatusCode::UNPROCESSABLE_ENTITY);
    untitled.shows(&english("poll-error-title"));

    let product_field = format!("product-{}", bread.get());
    let id = baker
        .post(
            "/staff/polls/new",
            &[
                ("title", " Welk brood? "),
                (&product_field, "ja"),
                ("options", "Spelt\n\nRogge"),
            ],
        )
        .await
        .opens_new("/staff/polls");
    let poll = stored_poll(&pool, id).await;
    assert_eq!(poll.title, "Welk brood?");
    assert_eq!(
        poll.options
            .iter()
            .map(|o| o.name.as_str())
            .collect::<Vec<_>>(),
        ["Desembrood wit", "Spelt", "Rogge"]
    );
    assert_eq!(
        poll.closes_at,
        "2026-12-01T19:00:00Z".parse::<Timestamp>().expect("time"),
        "a week ahead at 20:00 in the bakery"
    );
    assert!(!poll.public_results);
    assert_eq!(poll.bake_day, None);

    let page = baker.get(&format!("/staff/polls/{id}?nieuw=1")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.text.matches(" autofocus").count(), 1, "{}", page.text);
    page.shows("name=\"closes_at\" value=\"2026-12-01T20:00\" autofocus");
    page.shows("<h1 id=\"detail-titel\">Welk brood?</h1>");
    baker
        .get(&format!("/staff/polls/{id}"))
        .await
        .lacks(" autofocus");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_poll_setting_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let id = new_poll(&baker, "Welk brood?").await;
    let page = baker.get(&format!("/staff/polls/{id}")).await;
    for field in ["title", "closes_at", "bake_day", "public"] {
        page.shows(&format!("action=\"{}\"", poll_field(id, field)));
    }
    page.lacks("<button type=\"submit\" class=\"button button-primary\"");

    let renamed = baker
        .htmx(&poll_field(id, "title"), &[("title", " Welke rogge? ")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.shows("value=\"Welke rogge?\"");
    renamed.shows("<h1 id=\"detail-titel\">Welke rogge?</h1>");
    renamed.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");
    renamed.lacks("<html");
    renamed.lacks("role=\"alert\"");

    let day_value = day.get().to_string();
    for (field, fields) in [
        ("closes_at", vec![("closes_at", "2026-12-10T18:30")]),
        ("bake_day", vec![("bake_day", day_value.as_str())]),
        ("public", vec![("public", "ja")]),
    ] {
        let reply = baker.htmx(&poll_field(id, field), &fields).await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
        reply.shows(&format!("id=\"veld-{field}\""));
    }
    let saved = stored_poll(&pool, id).await;
    assert_eq!(saved.title, "Welke rogge?");
    assert_eq!(
        saved.closes_at,
        "2026-12-10T17:30:00Z".parse::<Timestamp>().expect("time")
    );
    assert_eq!(saved.bake_day, Some(day));
    assert!(saved.public_results);
    assert_eq!(saved.options.len(), 2, "the candidates stay");

    for (field, value, message) in [
        ("title", " ", "poll-error-title"),
        ("closes_at", "2026-11-24T10:00", "poll-error-closes"),
        ("closes_at", "morgen", "poll-error-closes"),
        ("bake_day", "999999", "poll-error-bake-day"),
    ] {
        let reply = baker.htmx(&poll_field(id, field), &[(field, value)]).await;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field} {value}"
        );
        reply.shows(&english(message));
        reply.shows(&format!("id=\"toast-veld-{field}\" role=\"alert\""));
    }
    assert_eq!(
        stored_poll(&pool, id).await,
        saved,
        "a time in the past never closes the poll by autosave"
    );

    let cleared = baker
        .htmx(&poll_field(id, "bake_day"), &[("bake_day", "")])
        .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(stored_poll(&pool, id).await.bake_day, None);

    let plain = baker.post(&poll_field(id, "title"), &[("title", "")]).await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("poll-error-title"));
    plain.shows("id=\"veld-public\"");
    baker
        .post(&poll_field(id, "title"), &[("title", "Welk brood?")])
        .await
        .redirects_to(&format!("/staff/polls/{id}"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn closing_a_poll_is_an_explicit_button(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let id = new_poll(&baker, "Welk brood?").await;
    let path = format!("/staff/polls/{id}");
    let close = format!("{path}/close");

    let page = baker.get(&path).await;
    let mut closing = Vec::new();
    for form in page.text.split("<form ").skip(1) {
        let head = form.split('>').next().unwrap_or_default();
        if head.contains("class=\"autosave\"") {
            assert!(head.contains(&format!("action=\"{path}/veld/")), "{head}");
        }
        if head.contains(&format!("action=\"{close}\"")) {
            assert!(!head.contains("hx-"), "closing is a plain form: {head}");
            closing.push(head);
        }
    }
    assert_eq!(closing.len(), 1, "{}", page.text);
    for field in ["close", "closed", "open", "options"] {
        assert_eq!(
            baker
                .htmx(&poll_field(id, field), &[("closes_at", "2026-11-24T09:00")])
                .await
                .status,
            StatusCode::NOT_FOUND,
            "{field}"
        );
    }
    assert_eq!(
        counter.post(&close, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    assert!(stored_poll(&pool, id).await.is_open(app.clock.now()));

    baker.post(&close, &[]).await.redirects_to(&path);
    let closed = stored_poll(&pool, id).await;
    assert!(!closed.is_open(app.clock.now()));
    let shown = baker.get(&path).await;
    shown.lacks(&format!("action=\"{close}\""));
    shown.lacks("name=\"closes_at\"");
    shown.shows(&english("poll-closed"));
    baker.post(&close, &[]).await.redirects_to(&path);
    let reopen = baker
        .htmx(
            &poll_field(id, "closes_at"),
            &[("closes_at", "2026-12-24T10:00")],
        )
        .await;
    assert_eq!(reopen.status, StatusCode::UNPROCESSABLE_ENTITY);
    reopen.shows(&english("poll-error-reopen"));
    let public = baker
        .htmx(&poll_field(id, "public"), &[("public", "ja")])
        .await;
    assert_eq!(public.status, StatusCode::OK, "{}", public.text);
    assert_eq!(stored_poll(&pool, id).await.closes_at, closed.closes_at);
    assert_eq!(
        baker.post("/staff/polls/999999/close", &[]).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_poll_without_votes_is_deleted_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let id = new_poll(&baker, "Welk brood?").await;
    let page = format!("/staff/polls/{id}");
    let delete = format!("{page}/verwijderen");
    baker
        .get(&page)
        .await
        .shows(&format!("href=\"{page}?verwijderen=1\""));
    baker
        .get(&format!("{page}?verwijderen=1"))
        .await
        .shows(&format!("action=\"{delete}\""));
    assert_eq!(
        counter.post(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    baker
        .post(&delete, &[])
        .await
        .redirects_to("/staff/polls?verwijderd=1");
    baker
        .get("/staff/polls?verwijderd=1")
        .await
        .shows(&english("poll-deleted"));
    assert_eq!(baker.get(&page).await.status, StatusCode::NOT_FOUND);

    let voted = new_poll(&baker, "Welke rogge?").await;
    let option = stored_poll(&pool, voted).await.options[0].id.get();
    sqlx::query(
        "INSERT INTO vote (poll_id, poll_option_id, email, confirmed_at, created_at)
        VALUES ($1, $2, 'stemmer@example.nl', now(), now())",
    )
    .bind(voted)
    .bind(option)
    .execute(&pool)
    .await
    .expect("vote");
    let used = format!("/staff/polls/{voted}");
    let shown = baker.get(&used).await;
    shown.shows(&english("poll-delete-in-use"));
    shown.lacks(&format!("href=\"{used}?verwijderen=1\""));
    let refused = baker.post(&format!("{used}/verwijderen"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    refused.shows(&english("poll-delete-in-use"));
    stored_poll(&pool, voted).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_list_ignores_a_saved_id_it_does_not_show(pool: PgPool) {
    let app = app(pool);
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let missing = owner.get("/staff/charities?opgeslagen=999999").await;
    missing.shows(&english("saved"));
    missing.lacks("table-row-saved");
    for query in ["toegevoegd=x", "opgeslagen=%3Cb%3E"] {
        let page = owner.get(&format!("/staff/charities?{query}")).await;
        assert_eq!(page.status, StatusCode::OK);
        page.shows("<div id=\"status\" role=\"status\"></div>");
        page.lacks("table-row-saved");
        page.lacks("<b>");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_bread_drop_the_list_does_not_show_opens_on_its_own_page(pool: PgPool) {
    let app = app(pool);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let created = baker
        .post(
            "/staff/bake-days/new",
            &[("date", "2028-12-02"), ("location_id", "1")],
        )
        .await;
    assert_eq!(created.status, StatusCode::SEE_OTHER, "{}", created.text);
    let location = created.header(LOCATION.as_str());
    assert!(
        location.starts_with("/staff/bake-days/") && location.ends_with("?opgeslagen=1"),
        "{location}"
    );
}

fn found_none(q: &str) -> String {
    english_with("search-none", &[("q", q)])
}

async fn charity_named(pool: &PgPool, name: &str) -> CharityId {
    let mut conn = pool.acquire().await.expect("conn");
    charities::create(
        &mut conn,
        &CharityInput {
            name: name.to_owned(),
            description: String::new(),
            url: "https://example.org".to_owned(),
            logo_path: None,
            iban: None,
            anbi_rsin: None,
        },
    )
    .await
    .expect("charity")
    .id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn charities_are_found_ignoring_case_and_accents(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    charity_named(&pool, "Crème de la Crème").await;
    charity_named(&pool, "Voedselbank").await;

    let page = owner.get("/staff/charities?q=CREME").await;
    page.shows("Crème de la Crème");
    page.lacks("Voedselbank");
    page.shows(
        "<form class=\"search\" method=\"get\" action=\"/staff/charities\" role=\"search\" hx-get=\"/staff/charities\" hx-trigger=\"submit, input changed delay:250ms from:#q, search from:#q, change\"",
    );
    page.shows("hx-replace-url=\"true\"");
    page.shows("name=\"q\" value=\"CREME\"");
    page.shows(&format!(
        "<p class=\"visually-hidden\" id=\"zoekresultaat\" aria-live=\"polite\">{}</p>",
        english_count("search-count", 1)
    ));

    let both = owner.get("/staff/charities?q=").await;
    both.shows("Crème de la Crème");
    both.shows("Voedselbank");

    let none = owner.get("/staff/charities?q=rogge").await;
    none.shows(&found_none("rogge"));
    none.lacks("Voedselbank");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_search_term_is_only_text(pool: PgPool) {
    let app = app(pool.clone());
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    charity_named(&pool, "Voedselbank").await;
    let attack = "%27%3B+DROP+TABLE+charity%3B+--+%3Cscript%3E";
    let page = owner.get(&format!("/staff/charities?q={attack}")).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&found_none("'; DROP TABLE charity; -- &#60;script&#62;"));
    page.lacks("<script>");
    owner.get("/staff/charities").await.shows("Voedselbank");

    let long = "a".repeat(300);
    let page = owner.get(&format!("/staff/charities?q={long}")).await;
    page.shows(&format!("value=\"{}\"", "a".repeat(100)));
    page.lacks(&"a".repeat(101));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn products_ingredients_recipes_and_polls_are_searched_by_name(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    product(&pool).await;
    new_product(&baker, "Spelt").await;
    let page = baker.get("/staff/products?q=desem").await;
    page.shows("Desembrood wit");
    page.lacks(">Spelt<");
    baker
        .get("/staff/products?q=haver")
        .await
        .shows(&found_none("haver"));

    for (name, role) in [("Speltbloem", "flour"), ("Zeezout", "other")] {
        baker
            .post("/staff/ingredients/new", &[("name", name), ("role", role)])
            .await
            .opens_new("/staff/ingredients");
    }
    let page = baker.get("/staff/ingredients?q=spelt").await;
    page.shows("Speltbloem");
    page.lacks("Zeezout");

    for name in ["Rogge", "Desem"] {
        baker
            .post("/staff/recipes/new", &[("name", name), ("kind", "dough")])
            .await
            .opens_new("/staff/recipes");
    }
    let page = baker.get("/staff/recipes?q=rog").await;
    page.shows(">Rogge<");
    page.lacks(">Desem<");

    for title in ["Welk brood?", "Welke taart?"] {
        baker
            .post(
                "/staff/polls/new",
                &[
                    ("title", title),
                    ("closes_at", "2026-12-01T20:00"),
                    ("options", "Spelt\nRogge"),
                ],
            )
            .await
            .opens_new("/staff/polls");
    }
    let page = baker.get("/staff/polls?q=taart").await;
    page.shows("Welke taart?");
    page.lacks("Welk brood?");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn business_customers_are_found_by_name_kvk_or_email(pool: PgPool) {
    let app = app(pool);
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    business_account(&owner).await;
    owner
        .post(
            "/staff/business-accounts/new",
            &business_form(&[
                ("company_name", "Bakkerij Om De Hoek"),
                ("kvk", "87654321"),
                ("invoice_email", "boeken@omdehoek.example"),
                ("contact_email", "inkoop@omdehoek.example"),
            ]),
        )
        .await
        .opens_new("/staff/business-accounts");
    for q in ["cafe", "12345678", "FACTUUR@dehoek"] {
        let page = owner.get(&format!("/staff/business-accounts?q={q}")).await;
        page.shows("Café De Hoek");
        page.lacks("Bakkerij Om De Hoek");
    }
    owner
        .get("/staff/business-accounts?q=boeken%40omdehoek.example")
        .await
        .shows("Bakkerij Om De Hoek");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn bread_drops_are_found_by_date(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    saturday(&pool).await;
    saturday_after(&pool).await;
    for q in ["5+december", "05-12", "2026-12-05", "saturday+5"] {
        let page = baker.get(&format!("/staff/bake-days?q={q}")).await;
        page.shows("Saturday 5 December 2026");
        page.lacks("12 December 2026");
    }
    baker
        .get("/staff/bake-days?q=juli")
        .await
        .shows(&found_none("juli"));
    let orders = baker.get("/staff/orders?q=05-12").await;
    orders.shows("Saturday 5 December 2026");
    orders.lacks("12 December 2026");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn orders_of_a_bread_drop_are_found_by_number_name_or_email(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let list = format!("/staff/bake-days/{}/orders", paid.day.get());
    let number = paid.order.number.to_string();
    for q in [number.as_str(), "test+klant", "KLANT%40example.org"] {
        owner
            .get(&format!("{list}?q={q}"))
            .await
            .shows(&format!(">{number}<"));
    }
    let none = owner.get(&format!("{list}?q=iemand%40anders.nl")).await;
    none.shows(&found_none("iemand@anders.nl"));
    none.lacks(&format!(">{number}<"));
    let filtered = owner.get(&format!("{list}?status=paid&q=klant")).await;
    let form = filtered
        .text
        .split("<form class=\"search\"")
        .nth(1)
        .and_then(|rest| rest.split("</form>").next())
        .expect("one search form");
    assert!(form.contains("<option value=\"paid\" selected>"), "{form}");
    assert!(form.contains("name=\"q\" value=\"klant\""), "{form}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn searching_keeps_the_role_guards(pool: PgPool) {
    let app = app(pool);
    let counter = client(&app, "Balie Bo", Role::Counter).await;
    for path in [
        "/staff/products?q=a",
        "/staff/ingredients?q=a",
        "/staff/recipes?q=a",
        "/staff/charities?q=a",
        "/staff/business-accounts?q=a",
    ] {
        assert_eq!(
            counter.get(path).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_searched_email_address_never_reaches_the_logs(pool: PgPool) {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);
    impl Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    tracing::info!("search log test starts");
    let orders = format!("/staff/bake-days/{}/orders", paid.day.get());
    for list in [
        orders.as_str(),
        "/staff/orders",
        "/staff/bake-days",
        "/staff/business-accounts",
        "/staff/products",
        "/staff/ingredients",
        "/staff/recipes",
        "/staff/charities",
        "/staff/polls",
        "/staff/zoeken",
    ] {
        let path = format!("{list}?q=geheim%40example.nl");
        assert_eq!(owner.get(&path).await.status, StatusCode::OK, "{path}");
    }
    let logs = String::from_utf8(captured.0.lock().expect("lock").clone()).expect("utf-8");
    assert!(logs.contains("search log test starts"), "the capture works");
    assert!(!logs.contains("geheim"), "{logs}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn find_orders_without_the_drop_date(pool: PgPool) {
    let app = app(pool);
    let paid = paid_order(&app).await;
    let owner = client(&app, "Owner", Role::Owner).await;
    let counter = client(&app, "Counter", Role::Counter).await;
    let href = format!("href=\"/staff/orders/{}\"", paid.order.id.get());
    let route = "/staff/zoeken";
    let number = paid.order.number.to_string();
    for path in ["/staff/orders", "/staff", "/staff/zoeken"] {
        let response = owner.get(path).await;
        let dialog = response
            .text
            .split_once("id=\"zoek-overal\"")
            .expect("search dialog")
            .1;
        let first = dialog.split_once("<input ").expect("input").1;
        assert!(first.starts_with("class=\"field-input\" type=\"search\""));
        assert!(first.contains("name=\"_csrf\" value=\""));
    }
    counter.post(route, &[("q", &number)]).await.shows(&href);
    owner
        .post(route, &[("q", "KLANT@EXAMPLE.ORG")])
        .await
        .shows(&href);
    owner
        .post(route, &[("q", "klant@example")])
        .await
        .lacks(&href);
    counter
        .post(route, &[("q", "klant@example.org")])
        .await
        .lacks(&href);
    owner
        .get("/staff/zoeken?q=klant%40example.org")
        .await
        .lacks(&href);
    let page = owner.get("/staff").await;
    page.shows(&english("staff-group-impact"));
    page.shows(&english("staff-group-bakery"));
    page.shows(&format!("/staff/bake-days/{}/orders", paid.day.get()));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn find_orders_with_the_entire_checkout_address(pool: PgPool) {
    let app = app(pool);
    let paid = paid_order(&app).await;
    let owner = client(&app, "Owner", Role::Owner).await;
    let href = format!("href=\"/staff/orders/{}\"", paid.order.id.get());
    let email = format!(
        "{}@{}.{}.{}.example.org",
        "a".repeat(62),
        "b".repeat(60),
        "c".repeat(60),
        "d".repeat(57)
    );
    assert_eq!(email.len(), 254);
    sqlx::query("UPDATE customer SET email = $1 WHERE email = 'klant@example.org'")
        .bind(&email)
        .execute(&app.pool)
        .await
        .unwrap();
    let route = "/staff/zoeken";
    let page = owner.post(route, &[("q", &email)]).await;
    page.shows(&href);
    page.shows(&format!("value=\"{email}\" maxlength=\"254\""));
    page.shows("id=\"zoek-overal-q\" name=\"q\" maxlength=\"254\"");
    owner
        .post(route, &[("q", &format!("{email}x"))])
        .await
        .lacks(&href);
    owner
        .post(route, &[("q", &email[..100])])
        .await
        .lacks(&href);
}

/// ⌘K (ADR 0056): one search over the lists you may open, grouped by type.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_search_everywhere_groups_what_you_may_open(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Balie Bo", Role::Counter).await;
    let ingredient = owner
        .post(
            "/staff/ingredients/new",
            &[("name", "Desem"), ("role", "starter"), ("hydration", "100")],
        )
        .await
        .opens_new("/staff/ingredients");
    let recipe = owner
        .post(
            "/staff/recipes/new",
            &[("name", "Desembrood"), ("kind", "dough")],
        )
        .await
        .opens_new("/staff/recipes");
    let charity: i64 = sqlx::query_scalar(
        "INSERT INTO charity (name, description, url)
        VALUES ('Desem voor iedereen', 'Brood voor wie het nodig heeft.', 'https://example.org/desem')
        RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("charity");
    let account = business_account(&owner).await;
    let bread: i64 = sqlx::query_scalar("SELECT id FROM product LIMIT 1")
        .fetch_one(&pool)
        .await
        .expect("product");

    let found = owner.get("/staff/zoeken?q=desem").await;
    assert_eq!(found.status, StatusCode::OK, "{}", found.text);
    let groups = [
        ("quick-search-products", format!("/staff/products/{bread}")),
        (
            "quick-search-ingredients",
            format!("/staff/ingredients/{ingredient}"),
        ),
        ("quick-search-recipes", format!("/staff/recipes/{recipe}")),
        (
            "quick-search-charities",
            format!("/staff/charities/{charity}"),
        ),
    ];
    let mut at = 0;
    for (heading, href) in &groups {
        let heading = english(heading);
        let next = found.text[at..]
            .find(&format!(">{heading}</h3>"))
            .unwrap_or_else(|| panic!("{heading} after the groups before it"));
        at += next;
        found.shows(&format!("href=\"{href}\""));
    }
    found.lacks(&format!(">{}</h3>", english("quick-search-drops")));

    let day = owner.get("/staff/zoeken?q=5+december").await;
    day.shows(&format!(">{}</h3>", english("quick-search-drops")));
    day.shows(&format!("href=\"/staff/bake-days/{}\"", paid.day.get()));

    owner
        .get("/staff/zoeken?q=hoek")
        .await
        .shows(&format!("href=\"{account}\""));
    owner
        .get("/staff/zoeken?q=12345678")
        .await
        .shows(&format!("href=\"{account}\""));
    let by_email = owner.get("/staff/zoeken?q=factuur%40dehoek").await;
    by_email.lacks(&format!("href=\"{account}\""));
    let customer = owner.get("/staff/zoeken?q=klant").await;
    customer.lacks("Test Klant");
    customer.lacks("klant@example.org");
    customer.shows(&english_with("search-none", &[("q", "klant")]));

    let ordering = baker.get("/staff/zoeken?q=hoek").await;
    ordering.shows(&format!("href=\"{account}/order\""));
    ordering.lacks(&format!("href=\"{account}\""));
    let baked = baker.get("/staff/zoeken?q=desem").await;
    baked.shows(&format!("href=\"/staff/ingredients/{ingredient}\""));
    baked.lacks(&format!("href=\"/staff/charities/{charity}\""));
    let counted = counter.get("/staff/zoeken?q=desem").await;
    assert_eq!(counted.status, StatusCode::OK);
    counted.lacks(&format!("href=\"/staff/ingredients/{ingredient}\""));
    counted.lacks(&format!("href=\"/staff/products/{bread}\""));

    let fragment = owner
        .send(
            Request::get("/staff/zoeken?q=desem")
                .header(COOKIE, &owner.cookie)
                .header("hx-request", "true")
                .body(Body::empty())
                .expect("request"),
        )
        .await;
    assert_eq!(fragment.status, StatusCode::OK);
    fragment.lacks("<html");
    fragment.shows(&format!("href=\"/staff/ingredients/{ingredient}\""));
    let empty = owner.get("/staff/zoeken").await;
    assert_eq!(empty.status, StatusCode::OK);
    empty.lacks(&format!("href=\"/staff/ingredients/{ingredient}\""));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_owner_picks_who_reads_recipe_photos(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    assert_eq!(
        baker
            .post(
                "/staff/settings/veld/import_provider",
                &[("import_provider", "claude")]
            )
            .await
            .status,
        StatusCode::FORBIDDEN
    );

    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let settings = owner.get("/staff/settings").await;
    settings.shows(&english("settings-import-provider"));
    let not_set_up = english("settings-import-provider-not-set-up");
    settings.shows(&format!(
        "<option value=\"local\" selected>{} {not_set_up}</option>",
        english("settings-import-provider-local")
    ));
    settings.shows(&format!(
        "<option value=\"gemini\">{} {not_set_up}</option>",
        english("settings-import-provider-gemini")
    ));

    owner
        .post(
            "/staff/settings/veld/import_provider",
            &[("import_provider", "claude")],
        )
        .await
        .redirects_to("/staff/settings");
    let saved = owner
        .htmx(
            "/staff/settings/veld/import_provider",
            &[("import_provider", " gemini ")],
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows("<form class=\"autosave\" id=\"veld-import_provider\"");
    saved.shows("<option value=\"gemini\" selected>");

    for wrong in ["openai", ""] {
        let refused = owner
            .post(
                "/staff/settings/veld/import_provider",
                &[("import_provider", wrong)],
            )
            .await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{wrong:?}"
        );
        refused.shows(&english("settings-import-provider-error"));
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        catalog::company::import_provider(&mut conn)
            .await
            .expect("provider"),
        domain::AiProvider::Gemini
    );
}

/// The mail the shop's own alert would send for `kind`, composed as `jobs` does.
async fn alert_mail(
    pool: &PgPool,
    day: BakeDayId,
    kind: notify::DropAlertKind,
) -> notify::DropMail {
    let mut conn = pool.acquire().await.expect("conn");
    let drop = bakedays::calendar::announcement(&mut conn, day)
        .await
        .expect("announcement");
    let links = notify::subscribers::Links::new("https://broodvoorweldadigheid.nl");
    let news = jobs::drop_alerts::news(&drop, kind, &links).expect("pickup slot");
    let company = notify::Company::load(&mut conn).await.expect("company");
    let i18n = Translator::dutch().expect("Dutch texts");
    notify::Composer::new(&i18n, &company)
        .drop_mail(&news)
        .expect("mail")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bake_day_page_offers_the_alert_as_newsletter_mail_to_copy(pool: PgPool) {
    use notify::DropAlertKind::{MenuPublished, OrderingOpen};
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    let bread = product(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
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
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}", day.get());
    let title = english("day-mail-title");

    let draft = baker.get(&path).await;
    assert_eq!(draft.status, StatusCode::OK, "{}", draft.text);
    draft.lacks(&title);

    sqlx::query(
        "UPDATE bake_day SET menu_publish_at = '2026-11-28T08:00:00Z',
            opens_at = '2026-11-30T08:00:00Z' WHERE id = $1",
    )
    .bind(day.get())
    .execute(&pool)
    .await
    .expect("times");
    let planned = baker.get(&path).await;
    planned.shows(&title);
    planned.shows(&english("day-mail-intro"));
    for (kind, heading, subject_id, text_id) in [
        (
            MenuPublished,
            "day-mail-menu",
            "mail-menu-subject",
            "mail-menu-text",
        ),
        (
            OrderingOpen,
            "day-mail-open",
            "mail-open-subject",
            "mail-open-text",
        ),
    ] {
        let mail = alert_mail(&pool, day, kind).await;
        planned.shows(&format!(">{}</h3>", english(heading)));
        planned.shows(&format!(
            "id=\"{subject_id}\" name=\"{subject_id}\" value=\"{}\" readonly>",
            mail.subject
        ));
        planned.shows(&format!(" readonly>{}</textarea>", mail.text));
        planned.shows(&format!("data-copy=\"{subject_id}\""));
        planned.shows(&format!("data-copy=\"{text_id}\""));
        assert!(
            mail.text.contains("Ophaalmoment: zaterdag 5 december 2026"),
            "{}",
            mail.text
        );
        assert!(mail.text.contains("Bestel-deadline: "), "{}", mail.text);
        assert!(
            mail.text
                .contains("Goed doel: Normale verkoop, zonder goed doel"),
            "{}",
            mail.text
        );
        assert!(
            mail.text.contains("- Desembrood wit, €\u{a0}6,50"),
            "{}",
            mail.text
        );
        assert!(
            mail.text.contains(&format!(
                "https://broodvoorweldadigheid.nl/drops/{}",
                day.get()
            )),
            "{}",
            mail.text
        );
        assert!(!mail.text.contains("fmeld"), "{}", mail.text);
    }

    approve(&pool, bread).await;
    baker.htmx(&format!("{path}/open"), &[]).await;
    let open = baker.get(&path).await;
    open.shows(&title);
    open.shows(&alert_mail(&pool, day, OrderingOpen).await.text);
    open.lacks(&english("day-mail-menu"));
    open.lacks("mail-menu-text");

    drop_alerts(&pool, true).await;
    baker.get(&path).await.lacks(&title);
    drop_alerts(&pool, false).await;

    app.clock.set(ts("2026-12-04T12:00:00Z"));
    let baker = client(&app, "Bakker Bea", Role::Baker).await;
    let late = baker.get(&path).await;
    assert_eq!(late.status, StatusCode::OK, "{}", late.text);
    late.lacks(&title);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_newsletter_mail_waits_for_a_pickup_slot(pool: PgPool) {
    let app = app(pool.clone());
    let day = saturday(&pool).await;
    sqlx::query("UPDATE bake_day SET menu_publish_at = '2026-11-28T08:00:00Z' WHERE id = $1")
        .bind(day.get())
        .execute(&pool)
        .await
        .expect("time");
    sqlx::query("DELETE FROM pickup_slot WHERE bake_day_id = $1")
        .bind(day.get())
        .execute(&pool)
        .await
        .expect("slots");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.get(&format!("/staff/bake-days/{}", day.get())).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("day-mail-title"));
    page.shows(&english("day-mail-no-slot"));
    page.lacks("mail-menu-text");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bake_day_page_still_opens_when_the_newsletter_mail_cannot_be_made(pool: PgPool) {
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "PUBLIC_URL" => Some("http://localhost:8080".to_string()),
        _ => None,
    })
    .expect("config");
    let clock = Arc::new(FakeClock::new(ts(NOW)));
    let mollie = Arc::new(FakePaymentProvider::new());
    let state = AppState::new(
        pool.clone(),
        Translator::dutch().expect("Dutch texts"),
        config,
    )
    .with_clock(clock.clone())
    .with_payments(mollie.clone());
    let app = App {
        router: server::router(state),
        pool: pool.clone(),
        clock,
        mollie,
    };
    let day = saturday(&pool).await;
    sqlx::query("UPDATE bake_day SET menu_publish_at = '2026-11-28T08:00:00Z' WHERE id = $1")
        .bind(day.get())
        .execute(&pool)
        .await
        .expect("time");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.get(&format!("/staff/bake-days/{}", day.get())).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    page.shows(&english("day-mail-title"));
    page.shows(&english("day-mail-failed"));
    page.lacks("mail-menu-text");
}

/// ADR 0066: the "Instagram post" card on the bake day page and its settings.
#[cfg(feature = "ai")]
mod instagram {
    use std::collections::VecDeque;
    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use ai::social;
    use ai::tasks::Status;
    use axum::routing::post;
    use catalog::company;
    use server::ai_reader::Reader;

    use super::*;

    const SETTINGS: &str = "/staff/settings";

    /// An OpenAI-compatible server that answers with canned captions, in order.
    async fn fake_model(captions: &[&str]) -> String {
        let replies: VecDeque<String> = captions
            .iter()
            .map(|caption| {
                serde_json::json!({
                    "model": "fake-writer",
                    "choices": [{
                        "message": {
                            "content": serde_json::json!({ "caption": caption }).to_string(),
                        },
                        "finish_reason": "stop",
                    }],
                })
                .to_string()
            })
            .collect();
        let replies = Arc::new(Mutex::new(replies));
        let model = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let replies = Arc::clone(&replies);
                async move {
                    let reply = replies
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pop_front();
                    match reply {
                        Some(body) => (StatusCode::OK, [(CONTENT_TYPE, "application/json")], body),
                        None => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            [(CONTENT_TYPE, "text/plain")],
                            "no reply left".to_owned(),
                        ),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move { axum::serve(listener, model).await });
        url
    }

    fn app_with_model(pool: PgPool, url: &str) -> App {
        let providers = ai::Providers::from_vars(|name| match name {
            "AI_BASE_URL" => Some(url.to_owned()),
            "AI_MODEL" => Some("fake-writer".to_owned()),
            "AI_TIMEOUT_SECS" => Some("5".to_owned()),
            _ => None,
        })
        .expect("providers");
        let config = Config::from_lookup(|key| {
            (key == "DATABASE_URL").then(|| "postgres://unused/db".to_string())
        })
        .expect("config");
        let clock = Arc::new(FakeClock::new(ts(NOW)));
        let mollie = Arc::new(FakePaymentProvider::new());
        let state = AppState::new(
            pool.clone(),
            Translator::dutch().expect("Dutch texts"),
            config,
        )
        .with_clock(clock.clone())
        .with_payments(mollie.clone())
        .with_ai(Reader::new(providers));
        App {
            router: server::router(state),
            pool,
            clock,
            mollie,
        }
    }

    async fn drafts(pool: &PgPool, day: BakeDayId) -> Vec<social::Draft> {
        let mut conn = pool.acquire().await.expect("conn");
        social::for_day(&mut conn, day).await.expect("drafts")
    }

    /// The drafts once the newest is written or has failed, newest first.
    async fn written(pool: &PgPool, day: BakeDayId) -> Vec<social::Draft> {
        for _ in 0..200 {
            let drafts = drafts(pool, day).await;
            if drafts
                .first()
                .is_some_and(|draft| matches!(draft.task.status, Status::Done | Status::Failed))
            {
                return drafts;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the post was not written in time");
    }

    /// A drop for a charity with bread on the range.
    async fn drop_with_bread(pool: &PgPool) -> BakeDayId {
        let mut conn = pool.acquire().await.expect("conn");
        let charity = charities::create(
            &mut conn,
            &CharityInput {
                name: "Voedselbank Voorbeeld".to_owned(),
                description: "Eten voor wie het nodig heeft.".to_owned(),
                url: "https://example.org".to_owned(),
                ..CharityInput::default()
            },
        )
        .await
        .expect("charity");
        drop(conn);
        let day = saturday_for(pool, Some(charity.id)).await;
        let bread = product(pool).await;
        let mut conn = pool.acquire().await.expect("conn");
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
        day
    }

    const FIRST: &str = "Zaterdag bak ik weer Desembrood wit.\n\nBestellen via de link in bio.";
    const SECOND: &str = "Kom vrijdag om 10:30 langs! #brood www.voorbeeld.example";

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn a_post_is_written_shown_and_written_again_with_a_wish(pool: PgPool) {
        let url = fake_model(&[FIRST, SECOND]).await;
        let app = app_with_model(pool.clone(), &url);
        let day = drop_with_bread(&pool).await;
        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        let path = format!("/staff/bake-days/{}", day.get());
        let write = format!("{path}/instagram");

        let empty = baker.get(&path).await;
        assert_eq!(empty.status, StatusCode::OK, "{}", empty.text);
        empty.shows(&english("instagram-title"));
        empty.shows(&format!("action=\"{write}\""));
        empty.shows(&english("instagram-write"));
        empty.lacks(&english("instagram-again"));
        empty.lacks("hx-trigger=\"every 2s\"");
        empty.lacks("instagram-template");
        empty.lacks("name=\"read_with\"");

        baker
            .post(&write, &[("hint", ""), ("read_with", "claude")])
            .await
            .redirects_to(&format!("{path}#instagram"));
        let stored = written(&pool, day).await;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].task.status, Status::Done);
        assert_eq!(stored[0].task.model, "local:fake-writer");
        assert_eq!(stored[0].caption().as_deref(), Some(FIRST));
        let prompt = &stored[0].task.prompt;
        assert!(prompt.starts_with(company::DEFAULT_INSTAGRAM_INSTRUCTIONS));
        assert!(prompt.contains(company::DEFAULT_INSTAGRAM_STYLE));
        let bread = format!(
            "  - Desembrood wit; Licht zuur; 800 g; {}\n",
            Translator::dutch().expect("Dutch texts").money(650)
        );
        for fact in [
            "- Bake day: zaterdag 5 december 2026\n",
            "between 11:00 and 12:00, at De Proef",
            "- Order deadline: donderdag 3 december 2026, 20:00\n",
            bread.as_str(),
            "- Charity: Voedselbank Voorbeeld; Eten voor wie het nodig heeft.\n",
        ] {
            assert!(prompt.contains(fact), "{fact}\n{prompt}");
        }
        assert!(!prompt.contains("Earlier draft"));

        let done = baker.get(&path).await;
        let field = format!("instagram-draft-{}", stored[0].task.id.get());
        done.shows(&format!(
            "<textarea class=\"field-input\" id=\"{field}\" name=\"{field}\""
        ));
        done.shows(&format!(">{FIRST}</textarea>"));
        done.shows(&format!("data-copy=\"{field}\""));
        done.shows(&english("instagram-again"));
        done.lacks("hx-trigger=\"every 2s\"");
        let (_, card) = done
            .text
            .split_once("<h2 id=\"instagram\">")
            .expect("Instagram card");
        assert!(!card.contains("class=\"alert alert-warning\""), "{card}");
        done.lacks(&english("instagram-earlier"));

        baker
            .post(
                &write,
                &[("hint", " korter,\n en vrolijker "), ("read_with", "local")],
            )
            .await
            .redirects_to(&format!("{path}#instagram"));
        let stored = written(&pool, day).await;
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[0].hint, "korter, en vrolijker");
        assert_eq!(stored[0].caption().as_deref(), Some(SECOND));
        let prompt = &stored[0].task.prompt;
        assert!(prompt.contains("Write a clearly different one"));
        assert!(prompt.contains(&format!("Earlier draft 1:\n{FIRST}")));
        assert!(prompt.contains("The baker's wish for this draft: korter, en vrolijker\n"));

        let again = baker.get(&path).await;
        again.shows(&format!(">{SECOND}</textarea>"));
        again.shows("korter, en vrolijker");
        for warning in [
            english("instagram-warning-url"),
            english("instagram-warning-hashtag"),
            english_with("instagram-warning-time", &[("time", "10:30")]),
            english_with("instagram-warning-day", &[("day", "vrijdag")]),
        ] {
            again.shows(&warning);
        }
        again.shows(&english("instagram-earlier"));
        let third = baker.post(&write, &[]).await;
        third.redirects_to(&format!("{path}#instagram"));
        written(&pool, day).await;
        let failed = baker.get(&path).await;
        failed.shows(&english("instagram-failed"));
        failed.shows(&english("instagram-warning-url"));
        failed.shows(&format!(">{SECOND}</textarea>"));
        let newest = again.text.find(SECOND).expect("the new draft");
        let older = again.text.find(FIRST).expect("the earlier draft");
        assert!(newest < older, "newest first");
        again.shows(&format!(
            "data-copy=\"instagram-draft-{}\"",
            stored[1].task.id.get()
        ));
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn the_card_waits_for_a_draft_and_says_when_it_failed(pool: PgPool) {
        let url = fake_model(&[]).await;
        let app = app_with_model(pool.clone(), &url);
        let day = drop_with_bread(&pool).await;
        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        let path = format!("/staff/bake-days/{}", day.get());

        let mut conn = pool.acquire().await.expect("conn");
        let facts = "Facts (use only these; add no others):\n- Bakery: Test";
        let prompt = social::Prompt {
            system: "s".to_owned(),
            user: facts.to_owned(),
        };
        social::create(
            &mut conn,
            app.clock.as_ref(),
            &social::NewDraft {
                day,
                model: "local:fake-writer",
                prompt: &prompt,
                facts,
                no_hashtags: true,
                hint: "",
                staff_user_id: None,
            },
        )
        .await
        .expect("draft");
        drop(conn);
        let waiting = baker.get(&path).await;
        waiting.shows(&english("instagram-writing"));
        waiting.shows(&format!(
            "id=\"instagram-latest\" hx-get=\"{path}\" hx-trigger=\"every 2s\" \
             hx-select=\"#instagram-latest\""
        ));
        waiting.shows("<details class=\"disclosure\" open>");

        baker
            .post(&format!("{path}/instagram"), &[])
            .await
            .redirects_to(&format!("{path}#instagram"));
        assert_eq!(drafts(&pool, day).await.len(), 1, "one draft at a time");

        app.clock.advance(jiff::SignedDuration::from_hours(1));
        let stale = sign_in(&app, &staff(&pool, "Bakker Bea", Role::Baker).await).await;
        let lost = stale.get(&path).await;
        lost.shows("<details class=\"disclosure\" open>");
        lost.shows(&english("instagram-failed"));
        lost.shows(&english("instagram-interrupted"));
        lost.lacks("hx-trigger=\"every 2s\"");

        stale
            .post(&format!("{path}/instagram"), &[])
            .await
            .redirects_to(&format!("{path}#instagram"));
        let stored = written(&pool, day).await;
        assert_eq!(stored[0].task.status, Status::Failed);
        let failed = stale.get(&path).await;
        failed.shows(&english("instagram-failed"));
        failed.shows("500");
        failed.shows(&english("instagram-again"));
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn only_who_manages_bake_days_writes_a_post_and_only_for_a_drop_that_sells(pool: PgPool) {
        let url = fake_model(&[FIRST]).await;
        let app = app_with_model(pool.clone(), &url);
        let day = drop_with_bread(&pool).await;
        let write = format!("/staff/bake-days/{}/instagram", day.get());

        let counter = client(&app, "Balie Bo", Role::Counter).await;
        assert_eq!(
            counter.post(&write, &[]).await.status,
            StatusCode::FORBIDDEN
        );
        assert!(drafts(&pool, day).await.is_empty());

        sqlx::query(
            "UPDATE bake_day SET status = 'cancelled', cancel_message = 'Ziek' WHERE id = $1",
        )
        .bind(day.get())
        .execute(&pool)
        .await
        .expect("cancel");
        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        assert_eq!(baker.post(&write, &[]).await.status, StatusCode::NOT_FOUND);
        baker
            .get(&format!("/staff/bake-days/{}", day.get()))
            .await
            .lacks(&english("instagram-title"));
        assert!(drafts(&pool, day).await.is_empty());
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn without_a_model_the_card_has_a_standard_post_and_a_prompt_to_copy(pool: PgPool) {
        let app = app(pool.clone());
        let day = drop_with_bread(&pool).await;
        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        let path = format!("/staff/bake-days/{}", day.get());

        let page = baker.get(&path).await;
        page.shows(&english("instagram-no-model"));
        page.shows(
            "Op zaterdag 5 december 2026 bak ik weer: Desembrood wit.\n\nDe opbrengst gaat deze \
             keer naar Voedselbank Voorbeeld.\n\nBestellen kan tot donderdag 3 december 2026, ",
        );
        page.shows(" via de website (link in bio). Ophalen op zaterdag 5 december 2026 tussen ");
        page.shows(", bij De Proef.</textarea>");
        page.shows("data-copy=\"instagram-template\"");
        page.shows("data-copy=\"instagram-prompt\"");
        page.shows("- Charity: Voedselbank Voorbeeld; Eten voor wie het nodig heeft.");
        page.shows("Answer with only the caption text.</textarea>");
        page.lacks(&format!("action=\"{path}/instagram\""));

        baker
            .post(&format!("{path}/instagram"), &[])
            .await
            .redirects_to(&format!("{path}#instagram"));
        assert!(drafts(&pool, day).await.is_empty());
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn the_prompt_has_no_customer_data(pool: PgPool) {
        let url = fake_model(&[FIRST]).await;
        let app = app_with_model(pool.clone(), &url);
        let paid = paid_order(&app).await;
        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        let path = format!("/staff/bake-days/{}", paid.day.get());

        baker
            .post(&format!("{path}/instagram"), &[])
            .await
            .redirects_to(&format!("{path}#instagram"));
        let stored = written(&pool, paid.day).await;
        assert_eq!(stored[0].task.status, Status::Done);
        let number = paid.order.number.to_string();
        for text in [&stored[0].task.prompt, &stored[0].facts] {
            assert!(text.contains("Desembrood wit"), "{text}");
            for private in [
                paid.order.customer_name.as_str(),
                "klant@example.org",
                "example.org",
                "Klant",
                number.as_str(),
            ] {
                assert!(!text.contains(private), "{private} in:\n{text}");
            }
        }
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn the_owner_edits_the_prompt_texts_and_resets_them(pool: PgPool) {
        let url = fake_model(&[FIRST]).await;
        let app = app_with_model(pool.clone(), &url);
        let day = drop_with_bread(&pool).await;
        let owner = client(&app, "Eigenaar Els", Role::Owner).await;
        let field = |name: &str| format!("{SETTINGS}/veld/{name}");

        let page = owner.get(SETTINGS).await;
        page.shows(&english("settings-instagram-title"));
        assert!(
            company::DEFAULT_INSTAGRAM_INSTRUCTIONS.contains("Follow the style description.\n")
        );
        assert!(company::DEFAULT_INSTAGRAM_STYLE.contains("- No hashtags. Almost no emoji"));
        page.shows("Follow the style description.\n");
        page.shows("- No hashtags. Almost no emoji");
        page.shows(&english("settings-instagram-reset-instructions"));
        page.shows(&english("settings-instagram-reset-style"));

        let saved = owner
            .htmx(
                &field("instagram_instructions"),
                &[("instagram_instructions", "Schrijf een heel korte post.")],
            )
            .await;
        assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
        saved.shows(">Schrijf een heel korte post.</textarea>");
        let cleared = owner
            .htmx(
                &field("instagram_instructions"),
                &[("instagram_instructions", "")],
            )
            .await;
        cleared.shows("rows=\"8\" aria-describedby=\"instagram_instructions-hint\"></textarea>");
        owner
            .get(SETTINGS)
            .await
            .shows("Follow the style description.\n");
        owner
            .htmx(
                &field("instagram_instructions"),
                &[("instagram_instructions", "Schrijf een heel korte post.")],
            )
            .await;
        owner
            .post(
                &field("instagram_style"),
                &[("instagram_style", "Vrolijk, met hashtags.")],
            )
            .await
            .redirects_to(SETTINGS);
        owner
            .post(
                &field("instagram_examples"),
                &[("instagram_examples", "Voorbeeld: vandaag vers brood.")],
            )
            .await
            .redirects_to(SETTINGS);
        let long = "a".repeat(company::MAX_INSTAGRAM_TEXT_CHARS + 1);
        let refused = owner
            .htmx(&field("instagram_style"), &[("instagram_style", &long)])
            .await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        refused.shows(&english_with(
            "settings-instagram-too-long",
            &[("max", "4000")],
        ));

        let path = format!("/staff/bake-days/{}", day.get());
        owner
            .post(&format!("{path}/instagram"), &[("hint", "")])
            .await
            .redirects_to(&format!("{path}#instagram"));
        let stored = written(&pool, day).await;
        let prompt = &stored[0].task.prompt;
        assert!(prompt.starts_with("Schrijf een heel korte post.\n\nStyle of the posts:\n"));
        assert!(prompt.contains("Vrolijk, met hashtags."));
        assert!(prompt.contains("never their facts:\nVoorbeeld: vandaag vers brood."));
        assert!(prompt.contains("- Bake day: zaterdag 5 december 2026\n"));
        assert!(!stored[0].no_hashtags);

        for name in ["instagram_instructions", "instagram_style"] {
            owner
                .post(&field(name), &[(name, "")])
                .await
                .redirects_to(SETTINGS);
        }
        let mut conn = pool.acquire().await.expect("conn");
        let texts = company::instagram_texts(&mut conn).await.expect("texts");
        assert!(texts.default_instructions && texts.default_style);
        assert_eq!(texts.examples, "Voorbeeld: vandaag vers brood.");

        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        assert_eq!(
            baker
                .post(
                    &field("instagram_style"),
                    &[("instagram_style", "Van de bakker.")]
                )
                .await
                .status,
            StatusCode::FORBIDDEN
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_fed_with_a_flour_is_bought_and_priced_as_that_flour(pool: PgPool) {
    use recipes::prices::{self, NewPrice};
    use recipes::{
        DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput,
        RecipeKind, ingredients, recipes as store,
    };

    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    let bread = paid.order.lines[0].product_id;
    let mut conn = pool.acquire().await.expect("conn");
    extras::add(
        &mut conn,
        paid.day,
        bread,
        &ExtraInput {
            qty: 3,
            purpose: Purpose::Freezer,
            note: None,
        },
        &bakedays::NoOrders,
    )
    .await
    .expect("extra");
    let mut ingredient = async |name: &str, role, hydration| {
        ingredients::create(
            &mut conn,
            &IngredientInput {
                name: name.to_owned(),
                label_name: String::new(),
                role,
                hydration,
                supplier_name: String::new(),
                allergens: std::collections::BTreeSet::new(),
            },
        )
        .await
        .expect("ingredient")
        .id
    };
    let flour = ingredient("Tarwebloem", IngredientRole::Flour, None).await;
    let water = ingredient("Water", IngredientRole::Water, None).await;
    let starter = ingredient(
        "Desem",
        IngredientRole::Starter,
        Some(Pct::from_thousandths(100_000)),
    )
    .await;
    let (recipe, version) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Wit".to_owned(),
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
            lines: vec![line(100, flour), line(72, water), line(20, starter)],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("lines");
    store::link_product(&mut conn, recipe.id, bread)
        .await
        .expect("link");
    ingredients::set_starter_flour(&mut conn, starter, Some(flour))
        .await
        .expect("fed with");
    prices::add(
        &mut conn,
        app.clock.as_ref(),
        &NewPrice {
            ingredient_id: flour,
            price: recipes::cost::UnitPrice::per_kg(Money::from_cents(100)),
            valid_from: date(2026, 1, 1),
            by: None,
        },
    )
    .await
    .expect("price");
    drop(conn);

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/bake-days/{}/ingredients", paid.day.get());
    // 5 × 900 g = 4500 g at 192%: flour 2344 g, water 1687 g, starter 469 g, which is
    // 235 g flour and 234 g water.
    let page = baker.get(&path).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.text);
    let note = english_with(
        "needs-starter-flour",
        &[("flour", "235 g"), ("total", "469 g"), ("starter", "Desem")],
    );
    page.shows(&english("needs-starter-column"));
    page.shows(&format!(
        "<td>Tarwebloem</td><td>{note}</td><td class=\"table-number\">2.579 kg</td>"
    ));
    page.shows("<td>Water</td><td></td><td class=\"table-number\">1.687 kg</td>");
    page.shows(&format!(
        "<td>{}</td><td></td><td class=\"table-number\">234 g</td>",
        english_with("needs-starter-water", &[("starter", "Desem")])
    ));
    page.shows("4.500 kg");

    let csv = baker.get(&format!("{path}/csv")).await;
    assert!(
        csv.text
            .contains("Tarwebloem;2579\r\nWater;1687\r\nWater for Desem;234\r\n"),
        "{}",
        csv.text
    );

    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let cost = owner
        .get(&format!("/staff/costing/products/{}", bread.get()))
        .await;
    assert_eq!(cost.status, StatusCode::OK, "{}", cost.text);
    cost.shows(&english("costing-price-from-flour"));
    cost.shows(&english("costing-price-water"));
    cost.lacks(&english("costing-no-price"));
    let overview = owner.get("/staff/costing").await;
    assert_eq!(overview.status, StatusCode::OK, "{}", overview.text);
    overview.shows(&english("costing-price-from-flour"));
    overview.shows(&english("costing-price-water"));
}

/// Payments the order could not take, refunded from the back office (ADR 0012).
mod refund_due {
    use super::*;

    const BAKERY: &str = "bakkerij@bakkerij.test";

    /// Starts another payment of `order` at the fake Mollie, records it as ours and pays it.
    async fn second_payment(app: &App, order: &orders::Order) -> domain::ProviderPaymentId {
        let reference = pay_at_mollie(app, order).await;
        let mut conn = app.pool.acquire().await.expect("conn");
        orders::payment_started(
            &mut conn,
            app.clock.as_ref(),
            order.id,
            reference.as_str(),
            order.total,
        )
        .await
        .expect("started");
        reference
    }

    async fn webhook(app: &App, reference: &domain::ProviderPaymentId) -> StatusCode {
        let mut request = Request::post("/webhooks/mollie")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!("id={reference}")))
            .expect("request");
        request.extensions_mut().insert(ConnectInfo(
            "192.0.2.10:5000".parse::<SocketAddr>().expect("addr"),
        ));
        app.router
            .clone()
            .oneshot(request)
            .await
            .expect("response")
            .status()
    }

    async fn payment_id(pool: &PgPool, reference: &domain::ProviderPaymentId) -> i64 {
        sqlx::query_scalar("SELECT id FROM payment WHERE provider_payment_id = $1")
            .bind(reference.as_str())
            .fetch_one(pool)
            .await
            .expect("payment")
    }

    async fn kinds_to(pool: &PgPool, to: &str, kind: &str) -> Vec<String> {
        emails_to(pool, to)
            .await
            .into_iter()
            .filter(|(k, _)| k == kind)
            .map(|(_, text)| text)
            .collect()
    }

    /// A pending order of one loaf on the paid order's drop, for `email`.
    async fn pending_order(app: &App, paid: &PaidOrder, email: &str) -> orders::Order {
        let mut conn = app.pool.acquire().await.expect("conn");
        let mut cart = orders::Cart::new(paid.day);
        cart.set(paid.order.lines[0].product_id, 1, None)
            .expect("cart");
        orders::checkout(
            &mut conn,
            app.clock.as_ref(),
            &cart,
            &orders::CustomerInput {
                email: email.to_owned(),
                name: "Late Klant".to_owned(),
                phone: None,
                marketing_opt_in: false,
            },
            paid.order.pickup_slot_id,
            orders::OrderedBy::Guest,
        )
        .await
        .expect("order")
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn a_double_payment_tells_the_bakery_once_and_is_refunded_once(pool: PgPool) {
        let app = app_with_contact(pool.clone(), Some(BAKERY));
        let paid = paid_order(&app).await;
        let number = paid.order.number.to_string();
        let path = format!("/staff/orders/{}", paid.order.id.get());
        let second = second_payment(&app, &paid.order).await;

        assert_eq!(webhook(&app, &second).await, StatusCode::OK);
        assert_eq!(webhook(&app, &second).await, StatusCode::OK);
        let notices = kinds_to(&pool, BAKERY, "staff_refund_due").await;
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains(&number), "{}", notices[0]);
        assert!(
            notices[0].contains(&format!("https://broodvoorweldadigheid.nl{path}")),
            "{}",
            notices[0]
        );
        assert!(
            notices[0].contains(&english("refund-reason-paid_twice")),
            "{}",
            notices[0]
        );
        assert!(
            kinds_to(&pool, "klant@example.org", "refund_done")
                .await
                .is_empty(),
            "the customer hears nothing before the refund"
        );

        let amount = english_money(paid.order.total.cents());
        let label = english_with("staff-order-refund-payment", &[("amount", &amount)]);
        let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
        let today = owner.get("/staff").await;
        today.shows(&english("vandaag-refunds-title"));
        today.shows(&format!("href=\"{path}\""));
        today.shows(&english("refund-reason-paid_twice"));
        today.shows(&english("vandaag-refunds-state-due"));
        let page = owner.get(&path).await;
        page.shows(&label);
        page.shows(&english_with(
            "staff-order-refund-payment-text",
            &[
                ("amount", &amount),
                ("reference", second.as_str()),
                ("number", &number),
            ],
        ));

        let refund = format!(
            "{path}/payments/{}/refund",
            payment_id(&pool, &second).await
        );
        let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
        counter
            .get("/staff")
            .await
            .lacks(&english("vandaag-refunds-title"));
        counter.get(&path).await.lacks(&label);
        assert_eq!(
            counter.post(&refund, &[]).await.status,
            StatusCode::FORBIDDEN
        );
        let no_token = owner
            .send(
                Request::post(&refund)
                    .header(COOKIE, &owner.cookie)
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await;
        assert_eq!(no_token.status, StatusCode::FORBIDDEN);
        assert!(app.mollie.refunds(&second).is_empty());

        let accepted = format!(
            "{path}/payments/{}/refund",
            payment_id(&pool, &paid.payment).await
        );
        let refused = owner.post(&accepted, &[]).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
        refused.shows(&english("staff-order-error-not-refund-due"));
        assert_eq!(
            owner
                .post(&format!("{path}/payments/999999/refund"), &[])
                .await
                .status,
            StatusCode::NOT_FOUND
        );

        let baker = client(&app, "Bakker Bas", Role::Baker).await;
        baker
            .post(&refund, &[])
            .await
            .redirects_to(&format!("{path}?opgeslagen=1"));
        baker
            .post(&refund, &[])
            .await
            .redirects_to(&format!("{path}?opgeslagen=1"));
        assert_eq!(webhook(&app, &second).await, StatusCode::OK);
        assert_eq!(app.mollie.refunds(&second), [paid.order.total]);
        assert!(app.mollie.refunds(&paid.payment).is_empty());
        assert_eq!(
            stored_order(&pool, paid.order.id).await.status,
            orders::OrderStatus::Paid
        );
        let told = kinds_to(&pool, "klant@example.org", "refund_done").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].contains("twee keer betaald"), "{}", told[0]);
        assert!(
            told[0].contains(&i18n::money(paid.order.total.cents())),
            "{}",
            told[0]
        );
        assert_eq!(kinds_to(&pool, BAKERY, "staff_refund_due").await.len(), 1);

        let after = owner.get(&path).await;
        after.lacks(&label);
        after.shows(&english_with(
            "staff-order-payment-refunded",
            &[("amount", &amount)],
        ));
        after.shows(&english("staff-order-action-refund_requested"));
        after.shows(&english("staff-order-action-refund_done"));
        after.shows("Bakker Bas");
        owner
            .get("/staff")
            .await
            .lacks(&english("vandaag-refunds-title"));
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn today_lists_a_double_and_a_late_payment_until_both_are_refunded(pool: PgPool) {
        let app = app_with_contact(pool.clone(), Some(BAKERY));
        let paid = paid_order(&app).await;
        let twice = second_payment(&app, &paid.order).await;
        webhook(&app, &twice).await;
        let late_order = pending_order(&app, &paid, "laat@example.org").await;
        let late = second_payment(&app, &late_order).await;
        app.clock
            .advance(orders::HOLD + jiff::SignedDuration::from_secs(1));
        assert_eq!(webhook(&app, &late).await, StatusCode::OK);
        assert_eq!(kinds_to(&pool, BAKERY, "staff_refund_due").await.len(), 2);

        let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
        let today = owner.get("/staff").await;
        today.shows(&english("vandaag-refunds-title"));
        today.shows(&paid.order.number.to_string());
        today.shows(&late_order.number.to_string());
        today.shows(&english("refund-reason-paid_twice"));
        today.shows(&english("refund-reason-hold_expired"));

        let late_path = format!("/staff/orders/{}", late_order.id.get());
        let late_refund = format!(
            "{late_path}/payments/{}/refund",
            payment_id(&pool, &late).await
        );
        app.mollie.refuse_refunds(true);
        owner
            .post(&late_refund, &[])
            .await
            .redirects_to(&format!("{late_path}?opgeslagen=1"));
        let failed = owner.get(&late_path).await;
        failed.shows(&english("staff-order-payment-refund-failed"));
        failed.shows("The refund was refused");
        failed.shows(&english("staff-order-refund-retry"));
        let today = owner.get("/staff").await;
        today.shows(&english("vandaag-refunds-state-failed").to_string());
        today.shows("The refund was refused");
        assert!(
            kinds_to(&pool, "laat@example.org", "refund_done")
                .await
                .is_empty()
        );

        app.mollie.refuse_refunds(false);
        let retry: i64 = sqlx::query_scalar("SELECT id FROM refund")
            .fetch_one(&pool)
            .await
            .expect("refund");
        owner
            .post(&format!("{late_path}/refunds/{retry}/retry"), &[])
            .await
            .redirects_to(&format!("{late_path}?opgeslagen=1"));
        owner
            .post(&late_refund, &[])
            .await
            .redirects_to(&format!("{late_path}?opgeslagen=1"));
        assert_eq!(app.mollie.refunds(&late), [late_order.total]);
        let told = kinds_to(&pool, "laat@example.org", "refund_done").await;
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(!told[0].contains("twee keer"), "{}", told[0]);
        let today = owner.get("/staff").await;
        today.shows(&english("vandaag-refunds-title"));
        today.lacks(&format!("href=\"{late_path}\""));

        let path = format!("/staff/orders/{}", paid.order.id.get());
        owner
            .post(
                &format!("{path}/payments/{}/refund", payment_id(&pool, &twice).await),
                &[],
            )
            .await
            .redirects_to(&format!("{path}?opgeslagen=1"));
        owner
            .get("/staff")
            .await
            .lacks(&english("vandaag-refunds-title"));
    }

    #[sqlx::test(migrator = "db::MIGRATOR")]
    async fn without_a_contact_address_the_payment_is_still_recorded(pool: PgPool) {
        let app = app(pool.clone());
        let paid = paid_order(&app).await;
        let second = second_payment(&app, &paid.order).await;
        assert_eq!(webhook(&app, &second).await, StatusCode::OK);
        let due = {
            let mut conn = pool.acquire().await.expect("conn");
            orders::refunds_due(&mut conn).await.expect("due")
        };
        assert_eq!(due.len(), 1);
        let queued: i64 =
            sqlx::query_scalar("SELECT count(*) FROM email_outbox WHERE kind = 'staff_refund_due'")
                .fetch_one(&pool)
                .await
                .expect("outbox");
        assert_eq!(queued, 0);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_baker_offers_slicing_on_the_product_page(pool: PgPool) {
    let app = app(pool.clone());
    let id = product(&pool).await.get();
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.get(&format!("/staff/products/{id}")).await;
    page.shows(&english("product-sliceable"));
    page.shows("id=\"sliceable\" name=\"sliceable\" value=\"ja\">");
    assert!(!stored_product(&pool, id).await.sliceable);

    let reply = baker
        .htmx(&product_field(id, "sliceable"), &[("sliceable", "ja")])
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.shows("id=\"sliceable\" name=\"sliceable\" value=\"ja\" checked>");
    assert!(stored_product(&pool, id).await.sliceable);
    baker.htmx(&product_field(id, "sliceable"), &[]).await;
    assert!(!stored_product(&pool, id).await.sliceable);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_see_the_note_and_what_to_slice_escaped(pool: PgPool) {
    let app = app(pool.clone());
    let paid = paid_order(&app).await;
    sqlx::query(r#"UPDATE "order" SET note = $2 WHERE id = $1"#)
        .bind(paid.order.id.get())
        .bind("<b>Piet</b> haalt op & ik kom iets later")
        .execute(&pool)
        .await
        .expect("note");
    sqlx::query("UPDATE order_line SET sliced = true WHERE order_id = $1")
        .bind(paid.order.id.get())
        .execute(&pool)
        .await
        .expect("sliced");
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let escaped = "&#60;b&#62;Piet&#60;/b&#62; haalt op";
    let note = english_with("pickup-list-note", &[("note", "x")]);
    let note_label = note.trim_end_matches('x');

    let order = counter
        .get(&format!("/staff/orders/{}", paid.order.id.get()))
        .await;
    assert_eq!(order.status, StatusCode::OK, "{}", order.text);
    order.shows(&format!(
        "<dt>{}</dt><dd>{escaped}",
        english("staff-order-note")
    ));
    order.shows("Desembrood wit, sliced");
    order.lacks("<b>Piet");

    let list = format!("/staff/bake-days/{}/pickup-list", paid.day.get());
    let pickup = counter.get(&list).await;
    pickup.shows("2× Desembrood wit, sliced");
    pickup.shows(&format!("{note_label}{escaped}"));
    pickup.lacks("<b>Piet");
    let pdf = counter.get(&format!("{list}/pdf")).await;
    assert_eq!(pdf.status, StatusCode::OK);

    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let production = baker
        .get(&format!("/staff/bake-days/{}/production", paid.day.get()))
        .await;
    production.shows(&english_with(
        "production-sliced",
        &[("product", "Desembrood wit"), ("n", "2")],
    ));
}

async fn upload_photo(
    editor: &Client<'_>,
    path: &str,
    kind: &str,
    crop: Option<&str>,
    current: &str,
) -> Reply {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(48, 24, |x, _| {
        image::Rgb(if x < 24 { [255, 0, 0] } else { [0, 0, 255] })
    })
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let mut body = format!(
        "--photo\r\nContent-Disposition: form-data; name=\"{kind}\"; filename=\"photo.png\"\r\n\
         Content-Type: image/png\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(png.get_ref());
    if let Some(crop) = crop {
        let part =
            format!("\r\n--photo\r\nContent-Disposition: form-data; name=\"crop\"\r\n\r\n{crop}");
        body.extend_from_slice(part.as_bytes());
    }
    body.extend_from_slice(b"\r\n--photo--\r\n");
    editor
        .send(
            Request::post(format!("{path}/photos/{kind}"))
                .header(COOKIE, &editor.cookie)
                .header("hx-request", "true")
                .header("hx-current-url", format!("https://example.test{current}"))
                .header("x-csrf-token", &editor.token)
                .header(CONTENT_TYPE, "multipart/form-data; boundary=photo")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

async fn staff_jpeg(editor: &Client<'_>, path: &str) -> image::RgbImage {
    let response = editor
        .request(
            Request::get(path)
                .header(COOKIE, &editor.cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CONTENT_TYPE], "image/jpeg");
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .unwrap()
        .to_rgb8()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn product_photos_and_tasting_notes_need_a_baker(pool: PgPool) {
    let app = app(pool.clone());
    let bread = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank", Role::Counter).await;
    let path = format!("/staff/products/{}", bread.get());
    let notes = format!("{path}/notes");
    let values = [("taste", "Zoet"), ("texture", "Luchtig")];
    assert_eq!(
        counter.post(&notes, &values).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        baker.post(&notes, &values).await.status,
        StatusCode::SEE_OTHER
    );
    let form = baker.get(&path).await;
    form.shows("Zoet");
    form.shows("Luchtig");
    form.shows("image/jpeg,image/png,image/webp");
    form.shows("data-photo-crop=\"crumb\"");
    let (_, label) = form.text.split_once("for=\"crumb\"").unwrap();
    let (label, _) = label.split_once("</label>").unwrap();
    assert!(label.contains(&english("field-optional")), "{label}");
    let loaf = upload_photo(&baker, &path, "loaf", None, &path).await;
    assert_eq!(loaf.status, StatusCode::OK);
    let loaf_only = baker.get(&path).await;
    loaf_only.shows(&format!("{path}/photos/loaf/small"));
    loaf_only.lacks(&format!("{path}/photos/crumb/small"));
    let whole = staff_jpeg(&baker, &format!("{path}/photos/loaf/large")).await;
    assert_eq!(whole.dimensions(), (48, 24));
    for (editor, status) in [(&counter, StatusCode::FORBIDDEN), (&baker, StatusCode::OK)] {
        let reply = upload_photo(editor, &path, "crumb", Some("0,0,5000,10000"), &path).await;
        assert_eq!(reply.status, status, "{}", reply.text);
    }
    let crumb = staff_jpeg(&baker, &format!("{path}/photos/crumb/large")).await;
    assert_eq!(crumb.dimensions(), (24, 24));
    assert!(crumb.get_pixel(12, 12)[0] > 200);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f10_repeated_photo_actions_refresh_the_editor_at_the_same_url(pool: PgPool) {
    let app = app(pool.clone());
    let bread = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = format!("/staff/products/{}", bread.get());
    let saved = format!("{path}?opgeslagen=1#showcase");
    let error = format!("{path}?photo_error=1#showcase");
    let upload = upload_photo(&baker, &path, "loaf", None, &format!("/other{saved}")).await;
    assert_eq!(upload.header("hx-redirect"), saved);
    let replacement = upload_photo(&baker, &path, "loaf", Some("0,0,5000,10000"), &saved).await;
    let rejected = upload_photo(&baker, &path, "loaf", Some("bad"), &saved).await;
    assert_eq!(rejected.header("hx-redirect"), error);
    let repeated = upload_photo(&baker, &path, "loaf", Some("bad"), &error).await;
    let removed = baker
        .send(
            Request::post(format!("{path}/photos/loaf/remove"))
                .header(COOKIE, &baker.cookie)
                .header("hx-request", "true")
                .header(
                    "hx-current-url",
                    format!("https://example.test{path}?opgeslagen=1"),
                )
                .header("x-csrf-token", &baker.token)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    for reply in [replacement, repeated, removed] {
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.header("hx-refresh"), "true");
        assert_eq!(reply.header("hx-redirect"), "");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f4_f10_a_baker_can_recrop_and_reset_only_the_current_photo(pool: PgPool) {
    use catalog::showcase::{Kind, photo_edits};

    let app = app(pool.clone());
    let bread = product(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank", Role::Counter).await;
    let path = format!("/staff/products/{}", bread.get());
    let photo = format!("{path}/photos/loaf");
    let crop = format!("{photo}/crop");
    let large = format!("{photo}/large");
    let saved = format!("{path}?opgeslagen=1#showcase");
    let error = format!("{path}?photo_error=1#showcase");
    let upload = upload_photo(&baker, &path, "loaf", Some("0,0,5000,10000"), &path).await;
    assert_eq!(upload.header("hx-redirect"), saved);
    let left = staff_jpeg(&baker, &large).await;
    assert_eq!(left.dimensions(), (24, 24));
    assert!(left.get_pixel(12, 12)[0] > 200);

    let mut conn = pool.acquire().await.unwrap();
    let edits = photo_edits(&mut conn, bread).await.unwrap();
    let revision = edits[&Kind::Loaf].revision.to_string();
    let source = format!("{photo}/source/{revision}");
    assert_eq!(counter.get(&source).await.status, StatusCode::FORBIDDEN);
    let original = staff_jpeg(&baker, &source).await;
    assert_eq!(original.dimensions(), (48, 24));
    let fields = [
        ("revision", revision.as_str()),
        ("crop", "5000,0,5000,10000"),
    ];
    assert_eq!(
        counter.post(&crop, &fields).await.status,
        StatusCode::FORBIDDEN
    );
    baker.post(&crop, &fields).await.redirects_to(&saved);
    let right = staff_jpeg(&baker, &large).await;
    assert_eq!(right.dimensions(), (24, 24));
    assert!(right.get_pixel(12, 12)[2] > 200);

    let edits = photo_edits(&mut conn, bread).await.unwrap();
    let current = edits[&Kind::Loaf].revision.to_string();
    let full = "0,0,10000,10000";
    let changed = format!("{path}?photo_error=changed#showcase");
    for (version, area, message) in [
        (&revision, full, &changed),
        (&current, "5000,0,6000,10000", &error),
    ] {
        baker
            .post(&crop, &[("revision", version), ("crop", area)])
            .await
            .redirects_to(message);
        assert_eq!(staff_jpeg(&baker, &large).await, right);
    }
    let reset = baker
        .htmx(&crop, &[("revision", &current), ("crop", full)])
        .await;
    assert_eq!(reset.status, StatusCode::OK);
    assert_eq!(reset.header("hx-redirect"), saved);
    let restored = staff_jpeg(&baker, &large).await;
    assert_eq!(restored.dimensions(), original.dimensions());
    assert!(restored.get_pixel(12, 12)[0] > 200);
    assert!(restored.get_pixel(36, 12)[2] > 200);
}
