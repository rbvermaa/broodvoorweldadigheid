//! The back-office screens for batches (F14a).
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
use orders::Orders;
use production::batches::{self, Status};
use recipes::{
    DraftInput, IngredientInput, IngredientRole, LineInput, LinePart, Pct, RecipeInput, RecipeKind,
    ingredients, recipes as store,
};
use server::AppState;
use server::config::Config;
use support::signed_in_at;
use testkit::FakeClock;
use tower::ServiceExt;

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

    fn location(&self) -> &str {
        self.headers
            .get(LOCATION)
            .map(|v| v.to_str().expect("ascii"))
            .unwrap_or_default()
    }

    #[track_caller]
    fn redirects_to(&self, location: &str) {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.text);
        assert_eq!(self.location(), location);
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

    fn body(fields: &[(&str, &str)]) -> String {
        fields
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }

    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let mut all: Vec<(&str, &str)> = vec![("_csrf", &self.token)];
        all.extend_from_slice(fields);
        self.post_raw(path, &all).await
    }

    async fn post_raw(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(Self::body(fields)))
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

impl Client<'_> {
    async fn post_htmx(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let mut all: Vec<(&str, &str)> = vec![("_csrf", &self.token)];
        all.extend_from_slice(fields);
        self.send(
            Request::post(path)
                .header(COOKIE, &self.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("hx-request", "true")
                .body(Body::from(Self::body(&all)))
                .expect("request"),
        )
        .await
    }
}

struct Bakery {
    day: BakeDayId,
    bread: ProductId,
    rye: IngredientId,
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

/// Saturday 5 December 2026 with 25 extra breads of 900 g dough from a 100/75/2 recipe.
async fn bakery(pool: &PgPool, clock: &FakeClock) -> Bakery {
    let flour = ingredient(pool, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(pool, "Water", IngredientRole::Water).await;
    let salt = ingredient(pool, "Zeezout", IngredientRole::Other).await;
    let rye = ingredient(pool, "Roggebloem", IngredientRole::Flour).await;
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
    let bread: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ('Desem wit', 450, 9, 800, 900, true) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("product");
    let bread = ProductId::new(bread);
    store::link_product(&mut conn, recipe.id, bread)
        .await
        .expect("link");
    let day = days::create(
        &mut conn,
        &NewBakeDay {
            date: jiff::civil::date(2026, 12, 5),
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
    Bakery { day, bread, rye }
}

fn list_path(day: BakeDayId) -> String {
    format!("/staff/bake-days/{}/batches", day.get())
}

fn batch_path(day: BakeDayId, batch: BatchId) -> String {
    format!("{}/{}", list_path(day), batch.get())
}

async fn manual_batch(pool: &PgPool, b: &Bakery, clock: &FakeClock) -> BatchId {
    let mut conn = pool.acquire().await.expect("conn");
    batches::start_manual(
        &mut conn,
        b.day,
        b.bread,
        10,
        orders::audit::Actor::System("test"),
        clock,
    )
    .await
    .expect("batch")
}

async fn stored(pool: &PgPool, id: BatchId) -> batches::Batch {
    let mut conn = pool.acquire().await.expect("conn");
    batches::get(&mut conn, id).await.expect("batch")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_staff_cannot_see_or_change_batches(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let list = list_path(b.day);
    let batch = batch_path(b.day, id);
    for path in [list.clone(), batch.clone()] {
        let reply = counter.get(&path).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
        reply.shows(&english("staff-forbidden-text"));
    }
    for path in [
        format!("{list}/new"),
        format!("{list}/mix"),
        batch.clone(),
        format!("{batch}/preview"),
        format!("{batch}/lines"),
        format!("{batch}/flour"),
        format!("{batch}/mixed"),
        format!("{batch}/actuals"),
        format!("{batch}/promote"),
        format!("{batch}/veld/notes"),
    ] {
        let reply = counter
            .post(&path, &[("pieces", "10"), ("notes", "Te warm")])
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(stored(&pool, id).await.status, Status::Planned);
    assert_eq!(
        stored(&pool, id).await.notes,
        "",
        "the record did not change"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn changes_need_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = list_path(b.day);
    let batch = batch_path(b.day, id);
    for path in [
        format!("{list}/new"),
        format!("{list}/mix"),
        batch.clone(),
        format!("{batch}/preview"),
        format!("{batch}/lines"),
        format!("{batch}/flour"),
        format!("{batch}/mixed"),
        format!("{batch}/actuals"),
        format!("{batch}/promote"),
        format!("{batch}/veld/notes"),
    ] {
        let reply = baker
            .post_raw(&path, &[("pieces", "10"), ("notes", "Te warm")])
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(stored(&pool, id).await.status, Status::Planned);
    assert_eq!(
        stored(&pool, id).await.notes,
        "",
        "the record did not change"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_batches_page_lists_pieces_still_in_no_batch(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = list_path(b.day);

    let day_page = baker
        .get(&format!("/staff/bake-days/{}", b.day.get()))
        .await;
    day_page.shows(&format!("href=\"{list}\""));

    let page = baker.get(&list).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("25 pieces of Desem wit aren’t in a batch yet.");
    let prefill = format!("{list}?product_id={}", b.bread.get());
    page.shows(&format!("href=\"{prefill}#start-batch\""));
    let edit = baker.get(&prefill).await;
    edit.shows(&format!("value=\"{}\" selected", b.bread.get()));
    edit.shows("value=\"25\"");
    edit.lacks("261205-1");
    page.lacks("Maak batches");

    baker
        .post(
            &format!("{list}/new"),
            &[("product_id", &b.bread.get().to_string()), ("pieces", "25")],
        )
        .await;
    let page = baker.get(&list).await;
    page.lacks("in a batch yet");
    page.shows("261205-1");

    let mut conn = pool.acquire().await.expect("conn");
    let list = batches::list(&mut conn, b.day).await.expect("list");
    assert_eq!(list.len(), 1);
    let page = baker.get(&batch_path(b.day, list[0].id)).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("Batch 261205-1");
    page.shows(&english_with("batch-lines-caption", &[("grams", "22,500")]));
}

async fn second_size(pool: &PgPool, b: &Bakery, clock: &FakeClock) -> ProductId {
    let recipe = domain::RecipeId::new(recipe_of(pool, b.bread).await);
    let mut conn = pool.acquire().await.expect("conn");
    let small: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g,
            dough_g_per_piece, sold_online)
         VALUES ('Desem klein', 250, 9, 400, 450, true) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("product");
    let small = ProductId::new(small);
    store::link_product(&mut conn, recipe, small)
        .await
        .expect("link");
    range::set_product(
        &mut conn,
        b.day,
        &BakeDayProduct {
            product_id: small,
            max_qty: None,
        },
    )
    .await
    .expect("range");
    extras::add(
        &mut conn,
        b.day,
        small,
        &ExtraInput {
            qty: 10,
            purpose: Purpose::Freezer,
            note: None,
        },
        &Orders::new(clock),
    )
    .await
    .expect("extra");
    small
}

fn mix_inputs(page: &Reply) -> [(&str, &str); 2] {
    ["version_id", "seen"].map(|field| {
        let (_, value) = page
            .text
            .split_once(&format!(r#"name="{field}" value=""#))
            .expect("mix form");
        (field, value.split_once('"').expect("value").0)
    })
}

fn shared_counts(page: &Reply) -> (&'static str, &str) {
    let (_, value) = page
        .text
        .split_once(r#"name="outputs" value=""#)
        .expect("shared counts");
    ("outputs", value.split_once('"').expect("value").0)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_one_mix_for_two_sizes_has_one_weigh_sheet_and_one_bake_record(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let small = second_size(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = list_path(b.day);
    let mix = format!("{list}/mix");
    let large_field = format!("pieces-{}", b.bread.get());
    let small_field = format!("pieces-{}", small.get());
    let page = baker.get(&list).await;
    page.shows(&format!(r#"action="{mix}""#));
    page.shows("Desembrood");
    page.shows("Desem wit");
    page.shows("Desem klein");
    page.shows("900 g");
    page.shows("450 g");
    page.shows("27 kg");
    page.shows(&format!(r#"name="{large_field}" value="25""#));
    page.shows(&format!(r#"name="{small_field}" value="10""#));
    page.shows(&format!(r#"action="{list}/new""#));
    let [version, seen] = mix_inputs(&page);
    let fields = [version, seen, (&large_field, "10"), (&small_field, "6")];
    let started = baker.post(&mix, &fields).await;
    let mut conn = pool.acquire().await.expect("conn");
    let made = batches::list(&mut conn, b.day).await.expect("list");
    drop(conn);
    assert_eq!(made.len(), 1, "{}", started.text);
    let id = made[0].id;
    let path = batch_path(b.day, id);
    started.redirects_to(&format!("{path}?opgeslagen=1"));
    let batch = stored(&pool, id).await;
    assert_eq!(batch.outputs.len(), 2);
    assert_eq!(batch.net_dough_g(), 11_700);
    let detail = baker.get(&path).await;
    let sheet = english_with("batch-lines-caption", &[("grams", "11,700")]);
    assert_eq!(detail.text.matches(&sheet).count(), 1);
    assert_eq!(detail.text.matches(r#"for="dough_temp""#).count(), 1);
    detail.shows(&english("batch-shaping"));
    detail.shows("Desem wit");
    detail.shows("Desem klein");
    detail.shows("900 g");
    detail.shows("450 g");

    let stale = baker.post(&mix, &fields).await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    stale.shows(&english("batches-mix-stale"));
    stale.shows(&format!(r#"name="{large_field}" value="15""#));
    stale.shows(&format!(r#"name="{small_field}" value="4""#));
    let [version, seen] = mix_inputs(&stale);
    let split = [version, seen, (&large_field, "0"), (&small_field, "4")];
    assert_eq!(baker.post(&mix, &split).await.status, StatusCode::SEE_OTHER);
    let rest = baker.get(&list).await;
    rest.lacks(&format!(r#"action="{mix}""#));
    rest.shows("15 pieces of Desem wit aren’t in a batch yet.");

    let pct = |i: usize| format!("pct-{}", batch.lines[i].id.get());
    let change = [
        shared_counts(&detail),
        (&pct(0), "100"),
        (&pct(1), "75"),
        (&pct(2), "2"),
        (&large_field, "10"),
        (&small_field, "5"),
    ];
    let mut unsaved = change;
    unsaved[4].1 = "9";
    unsaved[5].1 = "8";
    let preview = baker.post(&format!("{path}/preview"), &unsaved).await;
    let dialog = preview
        .text
        .split_once(r#"<dialog class="dialog" id="mengen""#)
        .unwrap()
        .1;
    let dialog = dialog.split_once("</dialog>").unwrap().0;
    assert!(dialog.contains("10 × Desem wit (900 g each)"), "{dialog}");
    assert!(dialog.contains("6 × Desem klein (450 g each)"), "{dialog}");
    assert!(dialog.contains(r#"name="outputs""#));
    assert_eq!(
        baker.post(&path, &change).await.status,
        StatusCode::SEE_OTHER
    );
    let mut stale_change = change;
    stale_change[4].1 = "9";
    stale_change[5].1 = "6";
    let stale = baker.post(&path, &stale_change).await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    stale.shows(&english("batch-error-stale-counts"));
    stale.shows(&format!(r#"name="{small_field}" value="5""#));

    let mixed = format!("{path}/mixed");
    let refused = baker.post(&mixed, &[shared_counts(&detail)]).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("batch-error-stale-counts"));
    assert!(!stored(&pool, id).await.status.is_locked());
    let htmx = baker
        .send(
            Request::post(&mixed)
                .header(COOKIE, &baker.cookie)
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("hx-request", "true")
                .header("x-csrf-token", &baker.token)
                .body(Body::from(Client::body(&[shared_counts(&detail)])))
                .unwrap(),
        )
        .await;
    let refresh = format!("{path}?stale=1");
    assert_eq!(htmx.headers["hx-redirect"], refresh);
    baker
        .get(&refresh)
        .await
        .shows(&english("batch-error-stale-counts"));
    baker
        .post(&mixed, &[shared_counts(&refused)])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let locked = baker.get(&path).await;
    locked.shows(&english("batch-shaping"));
    locked.shows("900 g");
    locked.shows("450 g");
    baker
        .post(
            &format!("{path}/actuals"),
            &[
                shared_counts(&locked),
                (&format!("actual-{}", b.bread.get()), "10"),
                (&format!("waste-{}", b.bread.get()), "1"),
                (&format!("actual-{}", small.get()), "5"),
                (&format!("waste-{}", small.get()), "0"),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let stale = baker
        .post(
            &format!("{path}/actuals"),
            &[
                shared_counts(&locked),
                (&format!("actual-{}", b.bread.get()), "9"),
                (&format!("waste-{}", b.bread.get()), "0"),
                (&format!("actual-{}", small.get()), "4"),
                (&format!("waste-{}", small.get()), "0"),
            ],
        )
        .await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    stale.shows(&english("batch-error-stale-counts"));
    sqlx::query("UPDATE product SET name_nl = 'Desem wit' WHERE id = $1")
        .bind(small.get())
        .execute(&pool)
        .await
        .expect("same name for both sizes");
    let baked = stored(&pool, id).await;
    assert_eq!(baked.status, Status::Baked);
    let labels = baker.get(&format!("{path}/etiketten")).await;
    labels.lacks("450 g");
    labels.lacks("900 g");
    for output in baked.outputs {
        let field = format!("frozen-{}", output.product_id.get());
        let grams = if output.product_id == small {
            "400"
        } else {
            "800"
        };
        let heading = english_with(
            "batch-labels-size",
            &[("product", "Desem wit"), ("grams", grams)],
        );
        let section = labels
            .text
            .split_once(&format!("<h2>{heading}</h2>"))
            .expect("label heading includes the finished net weight")
            .1
            .split("<h2>")
            .next()
            .expect("label section");
        assert!(section.contains(&format!(r#"id="{field}""#)));
        labels.shows(&format!(r#"for="{field}""#));
        labels.shows(&format!(r#"id="{field}""#));
        labels.shows(&format!(r#"aria-describedby="{field}-hint""#));
        let expected = if output.product_id == small {
            (5, 0)
        } else {
            (10, 1)
        };
        assert_eq!(output.actual_pieces, Some(expected.0));
        assert_eq!(output.waste_pieces, Some(expected.1));
    }
    let freeze = format!("{path}/etiketten/{}/vriezer", small.get());
    let field = format!("frozen-{}", small.get());
    let result = baker.post(&freeze, &[(&field, "3")]).await;
    assert_eq!(result.status, StatusCode::SEE_OTHER);
    let labels = baker.get(&format!("{path}/etiketten")).await;
    labels.shows(&format!(r#"name="{field}" value="3""#));
    labels.shows(&format!(r#"name="frozen-{}" value="""#, b.bread.get()));
    sqlx::query("UPDATE product SET unit_weight_g = 800 WHERE id = $1")
        .bind(small.get())
        .execute(&pool)
        .await
        .expect("same name and net weight");
    let labels = baker.get(&format!("{path}/etiketten")).await;
    for product in [small, b.bread] {
        let heading = english_with(
            "batch-labels-size-id",
            &[
                ("product", "Desem wit"),
                ("grams", "800"),
                ("id", &product.get().to_string()),
            ],
        );
        labels.shows(&format!("<h2>{heading}</h2>"));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_mix_rejects_bad_counts_and_stale_sizes(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let small = second_size(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = list_path(b.day);
    let mix = format!("{list}/mix");
    let big = format!("pieces-{}", b.bread.get());
    let little = format!("pieces-{}", small.get());
    let page = baker.get(&list).await;
    let [version, seen] = mix_inputs(&page);
    for values in [
        vec![version, seen, (&big, "0"), (&little, "0")],
        vec![version, seen, (&big, "26"), (&little, "1")],
        vec![version, seen, (&big, "1"), (&little, "-1")],
        vec![version, seen, (&big, "4")],
        vec![version, seen, (&big, "4"), (&little, "3"), (&little, "2")],
    ] {
        let rejected = baker.post(&mix, &values).await;
        assert_eq!(
            rejected.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{values:?}"
        );
    }
    let bad = baker
        .post(&mix, &[version, seen, (&big, "abc"), (&little, "7")])
        .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY);
    bad.shows(&format!(r#"name="{big}" value="abc""#));
    bad.shows(&format!(r#"name="{little}" value="7""#));
    sqlx::query("UPDATE product SET dough_g_per_piece = 500 WHERE id = $1")
        .bind(small.get())
        .execute(&pool)
        .await
        .expect("weight");
    let stale = baker
        .post(&mix, &[version, seen, (&big, "2"), (&little, "2")])
        .await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    stale.shows(&english("batches-mix-stale"));
    stale.shows("500 g");
    stale.shows(&format!(r#"name="{big}" value="2""#));
    stale.shows(&format!(r#"name="{little}" value="2""#));
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        batches::list(&mut conn, b.day)
            .await
            .expect("list")
            .is_empty()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn grams_recalculate_on_the_server_without_saving(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = stored(&pool, id).await;
    let path = batch_path(b.day, id);
    let page = baker.get(&path).await;
    page.shows(&format!(
        "<div hx-post=\"{path}/preview\" hx-trigger=\"input delay:400ms\" hx-include=\"closest form\""
    ));
    page.lacks(&format!("<form method=\"post\" action=\"{path}\" hx-post"));
    page.shows(&english_with("batch-lines-caption", &[("grams", "9,000")]));

    let pct = |i: usize| format!("pct-{}", batch.lines[i].id.get());
    let pieces = format!("pieces-{}", b.bread.get());
    let (p0, p1, p2) = (pct(0), pct(1), pct(2));
    let fields = [
        (p0.as_str(), "100"),
        (p1.as_str(), "70"),
        (p2.as_str(), "2"),
        (pieces.as_str(), "12"),
    ];
    let reply = baker.post_htmx(&format!("{path}/preview"), &fields).await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.shows("id=\"grams\"");
    reply.shows(&english_with("batch-lines-caption", &[("grams", "10,800")]));
    reply.shows(&english_with("batch-line-changed", &[("name", "Water")]));
    // 10 800 g over 172%: flour 6 279, water 4 395, salt 126.
    reply.shows("6,279");
    reply.shows("4,395");
    let unchanged = stored(&pool, id).await;
    assert_eq!(unchanged, batch, "a preview saves nothing");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_adjusts_mixes_and_records_the_bake(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = stored(&pool, id).await;
    let path = batch_path(b.day, id);
    let pct = |i: usize| format!("pct-{}", batch.lines[i].id.get());
    let pieces = format!("pieces-{}", b.bread.get());

    let wrong = baker
        .post(
            &path,
            &[
                (pct(0).as_str(), "100"),
                (pct(1).as_str(), "veel"),
                (pct(2).as_str(), "2"),
                (pieces.as_str(), "10"),
            ],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("batch-error-pct"));
    wrong.shows("value=\"veel\"");

    baker
        .post(
            &path,
            &[
                (pct(0).as_str(), "100"),
                (pct(1).as_str(), "72,5"),
                (pct(2).as_str(), "2"),
                (pieces.as_str(), "10"),
                ("reason", "nieuwe bloem"),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let adjusted = stored(&pool, id).await;
    assert_eq!(adjusted.status, Status::Adjusted);
    assert_eq!(adjusted.lines[1].actual_pct, Pct::from_thousandths(72_500));
    assert_eq!(adjusted.lines[1].reason.as_deref(), Some("nieuwe bloem"));
    let mut conn = pool.acquire().await.expect("conn");
    let history = orders::audit::history(&mut conn, "batch", id.get())
        .await
        .expect("history");
    assert!(history.last().expect("entry").actor.starts_with("staff:"));
    drop(conn);

    baker
        .post(
            &format!("{path}/lines"),
            &[
                ("ingredient", &b.rye.get().to_string()),
                ("add_pct", "10"),
                ("add_reason", ""),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let page = baker.get(&path).await;
    page.shows(&english_with("batch-line-added", &[("name", "Roggebloem")]));

    baker
        .post(&format!("{path}/mixed"), &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let page = baker.get(&path).await;
    page.shows(&english("batch-locked"));
    page.lacks(&format!("hx-post=\"{path}/preview\""));
    let refused = baker
        .post(&path, &[(pct(1).as_str(), "60"), (pieces.as_str(), "10")])
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    refused.shows(&english("batch-locked"));
    let refused = baker.post(&format!("{path}/mixed"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(
        stored(&pool, id).await.lines[1].actual_pct,
        Pct::from_thousandths(72_500)
    );

    let actual = format!("actual-{}", b.bread.get());
    let waste = format!("waste-{}", b.bread.get());
    let wrong = baker
        .post(
            &format!("{path}/actuals"),
            &[(actual.as_str(), "9"), (waste.as_str(), "10")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("batch-error-waste"));
    baker
        .post(
            &format!("{path}/actuals"),
            &[(actual.as_str(), "9"), (waste.as_str(), "1")],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let baked = stored(&pool, id).await;
    assert_eq!(baked.status, Status::Baked);
    assert_eq!(baked.outputs[0].actual_pieces, Some(9));
    assert_eq!(baked.outputs[0].waste_pieces, Some(1));
}

/// ADR 0053, "Rounding": a batch line that is not flour keeps two decimals below 1%.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_batch_line_below_one_percent_keeps_two_decimals(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let yeast = ingredient(&pool, "Gist", IngredientRole::Other).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = stored(&pool, id).await;
    let path = batch_path(b.day, id);
    let pieces = format!("pieces-{}", b.bread.get());

    for (ingredient, typed) in [(yeast, "0,244"), (b.rye, "0,24")] {
        baker
            .post(
                &format!("{path}/lines"),
                &[
                    ("ingredient", &ingredient.get().to_string()),
                    ("add_pct", typed),
                    ("add_reason", ""),
                ],
            )
            .await
            .redirects_to(&format!("{path}?opgeslagen=1"));
    }
    let added = stored(&pool, id).await;
    let actual = |batch: &batches::Batch| -> Vec<u32> {
        batch.lines[batch.lines.len() - 2..]
            .iter()
            .map(|line| line.actual_pct.thousandths())
            .collect()
    };
    assert_eq!(actual(&added), vec![240, 200], "yeast, then rye flour");
    let field = |line: &batches::BatchLine| format!("pct-{}", line.id.get());
    let page = baker.get(&path).await;
    let yeast_field = field(&added.lines[batch.lines.len()]);
    page.shows(&format!("name=\"{yeast_field}\" value=\"0.24\""));

    let rye_field = field(&added.lines[batch.lines.len() + 1]);
    let mut fields: Vec<(String, String)> = batch
        .lines
        .iter()
        .map(|line| {
            (
                field(line),
                (line.actual_pct.thousandths() / 1000).to_string(),
            )
        })
        .collect();
    fields.push((yeast_field, "0,125".to_owned()));
    fields.push((rye_field, "0,25".to_owned()));
    fields.push((pieces, "10".to_owned()));
    fields.push(("reason".to_owned(), "minder gist".to_owned()));
    let posted: Vec<(&str, &str)> = fields
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    baker
        .post(&path, &posted)
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(actual(&stored(&pool, id).await), vec![130, 300]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_starts_a_batch_by_hand(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let list = list_path(b.day);
    let page = baker.get(&list).await;
    page.shows(&format!("value=\"{}\"", b.bread.get()));
    let wrong = baker
        .post(
            &format!("{list}/new"),
            &[("product_id", &b.bread.get().to_string()), ("pieces", "0")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("batches-manual-error-pieces"));
    let reply = baker
        .post(
            &format!("{list}/new"),
            &[("product_id", &b.bread.get().to_string()), ("pieces", "40")],
        )
        .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    let mut conn = pool.acquire().await.expect("conn");
    let made = batches::list(&mut conn, b.day).await.expect("list");
    assert_eq!(made.len(), 1);
    assert_eq!(made[0].dough_g(), 36_000);
    assert_eq!(
        reply.location(),
        format!("{}?opgeslagen=1", batch_path(b.day, made[0].id))
    );
    let other_day = baker
        .get(&format!(
            "/staff/bake-days/999/batches/{}",
            made[0].id.get()
        ))
        .await;
    assert_eq!(other_day.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_saves_an_adjusted_batch_as_the_next_recipe_version(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let batch = stored(&pool, id).await;
    let path = batch_path(b.day, id);
    let promote = format!("{path}/promote");

    let unchanged = owner.post(&promote, &[]).await;
    assert_eq!(unchanged.status, StatusCode::UNPROCESSABLE_ENTITY);
    unchanged.shows(&english("batch-promote-unchanged"));

    let pct = |i: usize| format!("pct-{}", batch.lines[i].id.get());
    let pieces = format!("pieces-{}", b.bread.get());
    owner
        .post(
            &path,
            &[
                (pct(0).as_str(), "100"),
                (pct(1).as_str(), "72,5"),
                (pct(2).as_str(), "2"),
                (pieces.as_str(), "10"),
                ("reason", "nieuwe bloem"),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    owner.get(&path).await.shows(&english("batch-promote"));

    let reply = owner.post(&promote, &[]).await;
    let mut conn = pool.acquire().await.expect("conn");
    let version = batches::promoted_version(&mut conn, id)
        .await
        .expect("read")
        .expect("promoted");
    drop(conn);
    let version_path = format!(
        "/staff/recipes/{}/versions/{}",
        batch.recipe_id.get(),
        version.id.get()
    );
    reply.redirects_to(&format!("{version_path}?opgeslagen=1"));
    assert_eq!(version.version, 2);
    assert!(version.notes.contains("nieuwe bloem"));
    owner.get(&version_path).await.shows("nieuwe bloem");

    owner
        .post(&promote, &[])
        .await
        .redirects_to(&format!("{version_path}?opgeslagen=1"));
    let page = owner.get(&path).await;
    page.shows(&english_with("batch-promoted", &[("n", "2")]));
    page.shows(&version_path);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_draft_blocks_saving_a_batch_as_a_version(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = stored(&pool, id).await;
    let mut conn = pool.acquire().await.expect("conn");
    batches::adjust(
        &mut conn,
        id,
        &batches::Adjustment {
            lines: vec![(batch.lines[1].id, Pct::from_thousandths(70_000))],
            ..batches::Adjustment::default()
        },
        orders::audit::Actor::System("test"),
        app.clock.as_ref(),
    )
    .await
    .expect("adjust");
    store::new_version(&mut conn, batch.recipe_id)
        .await
        .expect("draft");
    drop(conn);

    let reply = baker
        .post(&format!("{}/promote", batch_path(b.day, id)), &[])
        .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    reply.shows(&english_with("batch-promote-draft-exists", &[("n", "2")]));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_batch_page_shows_the_steps_of_its_version_with_times(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let mut conn = pool.acquire().await.expect("conn");
    let version: i64 =
        sqlx::query_scalar("SELECT current_version_id FROM recipe WHERE name = 'Desembrood'")
            .fetch_one(&mut *conn)
            .await
            .expect("version");
    let version = domain::RecipeVersionId::new(version);
    let seen = |m: &recipes::Method| recipes::method::stamp(m);
    let none = recipes::method::method(&mut conn, version)
        .await
        .expect("method");
    recipes::method::set_kind(&mut conn, version, &seen(&none), recipes::MethodKind::Steps)
        .await
        .expect("steps");
    for (name, minutes) in [("Autolyse", 30), ("Bulk", 240)] {
        let now = recipes::method::method(&mut conn, version)
            .await
            .expect("method");
        let step = recipes::Step {
            name: name.to_owned(),
            duration_min: Some(minutes),
            temperature_c: None,
            notes: String::new(),
        };
        recipes::method::edit_step(
            &mut conn,
            version,
            &seen(&now),
            recipes::StepEdit::Add(step),
        )
        .await
        .expect("step");
    }
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);

    let page = baker.get(&path).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("method-title"));
    page.shows("<span class=\"method-time\">11:00</span>");
    page.shows("<span class=\"method-time\">11:30</span>");
    page.shows("<span class=\"method-time\">15:30</span>");
    page.lacks("action=\"/staff/recipes");

    let late = baker.get(&format!("{path}?start=22:00")).await;
    late.shows("<span class=\"method-time\">22:30</span>");
    late.shows(
        "<span class=\"method-time\">02:30 <span class=\"method-later\">+1 day</span></span>",
    );
}

async fn recipe_of(pool: &PgPool, product: ProductId) -> i64 {
    sqlx::query_scalar("SELECT recipe_id FROM product WHERE id = $1")
        .bind(product.get())
        .fetch_one(pool)
        .await
        .expect("recipe")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_dough_loss_is_set_once_and_every_page_says_it_in_words(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let before = manual_batch(&pool, &b, &app.clock).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let settings = owner.get("/staff/settings").await;
    settings.shows(&english("settings-dough-loss-title"));
    settings.shows("<form class=\"autosave\" id=\"veld-dough_loss\"");
    settings.shows("name=\"dough_loss\" value=\"0\"");
    let needs_path = format!("/staff/bake-days/{}/ingredients", b.day.get());
    let needs = baker.get(&needs_path).await;
    needs.lacks(&english("needs-dough-loss-column"));
    needs.lacks(&english("needs-builds"));

    let refused = baker
        .post("/staff/settings/veld/dough_loss", &[("dough_loss", "2")])
        .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    for wrong in ["11", "1.55", "", "veel", "-1"] {
        let refused = owner
            .post("/staff/settings/veld/dough_loss", &[("dough_loss", wrong)])
            .await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{wrong:?}"
        );
        refused.shows(&english("settings-dough-loss-error"));
    }
    let toast = owner
        .post_htmx("/staff/settings/veld/dough_loss", &[("dough_loss", "11")])
        .await;
    assert_eq!(toast.status, StatusCode::UNPROCESSABLE_ENTITY);
    toast.shows("value=\"11\"");
    toast.shows("<div class=\"toast toast-error\" id=\"toast-veld-dough_loss\" role=\"alert\">");

    owner
        .post("/staff/settings/veld/dough_loss", &[("dough_loss", "2")])
        .await
        .redirects_to("/staff/settings");
    let saved = owner
        .post_htmx(
            "/staff/settings/veld/dough_loss",
            &[("dough_loss", " 1,5 % ")],
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows("<form class=\"autosave\" id=\"veld-dough_loss\"");
    saved.shows("value=\"1.5\"");
    owner
        .get("/staff/settings")
        .await
        .shows("name=\"dough_loss\" value=\"1.5\"");

    let old = baker.get(&batch_path(b.day, before)).await;
    old.shows(&english_with("batch-lines-caption", &[("grams", "9,000")]));
    old.lacks("% loss");
    assert_eq!(stored(&pool, before).await.dough_g(), 9_000);

    let made = manual_batch(&pool, &b, &app.clock).await;
    let path = batch_path(b.day, made);
    let page = baker.get(&path).await;
    page.shows("<p>9,000 g for 10 pieces + 1.5% loss = 9,135 g</p>");
    page.shows(&english_with("batch-lines-caption", &[("grams", "9,135")]));
    page.shows(&english_with("batch-kg", &[("kg", "9.135")]));
    // 9 135 g over 177%: flour 5 161, water 3 871, salt 103.
    page.shows("5,161");
    page.shows("3,871");
    baker
        .get(&list_path(b.day))
        .await
        .shows(&english_with("batch-kg", &[("kg", "9.135")]));

    let batch = stored(&pool, made).await;
    let pct = |i: usize| format!("pct-{}", batch.lines[i].id.get());
    let pieces = format!("pieces-{}", b.bread.get());
    let (p0, p1, p2) = (pct(0), pct(1), pct(2));
    let preview = baker
        .post_htmx(
            &format!("{path}/preview"),
            &[
                (p0.as_str(), "100"),
                (p1.as_str(), "75"),
                (p2.as_str(), "2"),
                (pieces.as_str(), "12"),
            ],
        )
        .await;
    preview.shows("<p>10,800 g for 12 pieces + 1.5% loss = 10,962 g</p>");
    preview.shows(&english_with("batch-lines-caption", &[("grams", "10,962")]));
    let one = baker
        .post_htmx(
            &format!("{path}/preview"),
            &[
                (p0.as_str(), "100"),
                (p1.as_str(), "75"),
                (p2.as_str(), "2"),
                (pieces.as_str(), "1"),
            ],
        )
        .await;
    one.shows("<p>900 g for 1 piece + 1.5% loss = 914 g</p>");

    // 25 pieces to bake, none past the deadline: the recipe in use with the bakery's loss.
    let needs = baker.get(&needs_path).await;
    needs.shows(&english("needs-dough-loss-column"));
    needs.shows("22.500 kg for 25 pieces + 1.5% loss = 22.838 kg");

    let recipe = recipe_of(&pool, b.bread).await;
    let recipe_path = format!("/staff/recipes/{recipe}");
    let recipe_page = baker.get(&recipe_path).await;
    recipe_page.shows("<form class=\"autosave\" id=\"veld-dough_loss\"");
    recipe_page.shows("name=\"dough_loss\" value=\"\"");
    recipe_page.lacks("name=\"build_extra\"");
    let wrong = baker
        .post_htmx(
            &format!("{recipe_path}/veld/dough_loss"),
            &[("dough_loss", "12")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("recipe-dough-loss-error"));
    wrong.shows("value=\"12\"");
    let own = baker
        .post_htmx(
            &format!("{recipe_path}/veld/dough_loss"),
            &[("dough_loss", "3")],
        )
        .await;
    assert_eq!(own.status, StatusCode::OK, "{}", own.text);
    own.shows("name=\"dough_loss\" value=\"3\"");
    baker
        .get(&needs_path)
        .await
        .shows("22.500 kg for 25 pieces + 3% loss = 23.175 kg");
    assert_eq!(stored(&pool, made).await.dough_g(), 9_135);
    let third = manual_batch(&pool, &b, &app.clock).await;
    assert_eq!(stored(&pool, third).await.dough_g(), 9_270);

    baker
        .post(
            &format!("{recipe_path}/veld/dough_loss"),
            &[("dough_loss", "")],
        )
        .await
        .redirects_to(&recipe_path);
    baker
        .get(&needs_path)
        .await
        .shows("22.500 kg for 25 pieces + 1.5% loss = 22.838 kg");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_levain_with_a_build_extra_shows_build_use_and_keep(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let mut conn = pool.acquire().await.expect("conn");
    let (levain, levain_version) = store::create(
        &mut conn,
        &RecipeInput {
            name: "Levain".to_owned(),
            kind: RecipeKind::Preferment,
        },
    )
    .await
    .expect("levain");
    let (flour, water, salt): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT id FROM ingredient WHERE name = 'Tarwebloem'),
            (SELECT id FROM ingredient WHERE name = 'Water'),
            (SELECT id FROM ingredient WHERE name = 'Zeezout')",
    )
    .fetch_one(&mut *conn)
    .await
    .expect("ingredients");
    let line = |pct: u32, part| LineInput {
        pct: Pct::from_thousandths(pct * 1000),
        part,
    };
    let ingredient = |id| LinePart::Ingredient(IngredientId::new(id));
    store::save_draft(
        &mut conn,
        levain_version.id,
        &DraftInput {
            lines: vec![line(100, ingredient(flour)), line(100, ingredient(water))],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("levain lines");
    let recipe = recipe_of(&pool, b.bread).await;
    let version = store::new_version(&mut conn, domain::RecipeId::new(recipe))
        .await
        .expect("draft");
    store::save_draft(
        &mut conn,
        version.id,
        &DraftInput {
            lines: vec![
                line(100, ingredient(flour)),
                line(72, ingredient(water)),
                line(2, ingredient(salt)),
                line(20, LinePart::Sub(levain_version.id)),
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("lines");
    drop(conn);
    let needs_path = format!("/staff/bake-days/{}/ingredients", b.day.get());
    baker.get(&needs_path).await.lacks(&english("needs-builds"));

    let levain_path = format!("/staff/recipes/{}", levain.id.get());
    let page = baker.get(&levain_path).await;
    page.shows("<form class=\"autosave\" id=\"veld-build_extra\"");
    page.shows("name=\"build_extra\" value=\"\"");
    page.shows("name=\"dough_loss\"");
    for (kind, shown) in [("dough", false), ("preferment", true)] {
        let changed = baker
            .post_htmx(&format!("{levain_path}/veld/kind"), &[("kind", kind)])
            .await;
        assert_eq!(changed.status, StatusCode::OK, "{}", changed.text);
        assert_eq!(
            changed.headers.get("hx-redirect").expect("reload"),
            levain_path.as_str()
        );
        let page = baker.get(&levain_path).await;
        assert_eq!(page.text.contains("name=\"build_extra\""), shown, "{kind}");
    }
    for wrong in ["veel", "0", "101%", "1.5"] {
        let refused = baker
            .post_htmx(
                &format!("{levain_path}/veld/build_extra"),
                &[("build_extra", wrong)],
            )
            .await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{wrong:?}"
        );
        refused.shows(&english("recipe-build-extra-error"));
        refused.shows(&format!("value=\"{wrong}\""));
    }
    let percent = baker
        .post_htmx(
            &format!("{levain_path}/veld/build_extra"),
            &[("build_extra", "12,5 %")],
        )
        .await;
    assert_eq!(percent.status, StatusCode::OK, "{}", percent.text);
    percent.shows("name=\"build_extra\" value=\"12.5%\"");
    baker
        .post(
            &format!("{levain_path}/veld/build_extra"),
            &[("build_extra", "100")],
        )
        .await
        .redirects_to(&levain_path);
    baker
        .get(&levain_path)
        .await
        .shows("name=\"build_extra\" value=\"100 g\"");

    let mut conn = pool.acquire().await.expect("conn");
    let made = batches::start_manual(
        &mut conn,
        b.day,
        b.bread,
        20,
        orders::audit::Actor::System("test"),
        app.clock.as_ref(),
    )
    .await
    .expect("batch");
    drop(conn);

    // 18 000 g over 194%: levain 1 856; with 100 g to keep, build 1 956.
    let page = baker.get(&batch_path(b.day, made)).await;
    page.shows(&english("batch-builds-caption"));
    page.shows(&english("batch-builds-note"));
    let row = page
        .text
        .split("<tr>")
        .find(|row| row.contains("1,956"))
        .expect("build row");
    assert!(row.contains(&english_with(
        "batch-sub",
        &[("name", "Levain"), ("n", "1")]
    )));
    assert!(row.contains("1,856"), "{row}");
    assert!(row.contains(">100<"), "{row}");
    page.shows(&english_with("batch-lines-caption", &[("grams", "18,000")]));
    page.lacks("% loss");

    // 25 pieces before the deadline: 22 500 g, levain 2 320, build 2 420.
    let needs = baker.get(&needs_path).await;
    needs.shows(&english("needs-builds"));
    needs.shows(&english("needs-builds-intro"));
    needs.shows("2.420 kg");
    needs.shows("2.320 kg");
    needs.shows("100 g");
    needs.lacks(&english("needs-dough-loss-column"));
    let csv = baker.get(&format!("{needs_path}/csv")).await;
    // Flour: 11 598 in the dough, 1 160 in the levain it uses and 50 in what is kept.
    csv.shows("Tarwebloem;12808");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_spare_piece_is_an_extra_that_needs_dough(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let extras_path = format!("/staff/bake-days/{}/extras", b.day.get());
    let form = baker.get(&extras_path).await;
    form.shows("value=\"spare\"");
    form.shows(&english("extra-purpose-spare"));
    let bread = b.bread.get().to_string();
    let added = baker
        .post(
            &extras_path,
            &[("product_id", &bread), ("qty", "1"), ("purpose", "spare")],
        )
        .await;
    assert_eq!(added.status, StatusCode::SEE_OTHER, "{}", added.text);
    let mut conn = pool.acquire().await.expect("conn");
    let stored = extras::list(&mut conn, b.day).await.expect("extras");
    assert!(
        stored
            .iter()
            .any(|e| e.purpose == Purpose::Spare && e.qty == 1)
    );
    drop(conn);

    let production = baker
        .get(&format!("/staff/bake-days/{}/production", b.day.get()))
        .await;
    production.shows(&english("production-extra-spare"));
    let sum_row = production
        .text
        .split("<tr>")
        .find(|row| row.starts_with(&format!("<td>{}</td>", english("production-sum"))))
        .expect("sum row");
    let sums: Vec<u64> = sum_row
        .split("<td class=\"table-number\">")
        .skip(1)
        .map(|cell| cell.split('<').next().unwrap().parse().unwrap())
        .collect();
    assert_eq!(sums.len(), 7, "{sum_row}");
    assert_eq!(sums[4], 1, "the spare is in the sum row");
    assert_eq!(sums[6], sums[..6].iter().sum::<u64>(), "{sum_row}");
    baker.get(&list_path(b.day)).await.shows(&english_with(
        "batches-unbatched",
        &[("product", "Desem wit"), ("n", "26")],
    ));
    baker
        .get(&format!("/staff/bake-days/{}/ingredients", b.day.get()))
        .await
        .shows("23.400 kg");
}

/// The table row whose first cell is `first`, from that cell to the end of the row.
fn row<'a>(page: &'a str, first: &str) -> &'a str {
    let start = page
        .find(&format!("<td>{first}</td>"))
        .unwrap_or_else(|| panic!("no row {first:?} in:\n{page}"));
    let rest = &page[start..];
    &rest[..rest.find("</tr>").expect("end of row")]
}

fn cells(row: &str) -> Vec<String> {
    row.split("<td")
        .skip(1)
        .map(|cell| {
            let text = &cell[cell.find('>').expect("cell") + 1..];
            text[..text.find("</td>").expect("cell end")].to_owned()
        })
        .collect()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn rye_on_top_shows_the_drift_and_taking_it_from_the_wheat_fixes_it(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);

    let page = baker.get(&path).await;
    page.shows(&english("batch-health-caption"));
    let same = english("batch-health-same");
    assert_eq!(
        cells(row(&page.text, &english("batch-health-hydration")))[1..],
        ["75%", same.as_str()]
    );
    page.lacks(&english_with("batch-flour-over", &[("pct", "120%")]));
    page.lacks(&format!("action=\"{path}/flour\""));
    page.shows("name=\"take_from\"");

    baker
        .post(
            &format!("{path}/lines"),
            &[
                ("ingredient", &b.rye.get().to_string()),
                ("add_pct", "20"),
                ("take_from", ""),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let page = baker.get(&path).await;
    page.shows(&english_with("batch-flour-over", &[("pct", "120%")]));
    let figures = |label: &str| cells(row(&page.text, &english(label)))[1..].to_vec();
    assert_eq!(figures("batch-health-main-flour"), ["120%", "100%"]);
    assert_eq!(figures("batch-health-hydration"), ["62.5%", "75%"]);
    assert_eq!(figures("batch-health-salt-main"), ["1.7%", "2%"]);
    page.lacks(&english("batch-health-salt-all"));
    page.shows(&format!("action=\"{path}/flour\""));

    let wheat = stored(&pool, id).await.lines[0].id;
    let short = stored(&pool, id).await.lines[3].id;
    let mut conn = pool.acquire().await.expect("conn");
    batches::adjust(
        &mut conn,
        id,
        &batches::Adjustment {
            lines: vec![(wheat, Pct::from_thousandths(130_000))],
            ..batches::Adjustment::default()
        },
        orders::audit::Actor::System("test"),
        app.clock.as_ref(),
    )
    .await
    .expect("adjust");
    drop(conn);
    // 130 + 20 = 150%: the rye cannot give up 50%.
    let refused = baker
        .post(
            &format!("{path}/flour"),
            &[("from", &short.get().to_string())],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english_with(
        "batch-flour-short",
        &[("name", "Roggebloem"), ("pct", "20%")],
    ));
    baker
        .post(
            &format!("{path}/flour"),
            &[("from", &wheat.get().to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(
        stored(&pool, id).await.lines[0].actual_pct,
        Pct::from_thousandths(80_000)
    );
    let page = baker.get(&path).await;
    page.lacks(&english_with("batch-flour-over", &[("pct", "120%")]));
    let figures = |label: &str| cells(row(&page.text, &english(label)))[1..].to_vec();
    assert_eq!(figures("batch-health-main-flour"), ["100%", same.as_str()]);
    assert_eq!(figures("batch-health-hydration"), ["75%", same.as_str()]);
    assert_eq!(figures("batch-health-salt-main"), ["2%", same.as_str()]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_added_flour_takes_its_share_from_the_flour_chosen(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let spelt = ingredient(&pool, "Speltbloem", IngredientRole::Flour).await;
    let seeds = ingredient(&pool, "Lijnzaad", IngredientRole::Other).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);
    let wheat = stored(&pool, id).await.lines[0].id.get().to_string();

    let refused = baker
        .post(
            &format!("{path}/lines"),
            &[
                ("ingredient", &seeds.get().to_string()),
                ("add_pct", "5"),
                ("take_from", &wheat),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("batch-add-error-from"));
    let refused = baker
        .post(
            &format!("{path}/lines"),
            &[
                ("ingredient", &spelt.get().to_string()),
                ("add_pct", "150"),
                ("take_from", &wheat),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english_with(
        "batch-add-error-short",
        &[("name", "Tarwebloem"), ("pct", "100%")],
    ));
    assert_eq!(stored(&pool, id).await.lines.len(), 3);

    baker
        .post(
            &format!("{path}/lines"),
            &[
                ("ingredient", &spelt.get().to_string()),
                ("add_pct", "30"),
                ("add_reason", "speltproef"),
                ("take_from", &wheat),
            ],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let batch = stored(&pool, id).await;
    let pcts: Vec<u32> = batch
        .lines
        .iter()
        .map(|l| l.actual_pct.thousandths())
        .collect();
    assert_eq!(pcts, [70_000, 75_000, 2_000, 30_000]);
    let page = baker.get(&path).await;
    page.lacks(&english_with("batch-flour-over", &[("pct", "130%")]));
    assert_eq!(
        cells(row(&page.text, &english("batch-health-main-flour")))[1],
        "100%"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_counts_in_hydration_and_salt_of_all_flour(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let mut conn = pool.acquire().await.expect("conn");
    let desem = ingredients::create(
        &mut conn,
        &IngredientInput {
            name: "Desem".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: Some(Pct::from_thousandths(100_000)),
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        },
    )
    .await
    .expect("starter")
    .id;
    drop(conn);
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);
    baker
        .post(
            &format!("{path}/lines"),
            &[("ingredient", &desem.get().to_string()), ("add_pct", "20")],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    let page = baker.get(&path).await;
    let figures = |label: &str| cells(row(&page.text, &english(label)))[1..].to_vec();
    assert_eq!(figures("batch-health-main-flour"), ["100%", "Same"]);
    assert_eq!(figures("batch-health-total-flour"), ["110%", "100%"]);
    // 75 + 10 water on 100 + 10 flour.
    assert_eq!(figures("batch-health-hydration"), ["77.3%", "75%"]);
    assert_eq!(figures("batch-health-salt-main"), ["2%", "Same"]);
    assert_eq!(figures("batch-health-salt-all"), ["1.8%", "2%"]);
    page.lacks(&english_with("batch-flour-over", &[("pct", "100%")]));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_mixed_batch_shows_its_figures_but_offers_no_change(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);
    baker
        .post(
            &format!("{path}/lines"),
            &[("ingredient", &b.rye.get().to_string()), ("add_pct", "20")],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    baker
        .post(&format!("{path}/mixed"), &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));

    let page = baker.get(&path).await;
    page.shows(&english_with("batch-flour-over", &[("pct", "120%")]));
    assert_eq!(
        cells(row(&page.text, &english("batch-health-hydration")))[1..],
        ["62.5%", "75%"]
    );
    page.lacks(&format!("action=\"{path}/flour\""));
    page.lacks("name=\"take_from\"");
    page.lacks(&format!("action=\"{path}/lines\""));
    let wheat = stored(&pool, id).await.lines[0].id.get().to_string();
    let refused = baker
        .post(&format!("{path}/flour"), &[("from", &wheat)])
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    assert_eq!(
        stored(&pool, id).await.lines[0].actual_pct,
        Pct::from_thousandths(100_000)
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_test_loaf_weighs_its_yeast_in_tenths_of_a_gram(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let yeast = ingredient(&pool, "Gist", IngredientRole::Other).await;
    let mut conn = pool.acquire().await.expect("conn");
    let id = batches::start_manual(
        &mut conn,
        b.day,
        b.bread,
        1,
        orders::audit::Actor::System("test"),
        app.clock.as_ref(),
    )
    .await
    .expect("batch");
    drop(conn);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);
    baker
        .post(
            &format!("{path}/lines"),
            &[("ingredient", &yeast.get().to_string()), ("add_pct", "0,1")],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));

    let page = baker.get(&path).await;
    page.shows(&english_with("batch-lines-caption", &[("grams", "900")]));
    let grams = |name: &str| cells(row(&page.text, name)).last().cloned().expect("grams");
    // 900 g over 177.1%: wheat 508.2, water 381.1, salt 10.16, yeast 0.508.
    assert_eq!(grams("Tarwebloem"), "508");
    assert_eq!(grams("Water"), "381");
    assert_eq!(grams("Zeezout"), "10.2");
    assert_eq!(
        grams(&english_with("batch-line-added", &[("name", "Gist")])),
        "0.5"
    );
    assert_eq!(grams("Gist"), "0.5", "the total per ingredient too");
    page.shows(&english("batch-fine-note"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn flour_set_to_zero_still_warns_and_can_be_restored(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = batch_path(b.day, id);
    let wheat = stored(&pool, id).await.lines[0].id;
    let mut conn = pool.acquire().await.expect("conn");
    batches::adjust(
        &mut conn,
        id,
        &batches::Adjustment {
            lines: vec![(wheat, Pct::from_thousandths(0))],
            ..batches::Adjustment::default()
        },
        orders::audit::Actor::System("test"),
        app.clock.as_ref(),
    )
    .await
    .expect("adjust");
    drop(conn);

    let page = baker.get(&path).await;
    page.shows(&english_with("batch-flour-under", &[("pct", "0%")]));
    assert_eq!(
        cells(row(&page.text, &english("batch-health-main-flour")))[1..],
        ["0%", "100%"]
    );
    page.shows(&format!("action=\"{path}/flour\""));
    baker
        .post(
            &format!("{path}/flour"),
            &[("from", &wheat.get().to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    assert_eq!(stored(&pool, id).await.lines[0].actual_pct, Pct::HUNDRED);
}

async fn record_of(pool: &PgPool, id: BatchId) -> production::record::Record {
    let mut conn = pool.acquire().await.expect("conn");
    production::record::get(&mut conn, id)
        .await
        .expect("record")
}

async fn mixed_and_baked(pool: &PgPool, b: &Bakery, id: BatchId, clock: &FakeClock) {
    let mut conn = pool.acquire().await.expect("conn");
    let actor = orders::audit::Actor::System("test");
    batches::mark_mixed(&mut conn, id, actor, clock)
        .await
        .expect("mixed");
    batches::record_actuals(
        &mut conn,
        id,
        &[batches::Actual {
            product_id: b.bread,
            pieces: 10,
            waste: 0,
        }],
        actor,
        clock,
    )
    .await
    .expect("actuals");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_bake_record_field_saves_on_its_own_after_baking(pool: PgPool) {
    use production::record::{Rating, Record};
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    mixed_and_baked(&pool, &b, id, &app.clock).await;
    let before = stored(&pool, id).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);

    let page = baker.get(&batch).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english("batch-record-title"));
    let (_, dough_label) = page.text.split_once(r#"for="dough_temp">"#).unwrap();
    let (dough_label, _) = dough_label.split_once("</label>").unwrap();
    assert!(dough_label.contains("Final dough temperature (FDT"));
    assert!(dough_label.contains(&english("field-optional")));
    page.shows("right after mixing");
    for field in [
        "dough_temp",
        "water_temp",
        "room_temp",
        "bulk",
        "oven",
        "result",
        "next_time",
        "notes",
    ] {
        page.shows(&format!(
            r#"id="veld-{field}" method="post" action="{batch}/veld/{field}""#
        ));
    }
    page.shows(r#"inputmode="decimal""#);

    for (field, values, shown) in [
        (
            "dough_temp",
            vec![("dough_temp", "25,5")],
            r#"value="25.5""#,
        ),
        (
            "water_temp",
            vec![("water_temp", "-1.5")],
            r#"value="-1.5""#,
        ),
        ("room_temp", vec![("room_temp", "21")], r#"value="21.0""#),
        (
            "bulk",
            vec![("bulk_hours", "4"), ("bulk_minutes", "30")],
            r#"value="30""#,
        ),
        (
            "oven",
            vec![("oven", " 240 °C, steam ")],
            r#"value="240 °C, steam""#,
        ),
        (
            "result",
            vec![("result", "okay")],
            r#"value="okay" selected"#,
        ),
        (
            "next_time",
            vec![("next_time", "Shorter bulk ")],
            "Shorter bulk </textarea>",
        ),
        (
            "notes",
            vec![("notes", "Cold kitchen")],
            "Cold kitchen</textarea>",
        ),
    ] {
        let reply = baker
            .post_htmx(&format!("{batch}/veld/{field}"), &values)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
        reply.shows(&format!(r#"id="veld-{field}""#));
        reply.shows(shown);
        reply.lacks("toast-error");
    }
    assert_eq!(
        record_of(&pool, id).await,
        Record {
            dough_temp: Some(255),
            water_temp: Some(-15),
            room_temp: Some(210),
            bulk_minutes: Some(270),
            oven: "240 °C, steam".to_owned(),
            rating: Some(Rating::Okay),
            next_time: "Shorter bulk".to_owned(),
            notes: "Cold kitchen".to_owned(),
        }
    );
    let after = stored(&pool, id).await;
    assert_eq!(after.lines, before.lines);
    assert_eq!(after.outputs, before.outputs);
    assert_eq!(after.status, Status::Baked);

    let hours_cleared = baker
        .post_htmx(
            &format!("{batch}/veld/bulk"),
            &[("bulk_hours", ""), ("bulk_minutes", "30")],
        )
        .await;
    assert_eq!(hours_cleared.status, StatusCode::OK);
    hours_cleared.shows(r#"name="bulk_hours" value="""#);
    assert_eq!(record_of(&pool, id).await.bulk_minutes, Some(30));
    let bulk_cleared = baker
        .post_htmx(
            &format!("{batch}/veld/bulk"),
            &[("bulk_hours", ""), ("bulk_minutes", "")],
        )
        .await;
    assert_eq!(bulk_cleared.status, StatusCode::OK);
    bulk_cleared.shows(r#"name="bulk_minutes" value="""#);
    assert_eq!(record_of(&pool, id).await.bulk_minutes, None);

    let plain = baker
        .post(&format!("{batch}/veld/result"), &[("result", "")])
        .await;
    plain.redirects_to(&format!("{batch}#bakverslag"));
    assert_eq!(record_of(&pool, id).await.rating, None);

    let unknown = baker
        .post_htmx(&format!("{batch}/veld/status"), &[("status", "planned")])
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_bake_record_field_that_does_not_read_says_why_next_to_it(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);
    let long = "x".repeat(201);
    for (field, values, error) in [
        (
            "dough_temp",
            vec![("dough_temp", "warm")],
            english("batch-record-error-temp"),
        ),
        (
            "dough_temp",
            vec![("dough_temp", "61")],
            english("batch-record-error-temp"),
        ),
        (
            "water_temp",
            vec![("water_temp", "-6")],
            english("batch-record-error-temp"),
        ),
        (
            "bulk",
            vec![("bulk_hours", "4"), ("bulk_minutes", "75")],
            english("batch-record-error-bulk"),
        ),
        (
            "bulk",
            vec![("bulk_hours", "73"), ("bulk_minutes", "")],
            english("batch-record-error-bulk"),
        ),
        (
            "oven",
            vec![("oven", long.as_str())],
            english_with("batch-record-error-long", &[("n", "200")]),
        ),
    ] {
        let reply = baker
            .post_htmx(&format!("{batch}/veld/{field}"), &values)
            .await;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{field}: {}",
            reply.text
        );
        reply.shows(&error);
        reply.shows(r#"aria-invalid="true""#);
        reply.shows(&format!(r#"id="toast-veld-{field}""#));
        reply.shows(values[0].1);
    }
    assert!(record_of(&pool, id).await.is_empty());

    let plain = baker
        .post(&format!("{batch}/veld/room_temp"), &[("room_temp", "hot")])
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("batch-record-error-temp"));
    plain.shows(r#"value="hot""#);
    plain.shows(&english("batch-adjust-title"));

    let warm = baker
        .post_htmx(&format!("{batch}/veld/dough_temp"), &[("dough_temp", "45")])
        .await;
    assert_eq!(warm.status, StatusCode::OK);
    warm.shows(&english("batch-record-warm-dough"));
    assert_eq!(record_of(&pool, id).await.dough_temp, Some(450));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_room_field_shows_the_kitchen_temperature_of_the_journal(pool: PgPool) {
    let app = app(pool.clone());
    app.clock.set("2026-12-05T06:00:00Z".parse().expect("now"));
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);
    let hint = english_with("batch-record-room-hint", &[("temp", "19.5")]);
    baker.get(&batch).await.lacks(&hint);
    let mut conn = pool.acquire().await.expect("conn");
    let staff: i64 = sqlx::query_scalar("SELECT id FROM staff_user LIMIT 1")
        .fetch_one(&mut *conn)
        .await
        .expect("staff");
    production::journal::add(
        &mut conn,
        app.clock.as_ref(),
        domain::StaffUserId::new(staff),
        &production::journal::EntryInput {
            day: jiff::civil::date(2026, 12, 5),
            note: String::new(),
            kitchen_temp_tenths_c: Some(195),
            humidity_pct: None,
        },
    )
    .await
    .expect("note");
    drop(conn);
    baker.get(&batch).await.shows(&hint);
    assert_eq!(record_of(&pool, id).await.room_temp, None, "only shown");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn last_time_shows_the_latest_earlier_record_of_the_recipe(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let first = manual_batch(&pool, &b, &app.clock).await;
    let second = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let date = Translator::english()
        .expect("English texts")
        .short_date(jiff::civil::date(2026, 12, 5));
    let title = english_with("batch-last-title", &[("code", "261205-1"), ("date", &date)]);

    let page = baker.get(&batch_path(b.day, second)).await;
    page.lacks(r#"id="vorige-keer""#);
    page.lacks(&english("batch-last-link"));

    let first_path = batch_path(b.day, first);
    for (field, values) in [
        ("dough_temp", vec![("dough_temp", "26")]),
        ("bulk", vec![("bulk_hours", "5"), ("bulk_minutes", "5")]),
        ("result", vec![("result", "poor")]),
        ("next_time", vec![("next_time", "Colder water")]),
    ] {
        let reply = baker
            .post_htmx(&format!("{first_path}/veld/{field}"), &values)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{field}");
    }
    let page = baker.get(&batch_path(b.day, second)).await;
    page.shows(r#"id="vorige-keer""#);
    page.shows(&title);
    page.shows(&english_with("batch-record-temp", &[("temp", "26.0")]));
    page.shows(&english_with(
        "batch-record-bulk-time",
        &[("h", "5"), ("m", "05")],
    ));
    page.shows(&english("batch-record-result-poor"));
    page.shows("Colder water");
    page.shows(&format!(r#"<a href="{first_path}">"#));
    let top = page.text.find(r#"id="vorige-keer""#).expect("last time");
    let record = page.text.find(r#"id="bakverslag""#).expect("record");
    assert!(top < record, "last time is near the top");
    assert!(page.text[top..record].contains("Final dough temperature (FDT)"));

    baker.get(&first_path).await.lacks(r#"id="vorige-keer""#);

    let recipe = stored(&pool, first).await.recipe_id;
    let recipe_page = baker.get(&format!("/staff/recipes/{}", recipe.get())).await;
    assert_eq!(recipe_page.status, StatusCode::OK);
    recipe_page.shows(&english("recipe-next-time"));
    recipe_page.shows("Colder water");
    recipe_page.shows(&english_with(
        "recipe-next-time-from",
        &[("code", "261205-1")],
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_result_and_next_time_get_a_line_in_the_journal(pool: PgPool) {
    let app = app(pool.clone());
    app.clock.set("2026-12-05T15:00:00Z".parse().expect("now"));
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);
    for (field, values) in [
        ("dough_temp", vec![("dough_temp", "25")]),
        ("result", vec![("result", "good")]),
        ("next_time", vec![("next_time", "More steam")]),
    ] {
        let reply = baker
            .post_htmx(&format!("{batch}/veld/{field}"), &values)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{field}");
    }
    let detail = format!(
        "{}; {}",
        english_with("logboek-record-result", &[("result", "good")]),
        english_with("logboek-record-next-time", &[("text", "More steam")])
    );
    let line = english_with(
        "logboek-event-batch-recorded",
        &[
            ("code", "261205-1"),
            ("recipe", "Desembrood"),
            ("detail", &detail),
        ],
    );
    let journal = baker.get("/staff/logboek/2026-12-05").await;
    assert_eq!(journal.status, StatusCode::OK);
    journal.shows(&line);
}

async fn kitchen_note(pool: &PgPool, clock: &FakeClock, tenths: i32) {
    let mut conn = pool.acquire().await.expect("conn");
    let staff: i64 = sqlx::query_scalar("SELECT id FROM staff_user LIMIT 1")
        .fetch_one(&mut *conn)
        .await
        .expect("staff");
    production::journal::add(
        &mut conn,
        clock,
        domain::StaffUserId::new(staff),
        &production::journal::EntryInput {
            day: jiff::civil::date(2026, 12, 5),
            note: String::new(),
            kitchen_temp_tenths_c: Some(tenths),
            humidity_pct: None,
        },
    )
    .await
    .expect("note");
}

fn water_result(c: &str) -> String {
    english_with("batch-water-result", &[("temp", c)])
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_water_helper_opens_with_the_target_and_the_room_it_knows(pool: PgPool) {
    let app = app(pool.clone());
    app.clock.set("2026-12-05T06:00:00Z".parse().expect("now"));
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);

    let page = baker.get(&batch).await;
    page.shows(&english("batch-water-title"));
    page.shows(&format!(
        "<form method=\"get\" action=\"{batch}#watertemperatuur\" hx-get=\"{batch}\""
    ));
    page.shows("name=\"water_target\" value=\"25\"");
    page.shows("name=\"water_room\" value=\"\"");
    page.shows("name=\"water_friction\" value=\"0\"");
    page.shows("inputmode=\"decimal\" autocomplete=\"off\" id=\"water_room\"");
    page.lacks("name=\"water_preferment\"");
    page.shows(&english("batch-water-room-needed"));
    page.lacks(&english("batch-water-use"));

    kitchen_note(&pool, &app.clock, 195).await;
    let page = baker.get(&batch).await;
    page.shows("name=\"water_room\" value=\"19.5\"");
    page.shows("name=\"water_flour\" value=\"\"");
    // 3 × 25 − (19.5 + 19.5 + 0) = 36
    page.shows(&water_result("36"));
    page.shows(&english_with(
        "batch-water-how",
        &[
            ("factor", "3"),
            ("target", "25"),
            ("parts", "19.5 + 19.5 + 0"),
            ("water", "36"),
        ],
    ));
    assert_eq!(record_of(&pool, id).await.room_temp, None, "nothing saved");
    let cleared = baker
        .get(&format!(
            "{batch}?water_target=25&water_room=&water_flour=&water_friction=0"
        ))
        .await;
    cleared.shows("name=\"water_room\" value=\"\"");
    cleared.shows(&english("batch-water-room-needed"));
    cleared.lacks("Use water at");

    baker
        .post(&format!("{batch}/veld/room_temp"), &[("room_temp", "21")])
        .await
        .redirects_to(&format!("{batch}#bakverslag"));
    let page = baker.get(&batch).await;
    page.shows("name=\"water_room\" value=\"21\"");
    page.shows(&water_result("33"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_water_helper_works_out_what_was_typed_and_warns(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);
    let ask = |query: &str| format!("{batch}?{query}");

    // 3 × 26 − (18 + 16.5 + 4) = 39.5, shown as 40.
    let page = baker
        .get(&ask(
            "water_target=26&water_room=18&water_flour=16%2C5&water_friction=4",
        ))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("name=\"water_target\" value=\"26\"");
    page.shows("name=\"water_flour\" value=\"16,5\"");
    page.shows(&water_result("40"));
    page.shows(&english_with(
        "batch-water-how",
        &[
            ("factor", "3"),
            ("target", "26"),
            ("parts", "18 + 16.5 + 4"),
            ("water", "39.5"),
        ],
    ));
    page.shows(&english("batch-water-use"));
    page.shows(&format!(
        "<form method=\"post\" action=\"{batch}/veld/water_temp\" hx-post=\"{batch}/veld/water_temp\" hx-target=\"#veld-water_temp\""
    ));
    page.shows("<input type=\"hidden\" name=\"water_temp\" value=\"40\">");
    page.lacks(&english("batch-water-ice"));

    // 3 × 20 − (31 + 31) = −2: ice, and nothing to use.
    let page = baker
        .get(&ask("water_target=20&water_room=31&water_flour=31"))
        .await;
    page.shows(&water_result("-2"));
    page.shows(&english("batch-water-ice"));
    page.lacks(&english("batch-water-use"));

    // 3 × 30 − (5 + 5) = 80: too hot.
    let page = baker.get(&ask("water_target=30&water_room=5")).await;
    page.shows(&water_result("80"));
    page.shows(&english("batch-water-too-hot"));
    page.lacks(&english("batch-water-use"));

    let page = baker
        .get(&ask("water_target=40&water_room=20&water_friction=31"))
        .await;
    page.shows(&english("batch-water-error-target"));
    page.shows(&english("batch-water-error-friction"));
    page.shows(&english_with(
        "batch-water-field-error",
        &[
            ("field", &english("batch-water-target")),
            ("error", &english("batch-water-error-target")),
        ],
    ));
    page.shows(&english_with(
        "batch-water-field-error",
        &[
            ("field", &english("batch-water-friction")),
            ("error", &english("batch-water-error-friction")),
        ],
    ));
    page.shows("hx-sync=\"this:replace\" hx-target=\"#water-inhoud\" hx-select=\"#water-inhoud\"");
    page.lacks("Use water at");
    let page = baker.get(&ask("water_room=warm")).await;
    page.shows(&english("batch-record-error-temp"));
    page.lacks("Use water at");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_dough_with_a_starter_counts_it_three_times_the_target(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let mut conn = pool.acquire().await.expect("conn");
    let desem = ingredients::create(
        &mut conn,
        &IngredientInput {
            name: "Desem".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: Some(Pct::from_thousandths(100_000)),
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        },
    )
    .await
    .expect("starter")
    .id;
    drop(conn);
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);
    baker
        .post(
            &format!("{batch}/lines"),
            &[("ingredient", &desem.get().to_string()), ("add_pct", "20")],
        )
        .await
        .redirects_to(&format!("{batch}?opgeslagen=1"));
    let page = baker.get(&format!("{batch}?water_room=20")).await;
    page.shows("name=\"water_preferment\" value=\"\"");
    page.shows(&english("batch-water-same-as-room"));
    // 4 × 25 − (20 + 20 + 20 + 0) = 40
    page.shows(&water_result("40"));
    // 4 × 26 − (18 + 16 + 20 + 0) = 50
    let page = baker
        .get(&format!(
            "{batch}?water_target=26&water_room=18&water_flour=16&water_preferment=20"
        ))
        .await;
    page.shows(&water_result("50"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14a_batches_show_recipe_temperatures_separately_from_the_oven_note(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let batch = batch_path(b.day, id);
    let recipe = format!("/staff/recipes/{}", recipe_of(&pool, b.bread).await);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let heading = english("batch-recipe-oven");
    baker.get(&batch).await.lacks(&heading);
    let saved = baker
        .post_htmx(
            &format!("{batch}/veld/oven"),
            &[("oven", "Steam at 235 °C")],
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK);
    for (field, value, preheat, bake) in [
        ("bake_temp", "220", "220", "220"),
        ("preheat_temp", "250", "250", "220"),
        ("bake_temp", "", "250", "250"),
    ] {
        baker
            .post(&format!("{recipe}/veld/{field}"), &[(field, value)])
            .await
            .redirects_to(&recipe);
        let page = baker.get(&batch).await;
        page.shows(&heading);
        page.shows(&english_with(
            "batch-recipe-oven-temperatures",
            &[("preheat", preheat), ("bake", bake)],
        ));
        page.shows(r#"name="oven" value="Steam at 235 °C""#);
    }
    baker
        .post(
            &format!("{recipe}/veld/preheat_temp"),
            &[("preheat_temp", "")],
        )
        .await
        .redirects_to(&recipe);
    baker.get(&batch).await.lacks(&heading);
    assert_eq!(record_of(&pool, id).await.oven, "Steam at 235 °C");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_target_and_friction_come_from_settings_and_a_recipe_may_aim_elsewhere(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let batch = batch_path(b.day, id);

    let settings = owner.get("/staff/settings").await;
    settings.shows(&english("settings-dough-temp-title"));
    settings.shows("Desired dough temperature (DDT");
    settings.shows("<form class=\"autosave\" id=\"veld-dough_target\"");
    settings.shows("name=\"dough_target\" value=\"25\"");
    settings.shows("name=\"mixing_friction\" value=\"0\"");
    for (field, value) in [("dough_target", "24"), ("mixing_friction", "3")] {
        let refused = baker
            .post(&format!("/staff/settings/veld/{field}"), &[(field, value)])
            .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{field}");
        let refused = owner
            .post_raw(&format!("/staff/settings/veld/{field}"), &[(field, value)])
            .await;
        assert_eq!(
            refused.status,
            StatusCode::FORBIDDEN,
            "{field} needs the token"
        );
    }
    for (field, wrong, error) in [
        ("dough_target", "14", "settings-dough-target-error"),
        ("dough_target", "", "settings-dough-target-error"),
        ("mixing_friction", "-1", "settings-friction-error"),
        ("mixing_friction", "30.5", "settings-friction-error"),
    ] {
        let refused = owner
            .post(&format!("/staff/settings/veld/{field}"), &[(field, wrong)])
            .await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{wrong:?}"
        );
        refused.shows(&english(error));
    }
    for (field, value) in [("dough_target", "24"), ("mixing_friction", "3")] {
        owner
            .post(&format!("/staff/settings/veld/{field}"), &[(field, value)])
            .await
            .redirects_to("/staff/settings");
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        catalog::company::dough_target(&mut conn)
            .await
            .expect("target")
            .tenths(),
        240
    );
    drop(conn);
    let page = baker.get(&format!("{batch}?water_room=20")).await;
    page.shows("Desired dough temperature (DDT");
    page.shows("name=\"water_target\" value=\"24\"");
    page.shows("name=\"water_friction\" value=\"3\"");
    // 3 × 24 − (20 + 20 + 3) = 29
    page.shows(&water_result("29"));

    let recipe_path = format!("/staff/recipes/{}", recipe_of(&pool, b.bread).await);
    let recipe = baker.get(&recipe_path).await;
    recipe.shows("Desired dough temperature (DDT");
    recipe.shows("name=\"dough_target\" value=\"\"");
    recipe.shows(&english("recipe-dough-target-hint"));
    let refused = baker
        .post(
            &format!("{recipe_path}/veld/dough_target"),
            &[("dough_target", "36")],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("recipe-dough-target-error"));
    baker
        .post(
            &format!("{recipe_path}/veld/dough_target"),
            &[("dough_target", "26,5")],
        )
        .await
        .redirects_to(&recipe_path);
    baker
        .get(&recipe_path)
        .await
        .shows("name=\"dough_target\" value=\"26.5\"");
    let page = baker.get(&format!("{batch}?water_room=20")).await;
    page.shows("name=\"water_target\" value=\"26.5\"");
    // 3 × 26.5 − (20 + 20 + 3) = 36.5, shown as 37
    page.shows(&water_result("37"));
    baker
        .post(
            &format!("{recipe_path}/veld/dough_target"),
            &[("dough_target", "")],
        )
        .await
        .redirects_to(&recipe_path);
    let page = baker.get(&batch).await;
    page.shows("name=\"water_target\" value=\"24\"");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn use_this_saves_the_water_temperature_in_the_bake_record(pool: PgPool) {
    let app = app(pool.clone());
    let b = bakery(&pool, &app.clock).await;
    let id = manual_batch(&pool, &b, &app.clock).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let batch = batch_path(b.day, id);
    let helper = format!("{batch}?water_room=18&water_flour=16");
    assert_eq!(counter.get(&helper).await.status, StatusCode::FORBIDDEN);
    baker
        .get(&helper)
        .await
        .shows("<input type=\"hidden\" name=\"water_temp\" value=\"41\">");
    let use_it = format!("{batch}/veld/water_temp");
    let refused = baker.post_raw(&use_it, &[("water_temp", "41")]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "needs the token");
    let refused = counter.post(&use_it, &[("water_temp", "41")]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(record_of(&pool, id).await.water_temp, None);
    let swapped = baker.post_htmx(&use_it, &[("water_temp", "41")]).await;
    assert_eq!(swapped.status, StatusCode::OK);
    swapped.shows("id=\"veld-water_temp\"");
    swapped.shows("name=\"water_temp\" value=\"41.0\"");
    assert_eq!(record_of(&pool, id).await.water_temp, Some(410));
}
