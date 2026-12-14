//! The back-office screens for ingredients and recipe versions (F14).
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
use db::PgPool;
use domain::{Allergen, Clock, IngredientId, RecipeId, RecipeVersionId};
use i18n::{FluentArgs, Translator};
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
        .replace("&#60;", "<")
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
        let seen = self.seen(path, fields).await;
        let mut all: Vec<(&str, &str)> = vec![("_csrf", &self.token)];
        all.extend(seen.iter().map(|s| ("seen", s.as_str())));
        all.extend_from_slice(fields);
        self.post_raw(path, &all).await
    }

    /// For a line change without a `seen` field: the stamp of the lines as stored now, as an
    /// up-to-date page sends it.
    async fn seen(&self, path: &str, fields: &[(&str, &str)]) -> Option<String> {
        if !path.contains("/lines") || fields.iter().any(|(k, _)| *k == "seen") {
            return None;
        }
        let mut parts = path.split('/').skip_while(|p| *p != "versions");
        let version: i64 = parts.nth(1)?.parse().ok()?;
        let mut conn = self.app.pool.acquire().await.expect("conn");
        let lines = store::lines(&mut conn, RecipeVersionId::new(version))
            .await
            .expect("lines");
        Some(store::stamp(&lines))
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

struct Kitchen {
    flour: IngredientId,
    water: IngredientId,
    salt: IngredientId,
    levain: RecipeId,
    levain_v1: RecipeVersionId,
    dough: RecipeId,
    dough_v1: RecipeVersionId,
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

async fn recipe(pool: &PgPool, name: &str, kind: RecipeKind) -> (RecipeId, RecipeVersionId) {
    let mut conn = pool.acquire().await.expect("conn");
    let (recipe, version) = store::create(
        &mut conn,
        &RecipeInput {
            name: name.to_owned(),
            kind,
        },
    )
    .await
    .expect("recipe");
    (recipe.id, version.id)
}

/// A 1:1 levain and an empty dough recipe.
async fn kitchen(pool: &PgPool) -> Kitchen {
    let flour = ingredient(pool, "Tarwebloem", IngredientRole::Flour).await;
    let water = ingredient(pool, "Water", IngredientRole::Water).await;
    let salt = ingredient(pool, "Zeezout", IngredientRole::Other).await;
    let (levain, levain_v1) = recipe(pool, "Desem", RecipeKind::Preferment).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        levain_v1,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: Pct::HUNDRED,
                    part: LinePart::Ingredient(flour),
                },
                LineInput {
                    pct: Pct::HUNDRED,
                    part: LinePart::Ingredient(water),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("levain");
    let (dough, dough_v1) = recipe(pool, "Desembrood", RecipeKind::Dough).await;
    Kitchen {
        flour,
        water,
        salt,
        levain,
        levain_v1,
        dough,
        dough_v1,
    }
}

fn version_path(recipe: RecipeId, version: RecipeVersionId) -> String {
    format!("/staff/recipes/{}/versions/{}", recipe.get(), version.get())
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn counter_staff_cannot_see_or_change_recipes(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let version = version_path(k.dough, k.dough_v1);
    for path in [
        "/staff/ingredients".to_owned(),
        "/staff/ingredients/new".to_owned(),
        format!("/staff/ingredients/{}", k.flour.get()),
        "/staff/recipes".to_owned(),
        "/staff/recipes/new".to_owned(),
        format!("/staff/recipes/{}", k.dough.get()),
        version.clone(),
        format!("{version}/edit"),
    ] {
        let reply = counter.get(&path).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
        reply.shows(&dough_forbidden());
    }
    for path in [
        "/staff/ingredients/new".to_owned(),
        format!("/staff/ingredients/{}/veld/name", k.flour.get()),
        format!("/staff/ingredients/{}/verwijderen", k.flour.get()),
        "/staff/recipes/new".to_owned(),
        recipe_field(k.dough, "name"),
        recipe_field(k.dough, "lead_time"),
        format!("/staff/recipes/{}/verwijderen", k.dough.get()),
        format!("/staff/recipes/{}/versions", k.dough.get()),
        format!("/staff/recipes/{}/products", k.dough.get()),
        format!("/staff/recipes/{}/products/1/remove", k.dough.get()),
        format!("{version}/freeze"),
        format!("{version}/current"),
    ] {
        let reply = counter.post(&path, &[("name", "X")]).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        store::version(&mut conn, k.dough, k.dough_v1)
            .await
            .expect("version")
            .frozen_at
            .is_none()
    );
}

fn dough_forbidden() -> String {
    english("staff-forbidden-text")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn changes_need_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    for path in [
        "/staff/ingredients/new".to_owned(),
        "/staff/recipes/new".to_owned(),
        format!("/staff/ingredients/{}/veld/name", k.flour.get()),
        format!("/staff/ingredients/{}/verwijderen", k.flour.get()),
        recipe_field(k.dough, "name"),
        recipe_field(k.dough, "lead_time"),
        format!("/staff/recipes/{}/verwijderen", k.levain.get()),
        format!("/staff/recipes/{}/versions", k.dough.get()),
        format!("/staff/recipes/{}/products", k.dough.get()),
        format!("/staff/recipes/{}/products/1/remove", k.dough.get()),
        format!("{version}/freeze"),
        format!("{version}/current"),
    ] {
        let reply = baker
            .post_raw(&path, &[("name", "Rogge"), ("kind", "dough")])
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{path}");
    }
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(store::list(&mut conn).await.expect("list").len(), 2);
    assert!(
        store::version(&mut conn, k.dough, k.dough_v1)
            .await
            .expect("version")
            .frozen_at
            .is_none()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_adds_and_edits_an_ingredient(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    assert_eq!(baker.get("/staff/ingredients").await.status, StatusCode::OK);
    baker
        .get("/staff/ingredients")
        .await
        .shows(&english("ingredients-empty-title"));

    let missing = baker.post("/staff/ingredients/new", &[("name", "")]).await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
    missing.shows(&english("ingredient-error-name"));
    missing.shows(&english("ingredient-error-role"));

    let created = baker
        .post(
            "/staff/ingredients/new",
            &[
                ("name", "Speltbloem"),
                ("label_name", "SPELTbloem"),
                ("role", "flour"),
                ("supplier", "Molen De Hoop"),
                ("allergen_cereals_containing_gluten", "ja"),
            ],
        )
        .await;
    let path = opened_path(&created);
    let page = baker.get(&path).await;
    page.shows("SPELTbloem");
    page.shows("Molen De Hoop");

    let list = baker.get("/staff/ingredients").await;
    list.shows("Speltbloem");
    list.shows(&english("ingredient-role-flour"));
    list.shows(&english("allergen-cereals_containing_gluten"));

    let duplicate = baker
        .post(
            "/staff/ingredients/new",
            &[("name", "speltbloem"), ("role", "flour")],
        )
        .await;
    assert_eq!(duplicate.status, StatusCode::UNPROCESSABLE_ENTITY);
    duplicate.shows(&english("ingredient-error-duplicate"));

    baker
        .post(&format!("{path}/veld/name"), &[("name", "Speltbloem grof")])
        .await
        .redirects_to(&path);
    baker
        .post(&format!("{path}/veld/allergens"), &[])
        .await
        .redirects_to(&path);
    let list = baker.get("/staff/ingredients").await;
    list.shows("Speltbloem grof");
    list.shows(&english("ingredient-allergens-none"));
    assert_eq!(
        baker.get("/staff/ingredients/999").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        baker
            .post("/staff/ingredients/999/veld/name", &[("name", "X")])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_writes_a_recipe_with_levain_and_scales_it(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);

    let choices = baker.htmx_get(&format!("{version}/search?q=Desem")).await;
    assert_eq!(choices.status, StatusCode::OK);
    choices.shows(&english_with(
        "recipe-sub-option-draft",
        &[("name", "Desem"), ("n", "1")],
    ));
    choices.lacks(&english_with(
        "recipe-sub-option-draft",
        &[("name", "Desembrood"), ("n", "1")],
    ));

    let flour = format!("i{}", k.flour.get());
    let water = format!("i{}", k.water.get());
    let salt = format!("i{}", k.salt.get());
    let levain = format!("v{}", k.levain_v1.get());
    for (part, pct) in [
        (&flour, "90"),
        (&water, "65"),
        (&salt, "2"),
        (&levain, "20"),
    ] {
        let added = baker
            .post(
                &format!("{version}/lines"),
                &[("part", part), ("pct", pct), ("gewicht", "1000")],
            )
            .await;
        assert_eq!(added.status, StatusCode::SEE_OTHER, "{}", added.text);
    }
    let draft = k.dough_v1.get().to_string();
    for (field, value) in [("lead_time", "36"), ("notes", "Desem om 20:00 aanzetten")] {
        baker
            .post(
                &recipe_field(k.dough, field),
                &[
                    ("versie", draft.as_str()),
                    ("gewicht", "1500"),
                    (field, value),
                ],
            )
            .await
            .redirects_to(&format!("{version}/edit?gewicht=1500"));
    }

    let page = baker.get(&format!("{version}?gewicht=1870&open=3")).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english_with("recipe-lines-caption", &[("grams", "1,870")]));
    page.shows(&english_with(
        "recipe-sub-option",
        &[("name", "Desem"), ("n", "1")],
    ));
    for grams in ["1,000", "650", "200", "100", "1,100", "750", "1,870"] {
        page.shows(&format!("<td class=\"recipe-grams\">{grams}</td>"));
    }
    page.shows("68.2%");
    page.shows(&english_with("recipe-lead-time-value", &[("hours", "36")]));
    page.shows("Desem om 20:00 aanzetten");
    page.shows(&english("recipe-draft-info"));
    // The first flour line is the main dough: 100%, whatever was typed.
    page.lacks(&english_with("recipe-main-flour-off", &[("pct", "90%")]));
    page.shows("<td class=\"recipe-pct\">100%</td>");
    page.shows("<td class=\"recipe-pct\">110%</td>");

    baker
        .post(&format!("{version}/freeze"), &[])
        .await
        .redirects_to(&format!("{version}?opgeslagen=1"));
    let frozen = baker.get(&version).await;
    frozen.shows(&english_with(
        "recipe-frozen-info",
        &[("date", "1 Dec 2026")],
    ));
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        store::version(&mut conn, k.levain, k.levain_v1)
            .await
            .expect("levain")
            .is_frozen(),
        "the levain inside froze too"
    );

    baker
        .post(&format!("/staff/recipes/{}/versions", k.dough.get()), &[])
        .await;
    let versions = store::versions(&mut conn, k.dough).await.expect("versions");
    assert_eq!(versions.len(), 2);
    let v2 = version_path(k.dough, versions[0].id);
    baker
        .post(
            &format!("{v2}/lines/1"),
            &[("part", &water), ("pct", "74"), ("gewicht", "1870")],
        )
        .await
        .redirects_to(&format!("{v2}/edit?gewicht=1960&opgeslagen=1"));
    assert_eq!(
        store::lines(&mut conn, k.dough_v1).await.expect("v1")[1].pct,
        Pct::from_thousandths(65_000)
    );

    baker
        .post(&format!("{v2}/current"), &[])
        .await
        .redirects_to(&format!("{v2}?opgeslagen=1"));
    let list = baker.get("/staff/recipes").await;
    list.shows(&english_with("recipe-version-number", &[("n", "2")]));

    let recipe_page = baker
        .get(&format!("/staff/recipes/{}", k.dough.get()))
        .await;
    recipe_page.shows(&english("recipe-draft"));
    recipe_page.shows(&english_with("recipe-frozen-on", &[("date", "1 Dec 2026")]));
    let more = baker
        .post(&format!("/staff/recipes/{}/versions", k.dough.get()), &[])
        .await;
    more.redirects_to(&format!("{v2}/edit?opgeslagen=1"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_editor_explains_what_is_wrong(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let flour = format!("i{}", k.flour.get());
    let version = version_path(k.dough, k.dough_v1);

    let nothing = baker
        .post(&format!("{version}/lines"), &[("pct", "5")])
        .await;
    assert_eq!(nothing.status, StatusCode::UNPROCESSABLE_ENTITY);
    nothing.shows(&english("recipe-add-error-choose"));
    let negative = baker
        .post(
            &format!("{version}/lines"),
            &[("part", &flour), ("pct", "-2")],
        )
        .await;
    assert_eq!(negative.status, StatusCode::UNPROCESSABLE_ENTITY);
    negative.shows(&english("recipe-line-error-pct"));
    negative.shows("value=\"-2\"");
    let first_by_grams = baker
        .post(
            &format!("{version}/lines"),
            &[("part", &flour), ("gram", "500")],
        )
        .await;
    first_by_grams.shows(&english("recipe-add-error-first-pct"));
    let unknown = baker
        .post(
            &format!("{version}/lines"),
            &[("part", "i999"), ("pct", "5")],
        )
        .await;
    unknown.shows(&english("recipe-error-line-gone"));

    let levain_path = version_path(k.levain, k.levain_v1);
    baker
        .post(
            &format!("{version}/lines"),
            &[("part", &format!("v{}", k.levain_v1.get())), ("pct", "20")],
        )
        .await;
    let looped = baker
        .post(
            &format!("{levain_path}/lines"),
            &[("part", &format!("v{}", k.dough_v1.get())), ("pct", "10")],
        )
        .await;
    assert_eq!(looped.status, StatusCode::UNPROCESSABLE_ENTITY);
    looped.shows(&english("recipe-error-nesting"));

    baker.get(&levain_path).await.shows("100%");
    assert_eq!(
        baker.get(&version_path(k.levain, k.dough_v1)).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        baker
            .post(
                &format!("{}/lines", version_path(k.levain, k.dough_v1)),
                &[("pct", "1")]
            )
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        baker.get("/staff/recipes/abc").await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn baker_creates_a_recipe_and_links_a_product(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    baker
        .get("/staff/recipes")
        .await
        .shows(&english("recipes-empty-title"));
    let missing = baker
        .post("/staff/recipes/new", &[("name", ""), ("kind", "x")])
        .await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
    missing.shows(&english("recipe-error-name"));
    missing.shows(&english("recipe-error-kind"));

    let created = baker
        .post(
            "/staff/recipes/new",
            &[("name", "Rogge"), ("kind", "dough")],
        )
        .await;
    let path = opened_path(&created);
    let page = baker.get(&path).await;
    page.shows(&english_with("recipe-version-number", &[("n", "1")]));
    page.shows(&english("recipe-products-none"));

    let duplicate = baker
        .post(
            "/staff/recipes/new",
            &[("name", "rogge"), ("kind", "dough")],
        )
        .await;
    assert_eq!(duplicate.status, StatusCode::UNPROCESSABLE_ENTITY);
    duplicate.shows(&english("recipe-error-duplicate"));

    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            allergens_approved_by, allergens_approved_at)
        VALUES ('Roggebrood', 550, 9, 800, 900, (SELECT id FROM staff_user LIMIT 1), now())
        RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("product");
    baker
        .post(
            &format!("{path}/products"),
            &[("product_id", &product.to_string())],
        )
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    baker.get("/staff/recipes").await.shows("Roggebrood");
    baker
        .get(&format!("/staff/products/{product}"))
        .await
        .shows(&english("product-approval-cleared-recipe"));
    baker
        .post(&format!("{path}/products/{product}/remove"), &[])
        .await
        .redirects_to(&format!("{path}?opgeslagen=1"));
    baker
        .get(&path)
        .await
        .shows(&english("recipe-products-none"));
    assert_eq!(
        baker
            .post(&format!("{path}/products"), &[("product_id", "999")])
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let field = format!("{path}/veld/name");
    baker
        .post(&field, &[("name", "Roggebrood recept")])
        .await
        .redirects_to(&path);
    baker.get("/staff/recipes").await.shows("Roggebrood recept");
    let blank = baker.post(&field, &[("name", "")]).await;
    assert_eq!(blank.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_frozen_version_keeps_its_ingredient_roles_and_sub_recipe_kinds(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        k.dough_v1,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: Pct::HUNDRED,
                    part: LinePart::Ingredient(k.flour),
                },
                LineInput {
                    pct: Pct::from_thousandths(20_000),
                    part: LinePart::Sub(k.levain_v1),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("dough");
    store::freeze(&mut conn, k.dough, k.dough_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let water = format!("/staff/ingredients/{}", k.water.get());
    let role = baker
        .post(&format!("{water}/veld/role"), &[("role", "other")])
        .await;
    assert_eq!(
        role.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        role.text
    );
    role.shows(&english("ingredient-error-role-frozen"));
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        ingredients::get(&mut conn, k.water)
            .await
            .expect("water")
            .role,
        IngredientRole::Water
    );
    baker
        .post(&format!("{water}/veld/name"), &[("name", "Kraanwater")])
        .await
        .redirects_to(&water);

    let levain = format!("/staff/recipes/{}", k.levain.get());
    let kind = baker
        .post(&format!("{levain}/veld/kind"), &[("kind", "dough")])
        .await;
    assert_eq!(
        kind.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        kind.text
    );
    kind.shows(&english("recipe-error-kind-frozen"));
    baker
        .post(&format!("{levain}/veld/name"), &[("name", "Desem 1:1")])
        .await
        .redirects_to(&levain);

    let no_product = baker
        .post(&format!("{levain}/products"), &[("product_id", "")])
        .await;
    no_product.redirects_to(&levain);

    let refused = baker
        .htmx_post(&format!("{levain}/veld/kind"), &[("kind", "soaker")])
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english("recipe-error-kind-frozen"));
    refused.shows("<option value=\"soaker\" selected>");
    refused.shows("id=\"toast-veld-kind\" role=\"alert\"");
    let saved = baker
        .htmx_post(&format!("{levain}/veld/name"), &[("name", "Desem")])
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows("<h1 id=\"detail-titel\">Desem</h1>");
    let mut conn = pool.acquire().await.expect("conn");
    let stored = store::get(&mut conn, k.levain).await.expect("levain");
    assert_eq!(
        (stored.name.as_str(), stored.kind),
        ("Desem", RecipeKind::Preferment)
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_holds_at_most_sixty_lines(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        k.dough_v1,
        &DraftInput {
            lines: vec![line(LinePart::Ingredient(k.flour), 1_000); store::MAX_LINES],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("full");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let reply = baker
        .post(
            &format!("{}/lines", version_path(k.dough, k.dough_v1)),
            &[("part", &format!("i{}", k.salt.get())), ("pct", "1")],
        )
        .await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    reply.shows(&english("recipe-error-lines"));
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await.len(),
        store::MAX_LINES
    );
}

impl Client<'_> {
    async fn htmx_get(&self, path: &str) -> Reply {
        self.send(
            Request::get(path)
                .header(COOKIE, &self.cookie)
                .header("hx-request", "true")
                .body(Body::empty())
                .expect("request"),
        )
        .await
    }

    async fn htmx_post(&self, path: &str, fields: &[(&str, &str)]) -> Reply {
        let seen = self.seen(path, fields).await;
        let mut all: Vec<(&str, &str)> = vec![("_csrf", &self.token)];
        all.extend(seen.iter().map(|s| ("seen", s.as_str())));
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

impl Reply {
    fn replace_url(&self) -> &str {
        self.headers
            .get("hx-replace-url")
            .map(|v| v.to_str().expect("ascii"))
            .unwrap_or_default()
    }
}

/// The dough of `kitchen` as flour 90%, water 65%, salt 2% and levain 20% (1:1), so all
/// flour is 100% and a dough of 1770 g has 1000 g flour.
async fn desembrood(pool: &PgPool, k: &Kitchen) {
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        k.dough_v1,
        &DraftInput {
            lines: vec![
                LineInput {
                    pct: Pct::from_thousandths(90_000),
                    part: LinePart::Ingredient(k.flour),
                },
                LineInput {
                    pct: Pct::from_thousandths(65_000),
                    part: LinePart::Ingredient(k.water),
                },
                LineInput {
                    pct: Pct::from_thousandths(2_000),
                    part: LinePart::Ingredient(k.salt),
                },
                LineInput {
                    pct: Pct::from_thousandths(20_000),
                    part: LinePart::Sub(k.levain_v1),
                },
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("dough");
}

async fn stored_lines(pool: &PgPool, version: RecipeVersionId) -> Vec<LineInput> {
    let mut conn = pool.acquire().await.expect("conn");
    store::lines(&mut conn, version).await.expect("lines")
}

fn line(part: LinePart, thousandths: u32) -> LineInput {
    LineInput {
        pct: Pct::from_thousandths(thousandths),
        part,
    }
}

/// A grams cell of the recipe table, as an input or as text.
fn grams_input(id: &str, value: &str) -> String {
    format!("id=\"{id}\" name=\"gram\" value=\"{value}\"")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_recipe_table_scales_live_without_saving(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            recipe_id)
        VALUES ('Desembrood', 550, 9, 800, 885, $1) RETURNING id",
    )
    .bind(k.dough.get())
    .fetch_one(&pool)
    .await
    .expect("product");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);

    let page = baker.htmx_get(&format!("{version}?gewicht=1770")).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("<td class=\"recipe-grams\">900</td>");
    page.shows("<td class=\"recipe-grams\">650</td>");
    page.shows("<td class=\"recipe-grams\">200</td>");
    page.shows("<td class=\"recipe-grams\">1,770</td>");
    page.shows(&english("recipe-hydration"));
    page.shows("75%");
    page.lacks("name=\"gram\"");

    let pieces = baker
        .htmx_get(&format!("{version}?stuks=4&product={product}&open=3"))
        .await;
    pieces.shows("<td class=\"recipe-grams\">3,540</td>");
    pieces.shows("<td class=\"recipe-grams\">400</td>");
    pieces.shows("Tarwebloem");
    pieces.shows("value=\"3\" checked");
    pieces.shows("<div id=\"receptuur-regels\" data-grams=\"3540\">");
    pieces.shows("hx-select-oob=\"#schaal-gewicht\"");
    pieces.shows("<div class=\"recipe-scale-part\" id=\"schaal-gewicht\">");
    pieces.shows("id=\"gewicht\" name=\"gewicht\" value=\"3540\"");
    page.shows("hx-select-oob=\"#schaal-stuks\"");
    page.shows("<div class=\"recipe-scale-part\" id=\"schaal-stuks\">");

    let wrong = baker.get(&format!("{version}?gewicht=veel")).await;
    wrong.shows(&english("recipe-weight-error"));
    let wrong = baker.get(&format!("{version}?stuks=veel")).await;
    wrong.shows(&english("recipe-pieces-error"));

    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 4);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_draft_line_is_edited_by_percent_or_by_grams(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let water = format!("i{}", k.water.get());
    let salt = format!("i{}", k.salt.get());

    let edit = baker.get(&format!("{version}/edit?gewicht=1770")).await;
    assert_eq!(edit.status, StatusCode::OK);
    edit.shows(&grams_input("gram-2", "20"));
    edit.shows("id=\"pct-2\" name=\"pct\" value=\"2\"");
    assert_eq!(
        edit.text.matches(&format!("id=\"{}\"", "add-part")).count(),
        0,
        "no fixed blank rows"
    );
    assert_eq!(edit.text.matches("id=\"add-q\"").count(), 1);

    let by_pct = baker
        .htmx_post(
            &format!("{version}/lines/1"),
            &[("part", &water), ("pct", "70"), ("gewicht", "1770")],
        )
        .await;
    assert_eq!(by_pct.status, StatusCode::OK, "{}", by_pct.text);
    by_pct.shows(&grams_input("gram-1", "700"));
    by_pct.shows(&grams_input("gram-0", "900"));
    by_pct.shows("<td class=\"recipe-grams\">1,820</td>");
    assert_eq!(by_pct.replace_url(), format!("{version}/edit?gewicht=1820"));
    by_pct.shows(&format!(
        "href=\"/staff/recipes?opgeslagen={}\"",
        k.dough.get()
    ));
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await[1].pct.thousandths(),
        70_000
    );

    let by_grams = baker
        .htmx_post(
            &format!("{version}/lines/2"),
            &[("part", &salt), ("gram", "22"), ("gewicht", "1820")],
        )
        .await;
    assert_eq!(by_grams.status, StatusCode::OK, "{}", by_grams.text);
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await[2].pct.thousandths(),
        2_200
    );
    by_grams.shows(&grams_input("gram-2", "22"));
    by_grams.shows(&grams_input("gram-0", "900"));
    assert_eq!(
        by_grams.replace_url(),
        format!("{version}/edit?gewicht=1822")
    );

    let plain = baker
        .post(
            &format!("{version}/lines/2"),
            &[("part", &salt), ("pct", "2"), ("gewicht", "1822")],
        )
        .await;
    plain.redirects_to(&format!("{version}/edit?gewicht=1820&opgeslagen=1"));

    for (field, value, error) in [
        ("pct", "0", "recipe-line-error-pct"),
        ("pct", "abc", "recipe-line-error-pct"),
        ("gram", "0", "recipe-line-error-grams"),
        ("gram", "-3", "recipe-line-error-grams"),
        ("gram", "", "recipe-line-error-grams"),
    ] {
        let refused = baker
            .htmx_post(
                &format!("{version}/lines/2"),
                &[("part", &salt), (field, value), ("gewicht", "1820")],
            )
            .await;
        assert_eq!(refused.status, StatusCode::OK);
        refused.shows(&english(error));
    }
    let stale = baker
        .htmx_post(
            &format!("{version}/lines/1"),
            &[("part", &salt), ("pct", "3"), ("gewicht", "1820")],
        )
        .await;
    stale.shows(&english("recipe-error-line-gone"));
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await[2].pct.thousandths(),
        2_000
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn lines_are_added_from_the_list_or_as_a_new_ingredient_and_removed(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let salt = format!("i{}", k.salt.get());

    let found = baker.htmx_get(&format!("{version}/search?q=zout")).await;
    assert_eq!(found.status, StatusCode::OK);
    found.shows(&format!("name=\"part\" value=\"{salt}\""));
    found.shows(&english_with("recipe-add-new", &[("name", "zout")]));
    let levain = baker.htmx_get(&format!("{version}/search?q=des")).await;
    levain.shows(&format!("value=\"v{}\"", k.levain_v1.get()));
    levain.lacks(&format!("value=\"v{}\"", k.dough_v1.get()));
    let exact = baker.htmx_get(&format!("{version}/search?q=Zeezout")).await;
    exact.lacks(&english_with("recipe-add-new", &[("name", "Zeezout")]));

    let added = baker
        .htmx_post(
            &format!("{version}/lines"),
            &[
                ("gewicht", "1770"),
                ("q", "zee"),
                ("part", &salt),
                ("pct", "1"),
            ],
        )
        .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    added.shows(&grams_input("gram-4", "10"));
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await[4],
        line(LinePart::Ingredient(k.salt), 1_000)
    );

    let typed = baker
        .post(
            &format!("{version}/lines"),
            &[("gewicht", "1780"), ("q", "zeezout"), ("gram", "20")],
        )
        .await;
    typed.redirects_to(&format!("{version}/edit?gewicht=1800&opgeslagen=1"));
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await[5].pct.thousandths(),
        2_000
    );

    let unknown = baker
        .htmx_post(
            &format!("{version}/lines"),
            &[("gewicht", "1800"), ("q", "Spelt"), ("pct", "5")],
        )
        .await;
    unknown.shows(&english("recipe-add-error-choose"));
    let no_role = baker
        .htmx_post(
            &format!("{version}/lines"),
            &[
                ("gewicht", "1800"),
                ("q", "Spelt"),
                ("pct", "5"),
                ("new", "1"),
            ],
        )
        .await;
    no_role.shows(&english("ingredient-error-role"));
    no_role.shows("value=\"Spelt\"");
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(ingredients::list(&mut conn).await.expect("list").len(), 3);

    let created = baker
        .htmx_post(
            &format!("{version}/lines"),
            &[
                ("gewicht", "1800"),
                ("q", "Speltbloem"),
                ("pct", "10"),
                ("new", "1"),
                ("role", "flour"),
                ("allergen_cereals_containing_gluten", "ja"),
            ],
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.text);
    created.shows("Speltbloem");
    let spelt = ingredients::list(&mut conn)
        .await
        .expect("list")
        .into_iter()
        .find(|i| i.name == "Speltbloem")
        .expect("created");
    assert_eq!(spelt.role, IngredientRole::Flour);
    assert!(
        spelt
            .allergens
            .contains(&domain::Allergen::CerealsContainingGluten)
    );
    assert_eq!(
        stored_lines(&pool, k.dough_v1).await[6],
        line(LinePart::Ingredient(spelt.id), 10_000)
    );
    let duplicate = baker
        .htmx_post(
            &format!("{version}/lines"),
            &[
                ("gewicht", "1900"),
                ("q", "speltbloem"),
                ("pct", "1"),
                ("new", "1"),
                ("role", "flour"),
            ],
        )
        .await;
    duplicate.shows(&english("ingredient-error-duplicate"));
    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 7);

    let removed = baker
        .htmx_post(
            &format!("{version}/lines/6/remove"),
            &[
                ("part", &format!("i{}", spelt.id.get())),
                ("gewicht", "1900"),
            ],
        )
        .await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.text);
    assert_eq!(
        removed.replace_url(),
        format!("{version}/edit?gewicht=1900")
    );
    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 6);
    let gone = baker
        .htmx_post(
            &format!("{version}/lines/6/remove"),
            &[
                ("part", &format!("i{}", spelt.id.get())),
                ("gewicht", "1900"),
            ],
        )
        .await;
    gone.shows(&english("recipe-error-line-gone"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn warnings_sit_on_the_line_they_are_about(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let page = baker.get(&format!("{version}?gewicht=1770")).await;
    page.shows(&english_with(
        "recipe-warning-sub-draft",
        &[("name", "Desem"), ("n", "1")],
    ));
    page.shows(&english_with("recipe-main-flour-off", &[("pct", "90%")]));
    let flour = format!("i{}", k.flour.get());
    baker
        .htmx_post(
            &format!("{version}/lines/0"),
            &[("part", &flour), ("pct", "95"), ("gewicht", "1770")],
        )
        .await
        .shows(&english("recipe-flour-only"));
    let tiny = baker.get(&format!("{version}/edit?gewicht=10")).await;
    tiny.shows(&english("recipe-warning-zero"));
    let tiny = baker.get(&format!("{version}?gewicht=1")).await;
    tiny.shows(&english("recipe-warning-under-tenth"));
    tiny.shows(&english("recipe-under-tenth"));
    let (empty, empty_v1) = recipe(&pool, "Leeg", RecipeKind::Dough).await;
    baker
        .get(&version_path(empty, empty_v1))
        .await
        .shows(&english("recipe-no-lines"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_frozen_version_is_read_only_and_opens_a_new_draft(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::freeze(&mut conn, k.dough, k.dough_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let salt = format!("i{}", k.salt.get());
    let frozen = k.dough_v1.get().to_string();

    let page = baker.get(&version).await;
    page.shows(&english("recipe-edit-new-version"));
    page.lacks("<input id=\"gram-");
    baker
        .get(&format!("{version}/edit"))
        .await
        .redirects_to(&version);
    for (path, fields) in [
        (
            format!("{version}/lines/2"),
            vec![("part", salt.as_str()), ("pct", "3")],
        ),
        (
            format!("{version}/lines"),
            vec![("part", salt.as_str()), ("pct", "3")],
        ),
        (
            format!("{version}/lines/2/remove"),
            vec![("part", salt.as_str())],
        ),
        (
            format!("{version}/lines/2/swap"),
            vec![("part", salt.as_str()), ("q", "Water")],
        ),
        (
            recipe_field(k.dough, "lead_time"),
            vec![("versie", frozen.as_str()), ("lead_time", "3")],
        ),
    ] {
        let refused = baker.post(&path, &fields).await;
        assert_eq!(refused.status, StatusCode::CONFLICT, "{path}");
        refused.shows(&english("recipe-error-frozen"));
    }
    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 4);
    let versions = store::versions(&mut conn, k.dough).await.expect("versions");
    assert_eq!(versions.len(), 1);

    let opened = baker
        .post(&format!("/staff/recipes/{}/versions", k.dough.get()), &[])
        .await;
    let draft = store::versions(&mut conn, k.dough).await.expect("versions")[0].id;
    opened.redirects_to(&format!(
        "{}/edit?opgeslagen=1",
        version_path(k.dough, draft)
    ));
    assert_eq!(stored_lines(&pool, draft).await.len(), 4);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn draft_details_save_without_touching_the_lines(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let draft = k.dough_v1.get().to_string();
    let edit = baker.get(&format!("{version}/edit")).await;
    for field in ["lead_time", "notes"] {
        edit.shows(&format!("action=\"{}\"", recipe_field(k.dough, field)));
    }
    edit.shows(&format!(
        "<input type=\"hidden\" name=\"versie\" value=\"{draft}\">"
    ));
    let lead = baker
        .htmx_post(
            &recipe_field(k.dough, "lead_time"),
            &[("versie", &draft), ("lead_time", "36")],
        )
        .await;
    assert_eq!(lead.status, StatusCode::OK, "{}", lead.text);
    lead.shows("<form class=\"autosave\" id=\"veld-lead_time\"");
    lead.shows("value=\"36\"");
    lead.lacks("role=\"alert\"");
    let notes = baker
        .htmx_post(
            &recipe_field(k.dough, "notes"),
            &[("versie", &draft), ("notes", "Desem om 20:00 aanzetten\n")],
        )
        .await;
    assert_eq!(notes.status, StatusCode::OK, "{}", notes.text);
    notes.shows(">Desem om 20:00 aanzetten\n</textarea>");
    let page = baker.get(&version).await;
    page.shows(&english_with("recipe-lead-time-value", &[("hours", "36")]));
    page.shows("Desem om 20:00 aanzetten");
    let mut conn = pool.acquire().await.expect("conn");
    let stored = store::version(&mut conn, k.dough, k.dough_v1)
        .await
        .expect("version");
    assert_eq!(stored.notes, "Desem om 20:00 aanzetten");
    assert_eq!(stored.lead_time_hours, Some(36));
    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 4);

    let wrong = baker
        .htmx_post(
            &recipe_field(k.dough, "lead_time"),
            &[("versie", &draft), ("lead_time", "200")],
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNPROCESSABLE_ENTITY);
    wrong.shows(&english("recipe-lead-time-error"));
    wrong.shows("value=\"200\"");
    wrong.shows("<div class=\"toast toast-error\" id=\"toast-veld-lead_time\" role=\"alert\">");
    let plain = baker
        .post(
            &recipe_field(k.dough, "lead_time"),
            &[("versie", &draft), ("lead_time", "200")],
        )
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("recipe-lead-time-error"));
    plain.shows("id=\"veld-notes\"");
    let stored = store::version(&mut conn, k.dough, k.dough_v1)
        .await
        .expect("version");
    assert_eq!(stored.lead_time_hours, Some(36));

    let other = k.levain_v1.get().to_string();
    for versie in [other.as_str(), "", "x", "999"] {
        let reply = baker
            .htmx_post(
                &recipe_field(k.dough, "notes"),
                &[("versie", versie), ("notes", "Elders")],
            )
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{versie}");
    }
    let levain = store::version(&mut conn, k.levain, k.levain_v1)
        .await
        .expect("levain");
    assert_eq!(levain.notes, "");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn line_edits_need_production_and_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let salt = format!("i{}", k.salt.get());
    let fields = [
        ("part", salt.as_str()),
        ("pct", "3"),
        ("q", "Rogge"),
        ("new", "1"),
        ("role", "flour"),
    ];
    let paths = [
        format!("{version}/lines"),
        format!("{version}/lines/2"),
        format!("{version}/lines/2/remove"),
        format!("{version}/lines/2/swap"),
    ];
    for path in &paths {
        assert_eq!(
            counter.post(path, &fields).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
        assert_eq!(
            baker.post_raw(path, &fields).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    assert_eq!(
        counter
            .get(&format!("{version}/search?q=zout"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let lines = stored_lines(&pool, k.dough_v1).await;
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[2].pct.thousandths(), 2_000);
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(ingredients::list(&mut conn).await.expect("list").len(), 3);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_change_from_an_out_of_date_page_is_refused(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let salt = format!("i{}", k.salt.get());
    let page = baker.get(&format!("{version}/edit?gewicht=1770")).await;
    let shown = store::stamp(&stored_lines(&pool, k.dough_v1).await);
    page.shows(&format!("name=\"seen\" value=\"{shown}\""));

    baker
        .htmx_post(
            &format!("{version}/lines/2"),
            &[
                ("part", &salt),
                ("pct", "3"),
                ("gewicht", "1770"),
                ("seen", &shown),
            ],
        )
        .await
        .shows(&grams_input("gram-2", "30"));
    let stale = baker
        .htmx_post(
            &format!("{version}/lines/2/remove"),
            &[("part", &salt), ("gewicht", "1770"), ("seen", &shown)],
        )
        .await;
    assert_eq!(stale.status, StatusCode::OK);
    stale.shows(&english("recipe-error-stale"));
    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 4);
    let plain = baker
        .post(
            &format!("{version}/lines"),
            &[("part", &salt), ("pct", "1"), ("seen", &shown)],
        )
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn search_finds_a_sub_recipe_version_by_its_number(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    let found = baker.htmx_get(&format!("{version}/search?q=desem+1")).await;
    found.shows(&format!("value=\"v{}\"", k.levain_v1.get()));
    let none = baker.htmx_get(&format!("{version}/search?q=desem+7")).await;
    none.lacks(&format!("value=\"v{}\"", k.levain_v1.get()));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_is_added_with_its_hydration_and_counts_in_the_footer(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        k.dough_v1,
        &DraftInput {
            lines: vec![
                line(LinePart::Ingredient(k.flour), 90_000),
                line(LinePart::Ingredient(k.water), 65_000),
                line(LinePart::Ingredient(k.salt), 2_000),
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("dough");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);

    let search = baker
        .htmx_get(&format!("{version}/search?q=Desem+wit"))
        .await;
    search.shows("<option value=\"starter\">");
    search.shows("name=\"hydration\"");

    let fields = |hydration: &'static str| {
        [
            ("gewicht", "1570"),
            ("q", "Desem wit"),
            ("pct", "20"),
            ("new", "1"),
            ("role", "starter"),
            ("hydration", hydration),
        ]
    };
    for wrong in ["", "501", "veel"] {
        let refused = baker
            .htmx_post(&format!("{version}/lines"), &fields(wrong))
            .await;
        refused.shows(&english("ingredient-error-hydration"));
        refused.shows("value=\"Desem wit\"");
    }
    assert_eq!(ingredients::list(&mut conn).await.expect("list").len(), 3);
    assert_eq!(stored_lines(&pool, k.dough_v1).await.len(), 3);

    let added = baker
        .htmx_post(&format!("{version}/lines"), &fields("100"))
        .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    let desem = ingredients::list(&mut conn)
        .await
        .expect("list")
        .into_iter()
        .find(|i| i.name == "Desem wit")
        .expect("created");
    assert_eq!(desem.role, IngredientRole::Starter);
    assert_eq!(desem.hydration, Some(Pct::HUNDRED));

    let page = baker.get(&format!("{version}?gewicht=1770")).await;
    page.shows("<td class=\"recipe-grams\">200</td>");
    page.shows(&english_with("recipe-starter-detail", &[("pct", "100%")]));
    page.shows("<td class=\"recipe-grams\">1,000</td>");
    page.shows("<td class=\"recipe-grams\">750</td>");
    page.shows(&english_with(
        "recipe-starter-split",
        &[("flour", "100"), ("water", "100")],
    ));
    page.shows("<td class=\"recipe-pct\">75%</td>");
    page.shows(&english_with("recipe-main-flour-off", &[("pct", "90%")]));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_hydration_is_edited_on_its_ingredient_page(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;

    let missing = baker
        .post(
            "/staff/ingredients/new",
            &[("name", "Roggedesem"), ("role", "starter")],
        )
        .await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
    missing.shows(&english("ingredient-error-hydration"));
    let fields = [
        ("name", "Roggedesem"),
        ("role", "starter"),
        ("hydration", "80"),
    ];
    assert_eq!(
        baker
            .post_raw("/staff/ingredients/new", &fields)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter.post("/staff/ingredients/new", &fields).await.status,
        StatusCode::FORBIDDEN
    );
    let created = baker.post("/staff/ingredients/new", &fields).await;
    let path = opened_path(&created);
    baker
        .get(&path)
        .await
        .shows("name=\"hydration\" value=\"80\"");
    baker
        .get("/staff/ingredients")
        .await
        .shows(&english("ingredient-role-starter"));

    let id = IngredientId::new(path.rsplit('/').next().expect("id").parse().expect("id"));
    let mut conn = pool.acquire().await.expect("conn");
    let (rye, rye_v1) = recipe(&pool, "Roggebrood", RecipeKind::Dough).await;
    store::save_draft(
        &mut conn,
        rye_v1,
        &DraftInput {
            lines: vec![
                line(LinePart::Ingredient(k.flour), 90_000),
                line(LinePart::Ingredient(id), 18_000),
            ],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("rye");
    let wetter = baker
        .post(
            &format!("{path}/veld/role"),
            &[("role", "starter"), ("hydration", "100")],
        )
        .await;
    assert_eq!(wetter.status, StatusCode::SEE_OTHER, "{}", wetter.text);
    assert_eq!(
        ingredients::get(&mut conn, id)
            .await
            .expect("get")
            .hydration,
        Some(Pct::HUNDRED)
    );

    store::freeze(&mut conn, rye, rye_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let frozen = baker
        .post(
            &format!("{path}/veld/role"),
            &[("role", "starter"), ("hydration", "120")],
        )
        .await;
    assert_eq!(frozen.status, StatusCode::UNPROCESSABLE_ENTITY);
    frozen.shows(&english("ingredient-error-hydration-frozen"));
    assert_eq!(
        ingredients::get(&mut conn, id)
            .await
            .expect("get")
            .hydration,
        Some(Pct::HUNDRED)
    );
}

/// The object Nieuw created, from the detail page it opened (ADR 0056).
#[track_caller]
fn opened_path(reply: &Reply) -> String {
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text);
    reply
        .location()
        .strip_suffix("?nieuw=1")
        .unwrap_or_else(|| panic!("{}", reply.location()))
        .to_owned()
}

/// The list after an object's own form (ADR 0052): the row is named and highlighted.
#[track_caller]
fn names_saved_row(page: &Reply, message: &str, href: &str) {
    page.shows(message);
    let row = page
        .text
        .split("<tr class=\"table-row-saved\">")
        .nth(1)
        .and_then(|rest| rest.split("</tr>").next())
        .unwrap_or_else(|| panic!("no highlighted row in:\n{}", page.text));
    assert!(row.contains(&format!("href=\"{href}\"")), "{row}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn klaar_met_aanpassen_goes_back_to_the_recipe_list(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let created = baker
        .post(
            "/staff/recipes/new",
            &[("name", "Rogge"), ("kind", "dough")],
        )
        .await;
    let path = opened_path(&created);
    let id: i64 = path
        .rsplit('/')
        .next()
        .and_then(|id| id.parse().ok())
        .expect("id");
    let version: i64 = sqlx::query_scalar("SELECT id FROM recipe_version WHERE recipe_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .expect("version");
    let edit = baker.get(&format!("{path}/versions/{version}/edit")).await;
    edit.shows(&format!(
        "<a class=\"button button-primary\" href=\"/staff/recipes?opgeslagen={id}\">{}</a>",
        english("recipe-done")
    ));
    names_saved_row(
        &baker.get(&format!("/staff/recipes?opgeslagen={id}")).await,
        &english_with("saved-row", &[("name", "Rogge")]),
        &path,
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_footer_shows_main_dough_flour_and_all_flour(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let spelt = ingredient(&pool, "Speltmeel", IngredientRole::Flour).await;
    let rye = ingredient(&pool, "Roggemeel", IngredientRole::Flour).await;
    let mut conn = pool.acquire().await.expect("conn");
    let desem = ingredients::create(
        &mut conn,
        &IngredientInput {
            name: "Desem".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: Some(Pct::from_thousandths(50_000)),
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        },
    )
    .await
    .expect("desem")
    .id;
    let save = |version: RecipeVersionId, lines: Vec<LineInput>| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.expect("conn");
            store::save_draft(
                &mut conn,
                version,
                &DraftInput {
                    lines,
                    lead_time_hours: None,
                    notes: String::new(),
                },
            )
            .await
            .expect("draft");
        }
    };
    let i = LinePart::Ingredient;
    save(
        k.dough_v1,
        vec![
            line(i(k.flour), 70_000),
            line(i(spelt), 15_000),
            line(i(rye), 15_000),
            line(i(k.water), 70_000),
            line(i(k.salt), 2_000),
            line(i(desem), 20_000),
        ],
    )
    .await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    for path in [
        format!("{version}?gewicht=1920"),
        format!("{version}/edit?gewicht=1920"),
    ] {
        let page = baker.get(&path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        page.shows(&english("recipe-main-flour"));
        page.shows(&english("recipe-total-flour"));
        page.shows("<td class=\"recipe-grams\">1,000</td>");
        page.shows("<td class=\"recipe-grams\">1,133</td>");
        page.shows("<td class=\"recipe-pct\">113.3%</td>");
        // (700 + 67) g water on 1133 g flour.
        page.shows("<td class=\"recipe-pct\">67.6%</td>");
        page.shows("<td class=\"recipe-grams\">1,920</td>");
        page.shows("<td class=\"recipe-pct\">192%</td>");
        page.lacks(&english_with("recipe-main-flour-off", &[("pct", "100%")]));
        page.lacks(&english_with("recipe-flour-off", &[("pct", "113.3%")]));
    }
    let edit = baker.get(&format!("{version}/edit?gewicht=1920")).await;
    edit.shows("value=\"70\"");

    save(
        k.dough_v1,
        vec![
            line(i(k.flour), 60_000),
            line(i(spelt), 15_000),
            line(i(rye), 15_000),
            line(i(k.water), 70_000),
            line(i(desem), 20_000),
        ],
    )
    .await;
    baker
        .get(&format!("{version}?gewicht=1000"))
        .await
        .shows(&english_with("recipe-main-flour-off", &[("pct", "90%")]));

    // No flour of its own: all flour is the base.
    let (levain_dough, levain_dough_v1) = recipe(&pool, "Levaindeeg", RecipeKind::Dough).await;
    save(
        levain_dough_v1,
        vec![
            line(LinePart::Sub(k.levain_v1), 180_000),
            line(i(k.water), 50_000),
        ],
    )
    .await;
    let page = baker
        .get(&version_path(levain_dough, levain_dough_v1))
        .await;
    page.lacks(&english("recipe-main-flour"));
    page.shows(&english("recipe-total-flour"));
    page.shows(&english_with("recipe-flour-off", &[("pct", "90%")]));

    // No flour at all: no flour rows and no warning.
    let (filling, filling_v1) = recipe(&pool, "Vulling", RecipeKind::Filling).await;
    save(
        filling_v1,
        vec![line(i(k.salt), 30_000), line(i(k.water), 50_000)],
    )
    .await;
    let page = baker.get(&version_path(filling, filling_v1)).await;
    page.lacks(&english("recipe-main-flour"));
    page.lacks(&english("recipe-total-flour"));
}

fn field_path(id: IngredientId, field: &str) -> String {
    format!("/staff/ingredients/{}/veld/{field}", id.get())
}

fn ingredient_page(id: IngredientId) -> String {
    format!("/staff/ingredients/{}", id.get())
}

async fn stored_ingredient(pool: &PgPool, id: IngredientId) -> recipes::Ingredient {
    let mut conn = pool.acquire().await.expect("conn");
    ingredients::get(&mut conn, id).await.expect("ingredient")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_ingredient_field_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let page = baker.get(&ingredient_page(k.salt)).await;
    for field in ["name", "role", "allergens", "supplier", "label_name"] {
        page.shows(&format!("action=\"{}\"", field_path(k.salt, field)));
    }
    page.lacks("<button type=\"submit\" class=\"button button-primary\"");

    let saved = baker
        .htmx_post(
            &field_path(k.salt, "supplier"),
            &[("supplier", "Groothandel Noord")],
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows("<form class=\"autosave\" id=\"veld-supplier\"");
    saved.shows("value=\"Groothandel Noord\"");
    saved.lacks("<html");
    saved.lacks("role=\"alert\"");

    let renamed = baker
        .htmx_post(&field_path(k.salt, "name"), &[("name", " Zeezout grof ")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.shows("value=\"Zeezout grof\"");
    renamed.shows("<h1 id=\"detail-titel\">Zeezout grof</h1>");
    renamed.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");

    for (field, fields) in [
        ("label_name", vec![("label_name", "zeezout")]),
        ("allergens", vec![("allergen_sesame_seeds", "ja")]),
    ] {
        let reply = baker.htmx_post(&field_path(k.salt, field), &fields).await;
        assert_eq!(reply.status, StatusCode::OK, "{field}: {}", reply.text);
    }
    let salt = stored_ingredient(&pool, k.salt).await;
    assert_eq!(salt.name, "Zeezout grof");
    assert_eq!(salt.supplier_name, "Groothandel Noord");
    assert_eq!(salt.label_name, "zeezout");
    assert_eq!(salt.allergens, BTreeSet::from([Allergen::SesameSeeds]));
    assert_eq!(salt.role, IngredientRole::Other);

    let starter = baker
        .htmx_post(
            &field_path(k.salt, "role"),
            &[("role", "starter"), ("hydration", "80")],
        )
        .await;
    assert_eq!(starter.status, StatusCode::OK, "{}", starter.text);
    starter.shows("hx-swap-oob");
    starter.shows(&english_with(
        "ingredient-derived-split",
        &[("flour", "56"), ("water", "44")],
    ));
    let salt = stored_ingredient(&pool, k.salt).await;
    assert_eq!(salt.role, IngredientRole::Starter);
    assert_eq!(salt.hydration, Some(Pct::from_thousandths(80_000)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn starter_hydration_shows_and_saves_in_tenths(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let hydration = |typed: &'static str| [("role", "starter"), ("hydration", typed)];

    let rounded = baker
        .htmx_post(&field_path(k.salt, "role"), &hydration("75.25"))
        .await;
    assert_eq!(rounded.status, StatusCode::OK, "{}", rounded.text);
    rounded.shows("value=\"75.3\"");
    let stored = stored_ingredient(&pool, k.salt).await.hydration;
    assert_eq!(stored, Some(Pct::from_thousandths(75_300)));

    sqlx::query("UPDATE ingredient SET starter_hydration_x1000 = 66667 WHERE id = $1")
        .bind(k.salt.get())
        .execute(&pool)
        .await
        .expect("older value");
    let page = baker.get(&ingredient_page(k.salt)).await;
    page.shows("value=\"66.7\"");
    page.lacks("66.667");
    let kept = baker
        .htmx_post(&field_path(k.salt, "role"), &hydration("66.7"))
        .await;
    assert_eq!(kept.status, StatusCode::OK, "{}", kept.text);
    let stored = stored_ingredient(&pool, k.salt).await.hydration;
    assert_eq!(
        stored,
        Some(Pct::from_thousandths(66_667)),
        "posted back as shown"
    );

    baker
        .htmx_post(&field_path(k.salt, "role"), &hydration("66,75"))
        .await;
    let stored = stored_ingredient(&pool, k.salt).await.hydration;
    assert_eq!(stored, Some(Pct::from_thousandths(66_800)));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refused_field_keeps_what_was_typed_and_says_why(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let blank = baker
        .htmx_post(&field_path(k.salt, "name"), &[("name", "")])
        .await;
    assert_eq!(blank.status, StatusCode::UNPROCESSABLE_ENTITY);
    blank.shows(&english("ingredient-error-name"));
    blank.shows("aria-invalid=\"true\"");
    blank.shows("hx-swap-oob=\"beforeend:#toasts\"");
    blank.shows("<div class=\"toast toast-error\" id=\"toast-veld-name\" role=\"alert\">");

    let taken = baker
        .htmx_post(&field_path(k.salt, "name"), &[("name", "water")])
        .await;
    assert_eq!(taken.status, StatusCode::UNPROCESSABLE_ENTITY);
    taken.shows(&english("ingredient-error-duplicate"));
    taken.shows("value=\"water\"");

    let starter = baker
        .htmx_post(
            &field_path(k.salt, "role"),
            &[("role", "starter"), ("hydration", "zeer nat")],
        )
        .await;
    assert_eq!(starter.status, StatusCode::UNPROCESSABLE_ENTITY);
    starter.shows(&english("ingredient-error-hydration"));
    starter.shows("<option value=\"starter\" selected>");
    starter.shows("value=\"zeer nat\"");

    let asked = baker
        .htmx_post(&field_path(k.salt, "role"), &[("role", "starter")])
        .await;
    assert_eq!(asked.status, StatusCode::UNPROCESSABLE_ENTITY);
    asked.shows("id=\"hydration\" name=\"hydration\" value=\"\" autofocus");
    asked.lacks("role=\"alert\"");

    let salt = stored_ingredient(&pool, k.salt).await;
    assert_eq!(salt.name, "Zeezout");
    assert_eq!(salt.role, IngredientRole::Other);

    let plain = baker
        .post(&field_path(k.salt, "name"), &[("name", "")])
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("ingredient-error-name"));
    plain.shows("id=\"veld-supplier\"");
    baker
        .post(&field_path(k.salt, "supplier"), &[("supplier", "Noord")])
        .await
        .redirects_to(&ingredient_page(k.salt));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn field_saves_need_the_token_and_the_role(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let path = field_path(k.salt, "name");
    assert_eq!(
        baker.post_raw(&path, &[("name", "Gestolen")]).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter
            .htmx_post(&path, &[("name", "Gestolen")])
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    for path in [
        "/staff/ingredients/999/veld/name".to_owned(),
        "/staff/ingredients/x/veld/name".to_owned(),
        field_path(k.salt, "price"),
    ] {
        assert_eq!(
            baker.htmx_post(&path, &[("name", "Gestolen")]).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    assert_eq!(stored_ingredient(&pool, k.salt).await.name, "Zeezout");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_allergen_saved_on_its_own_still_clears_product_approvals(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            recipe_id, allergens_approved_by, allergens_approved_at)
        VALUES ('Desembrood', 450, 9, 800, 900, $1, (SELECT id FROM staff_user LIMIT 1), now())
        RETURNING id",
    )
    .bind(k.dough.get())
    .fetch_one(&pool)
    .await
    .expect("product");
    let approved = || async {
        sqlx::query_scalar::<_, bool>(
            "SELECT allergens_approved_by IS NOT NULL FROM product WHERE id = $1",
        )
        .bind(product)
        .fetch_one(&pool)
        .await
        .expect("approval")
    };

    let supplier = baker
        .htmx_post(&field_path(k.salt, "supplier"), &[("supplier", "Noord")])
        .await;
    assert_eq!(supplier.status, StatusCode::OK, "{}", supplier.text);
    assert!(approved().await, "a supplier does not count for the label");

    let allergens = baker
        .htmx_post(
            &field_path(k.salt, "allergens"),
            &[("allergen_mustard", "ja")],
        )
        .await;
    assert_eq!(allergens.status, StatusCode::OK, "{}", allergens.text);
    assert!(!approved().await, "an allergen clears the approval");
    baker
        .get(&format!("/staff/products/{product}"))
        .await
        .shows(&english("product-approval-cleared-ingredient"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn nieuw_asks_little_and_opens_the_new_ingredient(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let form = baker.get("/staff/ingredients/new").await;
    form.shows("name=\"name\"");
    form.shows("name=\"role\"");
    form.lacks("name=\"supplier\"");
    form.lacks("name=\"allergen_milk\"");

    let created = baker
        .post(
            "/staff/ingredients/new",
            &[("name", "Speltbloem"), ("role", "flour")],
        )
        .await;
    assert_eq!(created.status, StatusCode::SEE_OTHER, "{}", created.text);
    let id: i64 = created
        .location()
        .strip_prefix("/staff/ingredients/")
        .and_then(|rest| rest.strip_suffix("?nieuw=1"))
        .and_then(|id| id.parse().ok())
        .unwrap_or_else(|| panic!("{}", created.location()));
    let page = baker.get(created.location()).await;
    assert_eq!(page.text.matches(" autofocus").count(), 1, "{}", page.text);
    page.shows("id=\"allergen_cereals_containing_gluten\" name=\"allergen_cereals_containing_gluten\" value=\"ja\" autofocus");
    let plain = baker.get(&format!("/staff/ingredients/{id}")).await;
    plain.lacks(" autofocus");

    let missing = baker.post("/staff/ingredients/new", &[("name", "")]).await;
    assert_eq!(missing.status, StatusCode::UNPROCESSABLE_ENTITY);
    missing.shows(&english("ingredient-error-name"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unused_ingredient_is_deleted_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let poppy = ingredient(&pool, "Maanzaad", IngredientRole::Other).await;
    let page = ingredient_page(poppy);
    let delete = format!("{page}/verwijderen");

    let quiet = baker.get(&page).await;
    quiet.shows(&format!("href=\"{page}?verwijderen=1\""));
    quiet.lacks(&format!("action=\"{delete}\""));
    let asked = baker.htmx_get(&format!("{page}?verwijderen=1")).await;
    asked.shows(&english("inline-delete-ask"));
    asked.shows(&format!("action=\"{delete}\""));
    asked.shows(&format!("href=\"{page}\""));

    assert_eq!(
        baker.post_raw(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter.post(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    baker
        .post(&delete, &[])
        .await
        .redirects_to("/staff/ingredients?verwijderd=1");
    baker
        .get("/staff/ingredients?verwijderd=1")
        .await
        .shows(&english("ingredient-deleted"));
    assert_eq!(baker.get(&page).await.status, StatusCode::NOT_FOUND);
    assert_eq!(baker.post(&delete, &[]).await.status, StatusCode::NOT_FOUND);

    let flour = ingredient_page(k.flour);
    let used = baker.get(&flour).await;
    used.shows(&english_with("ingredient-delete-in-use", &[("n", "2")]));
    used.lacks(&format!("href=\"{flour}?verwijderen=1\""));
    used.shows(&format!("href=\"/staff/recipes/{}\"", k.dough.get()));
    let refused = baker.post(&format!("{flour}/verwijderen"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    refused.shows(&english_with("ingredient-delete-in-use", &[("n", "2")]));
    stored_ingredient(&pool, k.flour).await;
}

/// `lines` as the draft of a new recipe called `name`.
async fn draft_with(
    pool: &PgPool,
    name: &str,
    lines: Vec<LineInput>,
) -> (RecipeId, RecipeVersionId) {
    let (recipe, version) = recipe(pool, name, RecipeKind::Dough).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        version,
        &DraftInput {
            lines,
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("draft");
    (recipe, version)
}

fn rebalance_button() -> String {
    english("recipe-flour-rebalance")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_flour_edit_moves_the_other_flour_and_keeps_a_hundred_percent(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let rye = ingredient(&pool, "Roggebloem", IngredientRole::Flour).await;
    let i = LinePart::Ingredient;
    let (bread, v1) = draft_with(
        &pool,
        "Landbrood",
        vec![
            line(i(k.flour), 80_000),
            line(i(rye), 20_000),
            line(i(k.water), 70_000),
        ],
    )
    .await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(bread, v1);
    let rye_part = format!("i{}", rye.get());
    let wheat_part = format!("i{}", k.flour.get());

    let by_pct = baker
        .htmx_post(
            &format!("{version}/lines/1"),
            &[("part", &rye_part), ("pct", "30"), ("gewicht", "1700")],
        )
        .await;
    assert_eq!(by_pct.status, StatusCode::OK, "{}", by_pct.text);
    by_pct.shows("id=\"pct-0\" name=\"pct\" value=\"70\"");
    by_pct.shows("id=\"pct-1\" name=\"pct\" value=\"30\"");
    by_pct.shows(&grams_input("gram-0", "700"));
    by_pct.shows(&grams_input("gram-1", "300"));
    by_pct.shows("<td class=\"recipe-pct\">100%</td>");
    by_pct.lacks(&rebalance_button());
    assert_eq!(by_pct.replace_url(), format!("{version}/edit?gewicht=1700"));

    // 700 g wheat to 800 g: 1100 g flour, the rye keeps its 300 g, water follows at 70%.
    let by_grams = baker
        .htmx_post(
            &format!("{version}/lines/0"),
            &[("part", &wheat_part), ("gram", "800"), ("gewicht", "1700")],
        )
        .await;
    assert_eq!(by_grams.status, StatusCode::OK, "{}", by_grams.text);
    by_grams.shows(&grams_input("gram-0", "800"));
    by_grams.shows(&grams_input("gram-1", "300"));
    by_grams.shows(&grams_input("gram-2", "770"));
    assert_eq!(
        by_grams.replace_url(),
        format!("{version}/edit?gewicht=1870")
    );
    let lines = stored_lines(&pool, v1).await;
    assert_eq!(
        lines
            .iter()
            .map(|l| l.pct.thousandths())
            .collect::<Vec<_>>(),
        vec![72_700, 27_300, 70_000]
    );

    let too_high = baker
        .htmx_post(
            &format!("{version}/lines/1"),
            &[("part", &rye_part), ("pct", "100"), ("gewicht", "1870")],
        )
        .await;
    too_high.shows(&english_with("recipe-flour-too-high", &[("max", "99.9%")]));

    let shown = store::stamp(&lines);
    baker
        .htmx_post(
            &format!("{version}/lines/0/remove"),
            &[("part", &wheat_part), ("gewicht", "1870"), ("seen", &shown)],
        )
        .await
        .shows("id=\"pct-0\" name=\"pct\" value=\"100\"");
    let stale = baker
        .htmx_post(
            &format!("{version}/lines/0"),
            &[
                ("part", &rye_part),
                ("pct", "50"),
                ("gewicht", "1870"),
                ("seen", &shown),
            ],
        )
        .await;
    stale.shows(&english("recipe-error-stale"));
    let only = baker
        .htmx_post(
            &format!("{version}/lines/0"),
            &[("part", &rye_part), ("pct", "90"), ("gewicht", "1870")],
        )
        .await;
    only.shows(&english("recipe-flour-only"));

    let added = baker
        .htmx_post(
            &format!("{version}/lines"),
            &[("part", &wheat_part), ("pct", "40"), ("gewicht", "1700")],
        )
        .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    added.shows("id=\"pct-0\" name=\"pct\" value=\"60\"");
    added.shows("id=\"pct-2\" name=\"pct\" value=\"40\"");
    assert_eq!(added.replace_url(), format!("{version}/edit?gewicht=1700"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn flour_off_a_hundred_is_rebalanced_and_blocks_vastzetten(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let rye = ingredient(&pool, "Roggebloem", IngredientRole::Flour).await;
    let i = LinePart::Ingredient;
    let migrated = vec![
        line(i(k.flour), 90_667),
        line(i(rye), 22_667),
        line(i(k.water), 79_000),
    ];
    let (bread, v1) = draft_with(&pool, "Landbrood", migrated.clone()).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(bread, v1);
    let seen = store::stamp(&migrated);

    let page = baker.get(&version).await;
    page.shows(&english_with("recipe-main-flour-off", &[("pct", "113.3%")]));
    page.shows(&format!("action=\"{version}/flour\""));
    page.shows(&rebalance_button());
    page.shows(&format!("name=\"seen\" value=\"{seen}\""));

    let refused = baker.post(&format!("{version}/freeze"), &[]).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&english_with(
        "recipe-freeze-flour-off",
        &[("name", "Landbrood"), ("n", "1"), ("pct", "113.3%")],
    ));
    refused.shows(&format!("href=\"{version}/edit\""));
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        !store::version(&mut conn, bread, v1)
            .await
            .expect("version")
            .is_frozen()
    );

    let stale = baker
        .post(
            &format!("{version}/flour"),
            &[("seen", "oud"), ("gewicht", "1500")],
        )
        .await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    stale.shows(&english("recipe-error-stale"));
    baker
        .post(
            &format!("{version}/flour"),
            &[("seen", &seen), ("gewicht", "1500")],
        )
        .await
        .redirects_to(&format!("{version}/edit?gewicht=1500&opgeslagen=1"));
    let lines = stored_lines(&pool, v1).await;
    assert_eq!(
        lines
            .iter()
            .map(|l| l.pct.thousandths())
            .collect::<Vec<_>>(),
        vec![80_000, 20_000, 79_000]
    );
    let page = baker.get(&format!("{version}/edit")).await;
    page.lacks(&rebalance_button());
    let again = baker
        .post(
            &format!("{version}/flour"),
            &[("seen", &store::stamp(&lines))],
        )
        .await;
    again.shows(&english("recipe-flour-already-hundred"));
    baker
        .post(&format!("{version}/freeze"), &[])
        .await
        .redirects_to(&format!("{version}?opgeslagen=1"));

    // A frozen version stays as it is; the next version gets the flour fixed.
    let (old, old_v1) = draft_with(&pool, "Oud brood", migrated.clone()).await;
    store::freeze(&mut conn, old, old_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let old_version = version_path(old, old_v1);
    let page = baker.get(&old_version).await;
    page.shows(&rebalance_button());
    let made = baker
        .post(&format!("{old_version}/flour"), &[("seen", &seen)])
        .await;
    let v2 = store::versions(&mut conn, old).await.expect("versions")[0].clone();
    assert_eq!(v2.version, 2);
    made.redirects_to(&format!(
        "{}/edit?gewicht=700&opgeslagen=1",
        version_path(old, v2.id)
    ));
    assert_eq!(stored_lines(&pool, old_v1).await, migrated);
    assert_eq!(
        stored_lines(&pool, v2.id)
            .await
            .iter()
            .map(|l| l.pct.thousandths())
            .collect::<Vec<_>>(),
        vec![80_000, 20_000, 79_000]
    );
    let exists = baker
        .post(&format!("{old_version}/flour"), &[("seen", &seen)])
        .await;
    assert_eq!(exists.status, StatusCode::UNPROCESSABLE_ENTITY);
    exists.shows(&english_with("recipe-flour-draft-exists", &[("n", "2")]));

    // A thousandth off still shows, with the thousandth.
    let (near, near_v1) = draft_with(
        &pool,
        "Bijna",
        vec![line(i(k.flour), 99_999), line(i(k.water), 70_000)],
    )
    .await;
    let page = baker.get(&version_path(near, near_v1)).await;
    page.shows(&english_with(
        "recipe-main-flour-off",
        &[("pct", "99.999%")],
    ));
    page.shows(&rebalance_button());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn rebalancing_needs_production_and_the_csrf_token(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let lines = vec![line(LinePart::Ingredient(k.flour), 90_000)];
    let (bread, v1) = draft_with(&pool, "Landbrood", lines.clone()).await;
    let version = version_path(bread, v1);
    let seen = store::stamp(&lines);
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let fields = [("seen", seen.as_str())];
    assert_eq!(
        counter
            .post(&format!("{version}/flour"), &fields)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        baker
            .post_raw(&format!("{version}/flour"), &fields)
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        baker
            .post(
                &format!("/staff/recipes/{}/versions/999999/flour", bread.get()),
                &fields
            )
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(stored_lines(&pool, v1).await, lines);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn uitrekenen_shows_only_without_javascript(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    for path in [version.clone(), format!("{version}/edit")] {
        let page = baker.get(&path).await;
        assert_eq!(
            page.text.matches("recipe-scale-submit").count(),
            1,
            "{path}"
        );
        page.shows(&format!(
            "<noscript><button type=\"submit\" class=\"button button-secondary recipe-scale-submit\"><span class=\"button-label\">{}</span></button></noscript>",
            english("recipe-calculate")
        ));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vastzetten_from_the_dialog_answers_with_the_alert_only(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let (bread, v1) = draft_with(
        &pool,
        "Landbrood",
        vec![line(LinePart::Ingredient(k.flour), 90_000)],
    )
    .await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let refused = baker
        .htmx_post(&format!("{}/freeze", version_path(bread, v1)), &[])
        .await;
    assert_eq!(refused.status, StatusCode::OK);
    refused.shows(&english_with(
        "recipe-freeze-flour-off",
        &[("name", "Landbrood"), ("n", "1"), ("pct", "90%")],
    ));
    refused.shows(&format!("href=\"{}/edit\"", version_path(bread, v1)));
    refused.lacks("id=\"receptuur\"");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_wrong_scale_says_so_in_the_part_that_updates_live(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    for (query, error) in [
        ("gewicht=0", "recipe-weight-error"),
        ("stuks=0", "recipe-pieces-error"),
    ] {
        let page = baker.htmx_get(&format!("{version}?{query}")).await;
        let live = page
            .text
            .split("<div id=\"receptuur-regels\" ")
            .nth(1)
            .expect("live part");
        assert!(live.contains(&english(error)), "{query}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vastzetten_names_the_sub_recipe_whose_flour_is_off(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let i = LinePart::Ingredient;
    let mut conn = pool.acquire().await.expect("conn");
    store::save_draft(
        &mut conn,
        k.levain_v1,
        &DraftInput {
            lines: vec![line(i(k.flour), 90_000), line(i(k.water), 100_000)],
            lead_time_hours: None,
            notes: String::new(),
        },
    )
    .await
    .expect("levain");
    let (bread, v1) = draft_with(
        &pool,
        "Landbrood",
        vec![
            line(i(k.flour), 100_000),
            line(i(k.water), 65_000),
            line(LinePart::Sub(k.levain_v1), 20_000),
        ],
    )
    .await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let freeze = format!("{}/freeze", version_path(bread, v1));
    let text = english_with(
        "recipe-freeze-flour-off",
        &[("name", "Desem"), ("n", "1"), ("pct", "90%")],
    );
    let link = format!(
        "<a href=\"{}/edit\">{}</a>",
        version_path(k.levain, k.levain_v1),
        english_with("recipe-freeze-flour-open", &[("name", "Desem"), ("n", "1")])
    );

    let refused = baker.post(&freeze, &[]).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows(&text);
    refused.shows(&link);
    let dialog = baker.htmx_post(&freeze, &[]).await;
    assert_eq!(dialog.status, StatusCode::OK);
    dialog.shows(&text);
    dialog.shows(&link);
    assert!(
        !store::version(&mut conn, bread, v1)
            .await
            .expect("version")
            .is_frozen()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_frozen_version_with_a_draft_links_to_it_instead_of_rebalancing(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let i = LinePart::Ingredient;
    let (old, v1) = draft_with(
        &pool,
        "Oud brood",
        vec![line(i(k.flour), 113_333), line(i(k.water), 79_000)],
    )
    .await;
    let mut conn = pool.acquire().await.expect("conn");
    store::freeze(&mut conn, old, v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let open = english_with("recipe-flour-open-draft", &[("n", "2")]);

    let page = baker.get(&version_path(old, v1)).await;
    page.shows(&rebalance_button());
    page.lacks(&open);

    let v2 = store::new_version(&mut conn, old).await.expect("draft");
    for path in [
        version_path(old, v1),
        format!("{}?gewicht=1500", version_path(old, v1)),
    ] {
        let page = baker.get(&path).await;
        page.shows(&english_with("recipe-main-flour-off", &[("pct", "113.3%")]));
        page.lacks(&rebalance_button());
        page.lacks(&format!("action=\"{}/flour\"", version_path(old, v1)));
        page.shows(&open);
    }
    let page = baker
        .get(&format!("{}?gewicht=1500", version_path(old, v1)))
        .await;
    page.shows(&format!(
        "<a href=\"{}/edit?gewicht=1500\">{open}</a>",
        version_path(old, v2.id)
    ));

    let draft = baker.get(&version_path(old, v2.id)).await;
    draft.shows(&rebalance_button());
    draft.lacks(&open);
}

fn english_count(id: &str, n: i64) -> String {
    let mut args = FluentArgs::new();
    args.set("n", n);
    Translator::english()
        .expect("English texts")
        .t(id, Some(&args))
        .expect("message")
}

fn recipe_field(id: RecipeId, field: &str) -> String {
    format!("/staff/recipes/{}/veld/{field}", id.get())
}

fn recipe_page(id: RecipeId) -> String {
    format!("/staff/recipes/{}", id.get())
}

async fn stored_recipe(pool: &PgPool, id: RecipeId) -> recipes::Recipe {
    let mut conn = pool.acquire().await.expect("conn");
    store::get(&mut conn, id).await.expect("recipe")
}

async fn stored_version(pool: &PgPool, k: &Kitchen, id: RecipeVersionId) -> recipes::Version {
    let mut conn = pool.acquire().await.expect("conn");
    store::version(&mut conn, k.dough, id)
        .await
        .expect("version")
}

/// The opening tag of the form that posts to `action`.
#[track_caller]
fn form_tag<'a>(page: &'a Reply, action: &str) -> &'a str {
    let at = page
        .text
        .find(&format!("action=\"{action}\""))
        .unwrap_or_else(|| panic!("no form posts to {action} in:\n{}", page.text));
    let start = page.text[..at].rfind("<form").expect("form tag");
    let end = at + page.text[at..].find('>').expect("end of the tag");
    &page.text[start..=end]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f14_oven_temperatures_save_independently_for_dough(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank", Role::Counter).await;
    let page = baker.get(&recipe_page(k.dough)).await;
    let levain = baker.get(&recipe_page(k.levain)).await;
    for (field, hint) in [
        ("preheat_temp", "recipe-preheat-temp-hint"),
        ("bake_temp", "recipe-bake-temp-hint"),
    ] {
        let path = recipe_field(k.dough, field);
        page.shows(&format!(r#"name="{field}" value="""#));
        page.shows(&english(hint));
        levain.lacks(&format!(r#"name="{field}""#));
        assert_eq!(
            baker
                .post(&recipe_field(k.levain, field), &[(field, "230")])
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            counter.post(&path, &[(field, "230")]).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            baker.post_raw(&path, &[(field, "230")]).await.status,
            StatusCode::FORBIDDEN
        );
        for invalid in ["0", "501", "230.5", "220,5", "hot"] {
            let reply = baker.htmx_post(&path, &[(field, invalid)]).await;
            assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
            reply.shows(&format!(r#"name="{field}" value="{invalid}""#));
            reply.shows(&english("recipe-oven-temp-error"));
        }
    }

    let bake = recipe_field(k.dough, "bake_temp");
    let preheat = recipe_field(k.dough, "preheat_temp");
    let saved = baker.htmx_post(&bake, &[("bake_temp", "220")]).await;
    assert_eq!(saved.status, StatusCode::OK);
    saved.shows(r#"name="bake_temp" value="220""#);
    saved.lacks(r#"name="preheat_temp""#);
    let same = english_with(
        "batch-recipe-oven-temperatures",
        &[("preheat", "220"), ("bake", "220")],
    );
    saved.shows(&same);
    let page = baker.get(&recipe_page(k.dough)).await;
    page.shows(r#"name="preheat_temp" value="""#);
    page.shows(&same);
    let saved = baker
        .htmx_post(&preheat, &[("preheat_temp", "250"), ("bake_temp", "")])
        .await;
    saved.shows(r#"name="preheat_temp" value="250""#);
    saved.shows(&english_with(
        "batch-recipe-oven-temperatures",
        &[("preheat", "250"), ("bake", "220")],
    ));
    saved.lacks(r#"name="bake_temp""#);
    let recipe = stored_recipe(&pool, k.dough).await;
    assert_eq!(
        (recipe.preheat_temp_c, recipe.bake_temp_c),
        (Some(250), Some(220))
    );

    let kind = recipe_field(k.dough, "kind");
    let filling = baker.htmx_post(&kind, &[("kind", "filling")]).await;
    filling.shows(r#"id="recipe-oven" hx-swap-oob="true" hidden"#);
    filling.lacks(r#"name="preheat_temp""#);
    filling.lacks(r#"name="bake_temp""#);
    let dough = baker.htmx_post(&kind, &[("kind", "dough")]).await;
    dough.shows(r#"id="recipe-oven" hx-swap-oob="true""#);
    dough.shows(r#"name="preheat_temp" value="250""#);
    dough.shows(r#"name="bake_temp" value="220""#);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn each_recipe_field_saves_on_its_own(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page = baker.get(&recipe_page(k.dough)).await;
    for field in ["name", "kind", "label"] {
        page.shows(&format!("action=\"{}\"", recipe_field(k.dough, field)));
    }
    page.lacks(&format!(
        "method=\"post\" action=\"{}\"",
        recipe_page(k.dough)
    ));
    page.shows("<h1 id=\"detail-titel\">Desembrood</h1>");
    page.shows(&english("recipe-kind-dough"));

    let renamed = baker
        .htmx_post(&recipe_field(k.dough, "name"), &[("name", " Roggebrood ")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    renamed.shows("<form class=\"autosave\" id=\"veld-name\"");
    renamed.shows("value=\"Roggebrood\"");
    renamed.shows("id=\"detail-kop\" hx-swap-oob=\"true\"");
    renamed.shows("<h1 id=\"detail-titel\">Roggebrood</h1>");
    renamed.lacks("<html");
    renamed.lacks("role=\"alert\"");

    let kind = baker
        .htmx_post(&recipe_field(k.dough, "kind"), &[("kind", "filling")])
        .await;
    assert_eq!(kind.status, StatusCode::OK, "{}", kind.text);
    kind.shows("<option value=\"filling\" selected>");
    kind.shows(&english("recipe-kind-filling"));
    kind.shows("id=\"etiket-nu\" hx-swap-oob=\"true\"");
    kind.shows(&english_with(
        "recipe-label-now-compound",
        &[("name", "Roggebrood")],
    ));

    let label = baker
        .htmx_post(
            &recipe_field(k.dough, "label"),
            &[("op_etiket", "samengesteld"), ("etiketnaam", "vulling")],
        )
        .await;
    assert_eq!(label.status, StatusCode::OK, "{}", label.text);
    label.shows("value=\"samengesteld\" selected");
    label.shows(&english_with(
        "recipe-label-now-compound",
        &[("name", "vulling")],
    ));

    let stored = stored_recipe(&pool, k.dough).await;
    assert_eq!(stored.name, "Roggebrood");
    assert_eq!(stored.kind, RecipeKind::Filling);
    assert_eq!(stored.label.compound, Some(true));
    assert_eq!(stored.label.name, "vulling");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refused_recipe_field_keeps_what_was_typed_and_says_why(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let blank = baker
        .htmx_post(&recipe_field(k.dough, "name"), &[("name", "")])
        .await;
    assert_eq!(blank.status, StatusCode::UNPROCESSABLE_ENTITY);
    blank.shows(&english("recipe-error-name"));
    blank.shows("aria-invalid=\"true\"");
    blank.shows("hx-swap-oob=\"beforeend:#toasts\"");
    blank.shows("<div class=\"toast toast-error\" id=\"toast-veld-name\" role=\"alert\">");
    blank.lacks("detail-kop");

    let taken = baker
        .htmx_post(&recipe_field(k.dough, "name"), &[("name", "desem")])
        .await;
    assert_eq!(taken.status, StatusCode::UNPROCESSABLE_ENTITY);
    taken.shows(&english("recipe-error-duplicate"));
    taken.shows("value=\"desem\"");

    let kind = baker
        .htmx_post(&recipe_field(k.dough, "kind"), &[("kind", "brood")])
        .await;
    assert_eq!(kind.status, StatusCode::UNPROCESSABLE_ENTITY);
    kind.shows(&english("recipe-error-kind"));

    let long = "v".repeat(81);
    let label = baker
        .htmx_post(
            &recipe_field(k.dough, "label"),
            &[("op_etiket", "samengesteld"), ("etiketnaam", &long)],
        )
        .await;
    assert_eq!(label.status, StatusCode::UNPROCESSABLE_ENTITY);
    label.shows(&english("recipe-error-label-name"));
    label.shows(&format!("value=\"{long}\""));
    label.shows("value=\"samengesteld\" selected");
    label.shows("id=\"toast-veld-label\" role=\"alert\"");
    let mode = baker
        .htmx_post(&recipe_field(k.dough, "label"), &[("op_etiket", "half")])
        .await;
    assert_eq!(mode.status, StatusCode::UNPROCESSABLE_ENTITY);
    mode.shows(&english("recipe-error-label-mode"));

    let plain = baker
        .post(&recipe_field(k.dough, "name"), &[("name", "")])
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("recipe-error-name"));
    plain.shows("id=\"veld-kind\"");

    for path in [
        "/staff/recipes/999/veld/name".to_owned(),
        "/staff/recipes/x/veld/name".to_owned(),
        recipe_field(k.dough, "price"),
    ] {
        assert_eq!(
            baker.htmx_post(&path, &[("name", "Anders")]).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let stored = stored_recipe(&pool, k.dough).await;
    assert_eq!(stored.name, "Desembrood");
    assert_eq!(stored.kind, RecipeKind::Dough);
    assert_eq!(stored.label.compound, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn recipe_fields_save_anytime_and_version_fields_only_on_a_draft(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::freeze(&mut conn, k.dough, k.dough_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let frozen = k.dough_v1.get().to_string();

    let renamed = baker
        .htmx_post(&recipe_field(k.dough, "name"), &[("name", "Desem wit")])
        .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text);
    let label = baker
        .htmx_post(
            &recipe_field(k.dough, "label"),
            &[("op_etiket", "los"), ("etiketnaam", "")],
        )
        .await;
    assert_eq!(label.status, StatusCode::OK, "{}", label.text);
    let stored = stored_recipe(&pool, k.dough).await;
    assert_eq!(stored.name, "Desem wit");
    assert_eq!(stored.label.compound, Some(false));

    for (field, value) in [
        ("lead_time", "12"),
        ("notes", "Anders"),
        ("method_text", "Meng"),
    ] {
        let refused = baker
            .htmx_post(
                &recipe_field(k.dough, field),
                &[("versie", &frozen), (field, value)],
            )
            .await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        refused.shows(&english("recipe-error-frozen"));
        refused.shows(&format!("id=\"toast-veld-{field}\" role=\"alert\""));
        refused.shows(&format!("<form class=\"autosave\" id=\"veld-{field}\""));
    }
    let plain = baker
        .post(
            &recipe_field(k.dough, "notes"),
            &[("versie", &frozen), ("notes", "Anders")],
        )
        .await;
    assert_eq!(plain.status, StatusCode::CONFLICT, "{}", plain.text);
    let v1 = stored_version(&pool, &k, k.dough_v1).await;
    assert_eq!((v1.lead_time_hours, v1.notes.as_str()), (None, ""));

    let draft = store::new_version(&mut conn, k.dough)
        .await
        .expect("draft")
        .id;
    recipes::method::set_kind(
        &mut conn,
        draft,
        &recipes::method::stamp(&recipes::Method::None),
        recipes::MethodKind::Text,
    )
    .await
    .expect("text");
    let versie = draft.get().to_string();
    let edit = baker
        .get(&format!("{}/edit", version_path(k.dough, draft)))
        .await;
    edit.shows(&format!(
        "action=\"{}\"",
        recipe_field(k.dough, "method_text")
    ));
    let notes = baker
        .htmx_post(
            &recipe_field(k.dough, "notes"),
            &[("versie", &versie), ("notes", " Koud rijzen ")],
        )
        .await;
    assert_eq!(notes.status, StatusCode::OK, "{}", notes.text);
    notes.shows("> Koud rijzen </textarea>");
    let text = baker
        .htmx_post(
            &recipe_field(k.dough, "method_text"),
            &[("versie", &versie), ("method_text", "Meng alles \r\n")],
        )
        .await;
    assert_eq!(text.status, StatusCode::OK, "{}", text.text);
    text.shows(">Meng alles \r\n</textarea>");
    assert_eq!(stored_version(&pool, &k, draft).await.notes, "Koud rijzen");
    assert_eq!(
        recipes::method::method(&mut conn, draft)
            .await
            .expect("method"),
        recipes::Method::Text("Meng alles".to_owned())
    );
    assert_eq!(stored_version(&pool, &k, k.dough_v1).await.notes, "");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn nieuw_asks_the_name_and_kind_and_opens_the_recipe(pool: PgPool) {
    let app = app(pool.clone());
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let form = baker.get("/staff/recipes/new").await;
    form.shows("name=\"name\"");
    form.shows("name=\"kind\"");
    form.lacks("name=\"op_etiket\"");
    let created = baker
        .post(
            "/staff/recipes/new",
            &[("name", "Kaneelvulling"), ("kind", "filling")],
        )
        .await;
    let path = opened_path(&created);
    let page = baker.get(created.location()).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows("<h1 id=\"detail-titel\">Kaneelvulling</h1>");
    page.shows(&english_with("recipe-version-number", &[("n", "1")]));
    page.shows(&format!("href=\"{path}?verwijderen=1\""));
    let taken = baker
        .post(
            "/staff/recipes/new",
            &[("name", "kaneelvulling"), ("kind", "filling")],
        )
        .await;
    assert_eq!(taken.status, StatusCode::UNPROCESSABLE_ENTITY);
    taken.shows(&english("recipe-error-duplicate"));
    taken.shows("value=\"kaneelvulling\"");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unused_recipe_is_deleted_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let (filling, _) = recipe(&pool, "Maanzaadvulling", RecipeKind::Filling).await;
    let page = recipe_page(filling);
    let delete = format!("{page}/verwijderen");

    let quiet = baker.get(&page).await;
    quiet.shows(&format!("href=\"{page}?verwijderen=1\""));
    quiet.lacks(&format!("action=\"{delete}\""));
    let asked = baker.htmx_get(&format!("{page}?verwijderen=1")).await;
    asked.shows(&english("inline-delete-ask"));
    asked.shows(&format!("action=\"{delete}\""));

    assert_eq!(
        baker.post_raw(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter.post(&delete, &[]).await.status,
        StatusCode::FORBIDDEN
    );
    baker
        .post(&delete, &[])
        .await
        .redirects_to("/staff/recipes?verwijderd=1");
    baker
        .get("/staff/recipes?verwijderd=1")
        .await
        .shows(&english("recipe-deleted"));
    assert_eq!(baker.get(&page).await.status, StatusCode::NOT_FOUND);
    assert_eq!(baker.post(&delete, &[]).await.status, StatusCode::NOT_FOUND);

    let levain = recipe_page(k.levain);
    let why = english_with(
        "recipe-delete-refused",
        &[(
            "reasons",
            &english_with("recipe-delete-used-by", &[("names", "Desembrood")]),
        )],
    );
    let used = baker.get(&levain).await;
    used.shows(&why);
    used.lacks(&format!("href=\"{levain}?verwijderen=1\""));
    let refused = baker.post(&format!("{levain}/verwijderen"), &[]).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.text);
    refused.shows(&why);
    stored_recipe(&pool, k.levain).await;

    let mut conn = pool.acquire().await.expect("conn");
    store::freeze(&mut conn, k.dough, k.dough_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let dough = recipe_page(k.dough);
    baker.get(&dough).await.shows(&english_with(
        "recipe-delete-refused",
        &[("reasons", &english_count("recipe-delete-frozen", 1))],
    ));
    assert_eq!(
        baker
            .post(&format!("{dough}/verwijderen"), &[])
            .await
            .status,
        StatusCode::CONFLICT
    );
    stored_recipe(&pool, k.dough).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn vastzetten_in_gebruik_nemen_and_rebalancing_never_autosave(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::freeze(&mut conn, k.dough, k.dough_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    let draft = store::new_version(&mut conn, k.dough)
        .await
        .expect("draft")
        .id;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, draft);
    let page = baker.get(&version).await;
    let edit = baker.get(&format!("{version}/edit")).await;
    page.shows(&rebalance_button());
    edit.shows("class=\"autosave\"");
    for (shown, action) in [
        (&page, "freeze"),
        (&page, "current"),
        (&page, "flour"),
        (&edit, "flour"),
    ] {
        let tag = form_tag(shown, &format!("{version}/{action}"));
        assert!(
            !tag.contains("autosave") && !tag.contains("hx-trigger"),
            "{action} is a button of its own: {tag}"
        );
    }
    assert!(
        stored_version(&pool, &k, draft).await.frozen_at.is_none(),
        "showing the pages changes nothing"
    );
    assert_eq!(
        stored_recipe(&pool, k.dough).await.current_version_id,
        Some(k.dough_v1)
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_recipe_pages_show_the_wholegrain_share(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let wholemeal = ingredient(&pool, "Whole wheat flour", IngredientRole::Flour).await;
    let mut conn = pool.acquire().await.expect("conn");
    let starter = ingredients::create(
        &mut conn,
        &IngredientInput {
            name: "Stiff starter".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: Some(Pct::from_thousandths(50_000)),
            supplier_name: String::new(),
            allergens: BTreeSet::new(),
        },
    )
    .await
    .expect("starter")
    .id;
    let save = |version: RecipeVersionId, lines: Vec<LineInput>| {
        let pool = pool.clone();
        async move {
            let mut conn = pool.acquire().await.expect("conn");
            store::save_draft(
                &mut conn,
                version,
                &DraftInput {
                    lines,
                    lead_time_hours: None,
                    notes: String::new(),
                },
            )
            .await
            .expect("draft");
        }
    };
    let i = LinePart::Ingredient;
    // 60 white + 30 wholegrain, and the levain's 10 white: 30 of 100.
    save(
        k.dough_v1,
        vec![
            line(i(k.flour), 66_667),
            line(i(wholemeal), 33_333),
            line(i(k.water), 70_000),
            line(LinePart::Sub(k.levain_v1), 22_222),
        ],
    )
    .await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let shown = english_with("recipe-wholegrain-value", &[("pct", "30")]);
    for path in [
        format!("/staff/recipes/{}", k.dough.get()),
        version_path(k.dough, k.dough_v1),
    ] {
        let page = baker.get(&path).await;
        assert_eq!(page.status, StatusCode::OK, "{path}");
        page.shows(&english("recipe-wholegrain"));
        page.shows(&shown);
        page.shows(&english("recipe-wholegrain-note"));
    }

    // A starter whose name says nothing about its flour is left out.
    let (loaf, loaf_v1) = recipe(&pool, "Landbrood", RecipeKind::Dough).await;
    save(
        loaf_v1,
        vec![
            line(i(k.flour), 75_000),
            line(i(wholemeal), 25_000),
            line(i(k.water), 70_000),
            line(i(starter), 30_000),
        ],
    )
    .await;
    baker
        .get(&version_path(loaf, loaf_v1))
        .await
        .shows(&english_with(
            "recipe-wholegrain-value-partial",
            &[("pct", "25")],
        ));

    // No flour: nothing to show.
    let (filling, filling_v1) = recipe(&pool, "Vulling", RecipeKind::Filling).await;
    save(
        filling_v1,
        vec![line(i(k.salt), 30_000), line(i(k.water), 50_000)],
    )
    .await;
    for path in [
        format!("/staff/recipes/{}", filling.get()),
        version_path(filling, filling_v1),
    ] {
        baker.get(&path).await.lacks(&english("recipe-wholegrain"));
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_draft_line_swaps_its_ingredient_in_place(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let rye = ingredient(&pool, "Roggebloem", IngredientRole::Flour).await;
    let wholemeal = ingredient(&pool, "Roggevolkorenmeel", IngredientRole::Flour).await;
    let i = LinePart::Ingredient;
    let (bread, v1) = draft_with(
        &pool,
        "Landbrood",
        vec![
            line(i(k.flour), 80_000),
            line(i(rye), 20_000),
            line(i(k.water), 70_000),
        ],
    )
    .await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(bread, v1);
    let rye_part = format!("i{}", rye.get());
    let wholemeal_part = format!("i{}", wholemeal.get());

    let edit = baker.get(&format!("{version}/edit?gewicht=1700")).await;
    edit.shows(&format!("action=\"{version}/lines/1/swap\""));
    edit.shows(&english_with("recipe-swap", &[("name", "Roggebloem")]));
    edit.shows(&format!(
        "<label class=\"field-label\" for=\"wissel-1\">{}</label>",
        english_with("recipe-swap-label", &[("name", "Roggebloem")])
    ));
    edit.shows(&format!("hx-get=\"{version}/search?wissel=1\""));
    edit.lacks("class=\"recipe-swap\" open");
    baker
        .get(&version)
        .await
        .lacks(&english_with("recipe-swap", &[("name", "Roggebloem")]));

    let found = baker
        .htmx_get(&format!("{version}/search?wissel=1&q=volkoren"))
        .await;
    found.shows(&format!("name=\"to\" value=\"{wholemeal_part}\""));
    found.lacks("name=\"part\"");
    found.lacks(&english_with("recipe-add-new", &[("name", "volkoren")]));

    let swapped = baker
        .htmx_post(
            &format!("{version}/lines/1/swap"),
            &[
                ("part", &rye_part),
                ("to", &wholemeal_part),
                ("q", "volkoren"),
                ("gewicht", "1700"),
            ],
        )
        .await;
    assert_eq!(swapped.status, StatusCode::OK, "{}", swapped.text);
    swapped.shows("Roggevolkorenmeel");
    swapped.shows("id=\"pct-1\" name=\"pct\" value=\"20\"");
    swapped.shows(&grams_input("gram-1", "200"));
    swapped.lacks("class=\"recipe-swap\" open");
    assert_eq!(
        swapped.replace_url(),
        format!("{version}/edit?gewicht=1700")
    );
    assert_eq!(
        stored_lines(&pool, v1).await,
        vec![
            line(i(k.flour), 80_000),
            line(i(wholemeal), 20_000),
            line(i(k.water), 70_000)
        ]
    );

    // The flour line becomes a levain: its share goes back to the wheat, the levain keeps
    // its 200 g and the dough grows by the wheat's 200 g.
    let levain = baker
        .htmx_post(
            &format!("{version}/lines/1/swap"),
            &[
                ("part", &wholemeal_part),
                ("q", "desem"),
                ("gewicht", "1700"),
            ],
        )
        .await;
    assert_eq!(levain.status, StatusCode::OK, "{}", levain.text);
    levain.shows("id=\"pct-0\" name=\"pct\" value=\"100\"");
    levain.shows(&grams_input("gram-0", "1000"));
    levain.shows(&grams_input("gram-1", "200"));
    assert_eq!(levain.replace_url(), format!("{version}/edit?gewicht=1900"));
    assert_eq!(
        stored_lines(&pool, v1).await[1],
        line(LinePart::Sub(k.levain_v1), 20_000)
    );

    let unknown = baker
        .htmx_post(
            &format!("{version}/lines/2/swap"),
            &[
                ("part", &format!("i{}", k.water.get())),
                ("q", "Spelt"),
                ("gewicht", "1900"),
            ],
        )
        .await;
    assert_eq!(unknown.status, StatusCode::OK);
    unknown.shows(&english_with(
        "recipe-swap-error-choose",
        &[("name", "Water")],
    ));
    unknown.shows("<details class=\"recipe-swap\" open>");
    unknown.shows("id=\"wissel-2\" name=\"q\" value=\"Spelt\"");
    let form = &unknown.text[unknown.text.find("id=\"wissel-2\"").expect("swap input")..];
    let submit = form.find(&english("recipe-swap-submit")).expect("submit");
    let matches = form.find("id=\"wissel-2-suggesties\"").expect("matches");
    assert!(submit < matches, "Enter must not pick the first match");

    let itself = baker
        .htmx_post(
            &format!("{version}/lines/2/swap"),
            &[
                ("part", &format!("i{}", k.water.get())),
                ("to", &format!("v{}", v1.get())),
                ("gewicht", "1900"),
            ],
        )
        .await;
    itself.shows(&english("recipe-error-nesting"));
    let plain = baker
        .post(
            &format!("{version}/lines/2/swap"),
            &[
                ("part", &format!("i{}", k.water.get())),
                ("to", &format!("v{}", v1.get())),
                ("gewicht", "1900"),
            ],
        )
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    let gone = baker
        .htmx_post(
            &format!("{version}/lines/2/swap"),
            &[("part", &rye_part), ("to", &rye_part), ("gewicht", "1900")],
        )
        .await;
    gone.shows(&english("recipe-error-line-gone"));
    assert_eq!(stored_lines(&pool, v1).await[2], line(i(k.water), 70_000));

    let back = baker
        .post(
            &format!("{version}/lines/1/swap"),
            &[
                ("part", &format!("v{}", k.levain_v1.get())),
                ("q", "roggebloem"),
                ("gewicht", "1900"),
            ],
        )
        .await;
    back.redirects_to(&format!("{version}/edit?gewicht=1700&opgeslagen=1"));
    assert_eq!(
        stored_lines(&pool, v1).await,
        vec![
            line(i(k.flour), 80_000),
            line(i(rye), 20_000),
            line(i(k.water), 70_000)
        ]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn percentages_show_and_save_with_at_most_one_decimal(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let rye = ingredient(&pool, "Roggebloem", IngredientRole::Flour).await;
    let i = LinePart::Ingredient;
    let older = vec![
        line(i(k.flour), 89_178),
        line(i(rye), 10_822),
        line(i(k.water), 64_949),
        line(i(k.salt), 2_000),
    ];
    let (bread, v1) = draft_with(&pool, "Landbrood", older.clone()).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(bread, v1);

    let page = baker.get(&format!("{version}/edit?gewicht=1661")).await;
    page.shows("id=\"pct-0\" name=\"pct\" value=\"89.2\"");
    page.shows("id=\"pct-2\" name=\"pct\" value=\"64.9\"");
    page.shows("id=\"pct-3\" name=\"pct\" value=\"2\"");
    assert_eq!(
        stored_lines(&pool, v1).await,
        older,
        "showing changes nothing"
    );

    let wheat = format!("i{}", k.flour.get());
    let enter = baker
        .htmx_post(
            &format!("{version}/lines/0"),
            &[("part", &wheat), ("pct", "89.2"), ("gewicht", "1661")],
        )
        .await;
    assert_eq!(enter.status, StatusCode::OK, "{}", enter.text);
    enter.shows("id=\"pct-0\" name=\"pct\" value=\"89.2\"");
    assert_eq!(
        stored_lines(&pool, v1).await,
        older,
        "Enter on a field as shown changes nothing"
    );

    let salt = format!("i{}", k.salt.get());
    let typed = baker
        .htmx_post(
            &format!("{version}/lines/3"),
            &[("part", &salt), ("pct", "2,25"), ("gewicht", "1661")],
        )
        .await;
    assert_eq!(typed.status, StatusCode::OK, "{}", typed.text);
    typed.shows("id=\"pct-3\" name=\"pct\" value=\"2.3\"");
    let lines = stored_lines(&pool, v1).await;
    assert_eq!(lines[3].pct.thousandths(), 2_300);
    assert_eq!(&lines[..3], &older[..3], "other lines keep what they had");

    let rye_part = format!("i{}", rye.get());
    baker
        .htmx_post(
            &format!("{version}/lines/1"),
            &[("part", &rye_part), ("gram", "180"), ("gewicht", "1661")],
        )
        .await;
    let flour: Vec<u32> = stored_lines(&pool, v1).await[..2]
        .iter()
        .map(|l| l.pct.thousandths())
        .collect();
    assert_eq!(flour.iter().sum::<u32>(), 100_000);
    assert!(flour.iter().all(|p| p % 100 == 0), "{flour:?}");
}

/// ADR 0053, "Rounding": a line that is not flour keeps two decimals below 1%.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_line_below_one_percent_shows_and_saves_two_decimals(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let rye = ingredient(&pool, "Roggebloem", IngredientRole::Flour).await;
    let yeast = ingredient(&pool, "Gist", IngredientRole::Other).await;
    let i = LinePart::Ingredient;
    let older = vec![
        line(i(k.flour), 99_500),
        line(i(rye), 500),
        line(i(k.water), 68_000),
        line(i(k.salt), 2_000),
        line(i(yeast), 244),
    ];
    let (bread, v1) = draft_with(&pool, "Grootbrood", older.clone()).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(bread, v1);
    let pcts =
        |lines: Vec<LineInput>| -> Vec<u32> { lines.iter().map(|l| l.pct.thousandths()).collect() };

    // 5 kg of flour: 8512 g of dough.
    let page = baker.get(&format!("{version}/edit?gewicht=8512")).await;
    page.shows("id=\"pct-4\" name=\"pct\" value=\"0.24\"");
    page.shows("id=\"gram-4\" name=\"gram\" value=\"12\"");
    page.shows("id=\"pct-1\" name=\"pct\" value=\"0.5\"");
    let shown = baker.get(&format!("{version}?gewicht=8512")).await;
    shown.shows("<td class=\"recipe-pct\">0.24%</td>");

    let yeast_part = format!("i{}", yeast.get());
    let set = |field: &'static str, value: &'static str| {
        let (baker, version, part) = (&baker, &version, &yeast_part);
        async move {
            let reply = baker
                .htmx_post(
                    &format!("{version}/lines/4"),
                    &[("part", part.as_str()), (field, value), ("gewicht", "8512")],
                )
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
            reply
        }
    };
    set("pct", "0.24").await;
    assert_eq!(
        stored_lines(&pool, v1).await,
        older,
        "Enter on a field as shown changes nothing"
    );
    for (typed, stored, value) in [
        ("0,245", 250, "0.25"),
        ("0.05", 50, "0.05"),
        ("0,004", 10, "0.01"),
        ("0,2", 200, "0.2"),
        ("0,994", 990, "0.99"),
        ("0,995", 1_000, "1"),
        ("1,04", 1_000, "1"),
        ("1,05", 1_100, "1.1"),
        ("0,24", 240, "0.24"),
    ] {
        let reply = set("pct", typed).await;
        reply.shows(&format!("id=\"pct-4\" name=\"pct\" value=\"{value}\""));
        assert_eq!(
            pcts(stored_lines(&pool, v1).await),
            vec![99_500, 500, 68_000, 2_000, stored],
            "{typed}"
        );
    }

    // 15 g at 8512 g of dough is 0.3% of the flour; 12 g is 0.24%, not 0.2%.
    set("gram", "15").await;
    assert_eq!(pcts(stored_lines(&pool, v1).await)[4], 300);
    let reply = set("gram", "12").await;
    reply.shows("id=\"pct-4\" name=\"pct\" value=\"0.24\"");
    reply.shows("id=\"gram-4\" name=\"gram\" value=\"12\"");
    assert_eq!(pcts(stored_lines(&pool, v1).await)[4], 240);

    let added = baker
        .post(
            &format!("{version}/lines"),
            &[("part", &yeast_part), ("pct", "0,125"), ("gewicht", "8512")],
        )
        .await;
    assert_eq!(added.status, StatusCode::SEE_OTHER, "{}", added.text);
    assert_eq!(pcts(stored_lines(&pool, v1).await)[5], 130);

    // Flour stays in steps of 0.1% and at exactly 100%.
    let rye_part = format!("i{}", rye.get());
    let reply = baker
        .htmx_post(
            &format!("{version}/lines/1"),
            &[("part", &rye_part), ("pct", "0,24"), ("gewicht", "8512")],
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text);
    reply.shows("id=\"pct-1\" name=\"pct\" value=\"0.2\"");
    assert_eq!(
        pcts(stored_lines(&pool, v1).await),
        vec![99_800, 200, 68_000, 2_000, 240, 130]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_version_starts_at_700_grams_of_dough(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let (recipe, version) = draft_with(
        &pool,
        "Proefbrood",
        vec![
            line(LinePart::Ingredient(k.flour), 100_000),
            line(LinePart::Ingredient(k.water), 75_000),
        ],
    )
    .await;
    let page = baker.get(&version_path(recipe, version)).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows(&english_with("recipe-lines-caption", &[("grams", "700")]));
    page.shows("<td class=\"recipe-grams\">400</td>");
    page.shows("<td class=\"recipe-grams\">300</td>");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_saved_dough_weight_opens_the_version_and_fills_a_new_product(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let (recipe, version) = draft_with(
        &pool,
        "Proefbrood",
        vec![
            line(LinePart::Ingredient(k.flour), 100_000),
            line(LinePart::Ingredient(k.water), 75_000),
        ],
    )
    .await;
    let path = format!("/staff/recipes/{}", recipe.get());
    baker
        .get(&path)
        .await
        .shows("id=\"dough_weight\" name=\"dough_weight\" value=\"\"");

    let saved = baker
        .htmx_post(
            &format!("{path}/veld/dough_weight"),
            &[("dough_weight", "875")],
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text);
    saved.shows("id=\"dough_weight\" name=\"dough_weight\" value=\"875\"");
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        store::get(&mut conn, recipe)
            .await
            .expect("recipe")
            .dough_g_per_piece,
        Some(875)
    );
    drop(conn);

    let page = baker.get(&version_path(recipe, version)).await;
    page.shows(&english_with("recipe-lines-caption", &[("grams", "875")]));
    page.shows("<td class=\"recipe-grams\">500</td>");
    page.shows("<td class=\"recipe-grams\">375</td>");
    baker
        .get(&format!("{}/edit", version_path(recipe, version)))
        .await
        .shows("id=\"gewicht\" name=\"gewicht\" value=\"875\"");
    baker
        .get(&format!(
            "{}/edit?gewicht=1400",
            version_path(recipe, version)
        ))
        .await
        .shows("id=\"gewicht\" name=\"gewicht\" value=\"1400\"");

    baker
        .get(&format!("/staff/products/new?recept={}", recipe.get()))
        .await
        .shows("id=\"dough_weight\" name=\"dough_weight\" value=\"875\"");

    let refused = baker
        .htmx_post(
            &format!("{path}/veld/dough_weight"),
            &[("dough_weight", "veel")],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows("id=\"toast-veld-dough_weight\" role=\"alert\"");
    refused.shows(&english("recipe-dough-weight-error"));
    refused.shows("value=\"veel\"");
    let plain = baker
        .post(
            &format!("{path}/veld/dough_weight"),
            &[("dough_weight", "0")],
        )
        .await;
    assert_eq!(plain.status, StatusCode::UNPROCESSABLE_ENTITY);
    plain.shows(&english("recipe-dough-weight-error"));

    baker
        .post(
            &format!("{path}/veld/dough_weight"),
            &[("dough_weight", " ")],
        )
        .await
        .redirects_to(&path);
    baker
        .get(&version_path(recipe, version))
        .await
        .shows(&english_with("recipe-lines-caption", &[("grams", "700")]));
    baker
        .get(&format!("/staff/products/new?recept={}", recipe.get()))
        .await
        .shows("id=\"dough_weight\" name=\"dough_weight\" value=\"\"");

    let counter = client(&app, "Toonbank Tineke", Role::Counter).await;
    let forbidden = counter
        .post(
            &format!("{path}/veld/dough_weight"),
            &[("dough_weight", "900")],
        )
        .await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_recipe_page_shows_the_version_in_use(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let mut conn = pool.acquire().await.expect("conn");
    let seen = recipes::method::stamp(
        &recipes::method::method(&mut conn, k.dough_v1)
            .await
            .expect("method"),
    );
    recipes::method::set_kind(&mut conn, k.dough_v1, &seen, recipes::MethodKind::Steps)
        .await
        .expect("steps");
    let seen = recipes::method::stamp(
        &recipes::method::method(&mut conn, k.dough_v1)
            .await
            .expect("method"),
    );
    recipes::method::edit_step(
        &mut conn,
        k.dough_v1,
        &seen,
        recipes::StepEdit::Add(recipes::Step {
            name: "Vouwen".to_owned(),
            duration_min: Some(30),
            temperature_c: None,
            notes: String::new(),
        }),
    )
    .await
    .expect("step");
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let page_path = recipe_page(k.dough);
    let v1 = version_path(k.dough, k.dough_v1);

    sqlx::query("UPDATE recipe SET current_version_id = NULL WHERE id = $1")
        .bind(k.dough.get())
        .execute(&pool)
        .await
        .expect("no version in use");

    let newest = baker.get(&format!("{page_path}?gewicht=1770")).await;
    assert_eq!(newest.status, StatusCode::OK);
    newest.shows(&english_with("recipe-version-number", &[("n", "1")]));
    newest.shows(&english("recipe-draft-info"));
    newest.shows(&english("recipe-shown-not-in-use"));
    newest.shows(&english_with("recipe-lines-caption", &[("grams", "1,770")]));
    newest.shows("<td class=\"recipe-grams\">900</td>");
    newest.shows("<td class=\"recipe-grams\">1,770</td>");
    newest.shows(&format!("href=\"{v1}/edit?gewicht=1770\""));
    newest.shows(&format!(
        "hx-get=\"{page_path}?versie={}\"",
        k.dough_v1.get()
    ));
    newest.shows("Vouwen");
    newest.lacks("name=\"gram\"");

    store::freeze(&mut conn, k.dough, k.dough_v1, app.clock.as_ref())
        .await
        .expect("freeze");
    baker
        .post(&format!("{v1}/current"), &[])
        .await
        .redirects_to(&format!("{v1}?opgeslagen=1"));
    let draft = store::new_version(&mut conn, k.dough)
        .await
        .expect("draft")
        .id;
    let salt = format!("i{}", k.salt.get());
    baker
        .post(
            &format!("{}/lines/2", version_path(k.dough, draft)),
            &[("part", &salt), ("pct", "3"), ("gewicht", "1770")],
        )
        .await;
    assert_eq!(
        stored_lines(&pool, draft).await[2].pct,
        Pct::from_thousandths(3_000)
    );

    let in_use = baker.get(&format!("{page_path}?gewicht=1770")).await;
    in_use.shows(&english_with(
        "recipe-frozen-info",
        &[("date", "1 Dec 2026")],
    ));
    in_use.shows(&english_with("recipe-shown-in-use", &[("n", "1")]));
    in_use.lacks(&english("recipe-shown-not-in-use"));
    in_use.shows(&english("recipe-edit-new-version"));
    in_use.shows("<td class=\"recipe-grams\">20</td>");
    in_use.lacks("<td class=\"recipe-grams\">30</td>");
    in_use.lacks(&format!("href=\"{v1}/edit"));
    in_use.shows(&english("recipe-versions"));

    let pinned = baker
        .htmx_get(&format!("{page_path}?versie={}&gewicht=1770", draft.get()))
        .await;
    pinned.shows(&english_with("recipe-version-number", &[("n", "2")]));
    pinned.shows(&english_with("recipe-shown-other-in-use", &[("n", "1")]));
    pinned.shows("<td class=\"recipe-grams\">30</td>");
    pinned.shows(&format!("hx-get=\"{page_path}?versie={}\"", draft.get()));

    let start = baker
        .send(
            Request::get(format!(
                "{page_path}?versie={}&start=08%3A00",
                k.dough_v1.get()
            ))
            .header(COOKIE, &baker.cookie)
            .header("hx-request", "true")
            .header("hx-target", "werkwijze")
            .header(
                "hx-current-url",
                format!("http://localhost{page_path}?versie=99&gewicht=1770"),
            )
            .body(Body::empty())
            .expect("request"),
        )
        .await;
    assert_eq!(
        start
            .headers
            .get("hx-replace-url")
            .map(|v| v.to_str().expect("ascii")),
        Some(
            format!(
                "{page_path}?gewicht=1770&versie={}&start=08%3A00",
                k.dough_v1.get()
            )
            .as_str()
        )
    );
    start.shows("08:00");
    start.shows("Vouwen");

    let product: i64 = sqlx::query_scalar(
        "INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            recipe_id)
        VALUES ('Desembrood', 550, 9, 800, 885, $1) RETURNING id",
    )
    .bind(k.dough.get())
    .fetch_one(&pool)
    .await
    .expect("product");
    let pieces = baker
        .htmx_get(&format!("{page_path}?stuks=2&product={product}"))
        .await;
    pieces.shows("<div id=\"receptuur-regels\" data-grams=\"1770\">");
    pieces.shows("<td class=\"recipe-grams\">900</td>");

    sqlx::query("UPDATE recipe SET dough_g_per_piece = 885 WHERE id = $1")
        .bind(k.dough.get())
        .execute(&pool)
        .await
        .expect("dough weight");
    baker
        .get(&page_path)
        .await
        .shows(&english_with("recipe-lines-caption", &[("grams", "885")]));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_names_its_flour_and_warns_about_its_allergens(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    {
        let mut conn = pool.acquire().await.expect("conn");
        ingredients::change(&mut conn, k.flour, |current| IngredientInput {
            allergens: BTreeSet::from([Allergen::CerealsContainingGluten, Allergen::SesameSeeds]),
            ..current.input()
        })
        .await
        .expect("flour allergens");
    }

    let page = baker.get(&ingredient_page(k.salt)).await;
    page.shows("<div id=\"starter-flour\"></div>");
    page.lacks(&field_path(k.salt, "starter_flour"));

    let starter = baker
        .htmx_post(
            &field_path(k.salt, "role"),
            &[("role", "starter"), ("hydration", "100")],
        )
        .await;
    assert_eq!(starter.status, StatusCode::OK, "{}", starter.text);
    starter.shows("<div id=\"starter-flour\" hx-swap-oob=\"true\">");
    starter.shows(&format!(
        "action=\"{}\"",
        field_path(k.salt, "starter_flour")
    ));
    starter.shows(&format!(
        "<option value=\"{}\">Tarwebloem</option>",
        k.flour.get()
    ));
    starter.lacks(&format!(
        "<option value=\"{}\">Water</option>",
        k.water.get()
    ));

    let fed = baker
        .htmx_post(
            &field_path(k.salt, "starter_flour"),
            &[("starter_flour", &k.flour.get().to_string())],
        )
        .await;
    assert_eq!(fed.status, StatusCode::OK, "{}", fed.text);
    fed.shows(&format!(
        "<option value=\"{}\" selected>Tarwebloem</option>",
        k.flour.get()
    ));
    let warning = english_with(
        "ingredient-starter-flour-allergens",
        &[
            ("flour", "Tarwebloem"),
            (
                "allergens",
                &[
                    english("allergen-cereals_containing_gluten"),
                    english("allergen-sesame_seeds"),
                ]
                .join(", "),
            ),
        ],
    );
    fed.shows(&warning);
    fed.shows("<div id=\"starter-flour-warning\" hx-swap-oob=\"true\">");
    assert_eq!(
        stored_ingredient(&pool, k.salt).await.starter_flour,
        Some(k.flour)
    );
    let page = baker.get(&ingredient_page(k.salt)).await;
    page.shows(&warning);
    let wetter = baker
        .htmx_post(
            &field_path(k.salt, "role"),
            &[("role", "starter"), ("hydration", "90")],
        )
        .await;
    assert_eq!(wetter.status, StatusCode::OK, "{}", wetter.text);
    wetter.lacks("<div id=\"starter-flour\" hx-swap-oob");
    wetter.shows(&warning);

    let ticked = baker
        .htmx_post(
            &field_path(k.salt, "allergens"),
            &[("allergen_cereals_containing_gluten", "ja")],
        )
        .await;
    assert_eq!(ticked.status, StatusCode::OK, "{}", ticked.text);
    ticked.shows(&english_with(
        "ingredient-starter-flour-allergens",
        &[
            ("flour", "Tarwebloem"),
            ("allergens", &english("allergen-sesame_seeds")),
        ],
    ));
    let salt = stored_ingredient(&pool, k.salt).await;
    assert_eq!(
        salt.allergens,
        BTreeSet::from([Allergen::CerealsContainingGluten]),
        "the starter keeps its own allergens"
    );
    let all = baker
        .htmx_post(
            &field_path(k.salt, "allergens"),
            &[
                ("allergen_cereals_containing_gluten", "ja"),
                ("allergen_sesame_seeds", "ja"),
            ],
        )
        .await;
    all.shows("<div id=\"starter-flour-warning\" hx-swap-oob=\"true\"></div>");

    let water = baker
        .htmx_post(
            &field_path(k.salt, "starter_flour"),
            &[("starter_flour", &k.water.get().to_string())],
        )
        .await;
    assert_eq!(
        water.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        water.text
    );
    water.shows(&english("ingredient-error-starter-flour"));
    assert_eq!(
        stored_ingredient(&pool, k.salt).await.starter_flour,
        Some(k.flour)
    );

    let no_longer_flour = baker
        .htmx_post(&field_path(k.flour, "role"), &[("role", "other")])
        .await;
    assert_eq!(
        no_longer_flour.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        no_longer_flour.text
    );
    no_longer_flour.shows(&english("ingredient-error-role-starter-flour"));

    let cleared = baker
        .htmx_post(
            &field_path(k.salt, "starter_flour"),
            &[("starter_flour", "")],
        )
        .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.text);
    assert_eq!(stored_ingredient(&pool, k.salt).await.starter_flour, None);

    baker
        .htmx_post(
            &field_path(k.salt, "starter_flour"),
            &[("starter_flour", &k.flour.get().to_string())],
        )
        .await;
    let other = baker
        .htmx_post(&field_path(k.salt, "role"), &[("role", "other")])
        .await;
    assert_eq!(other.status, StatusCode::OK, "{}", other.text);
    other.shows("<div id=\"starter-flour\" hx-swap-oob=\"true\"></div>");
    other.shows("<div id=\"starter-flour-warning\" hx-swap-oob=\"true\"></div>");
    assert_eq!(stored_ingredient(&pool, k.salt).await.starter_flour, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn small_lines_show_in_tenths_of_a_gram(pool: PgPool) {
    let app = app(pool.clone());
    let k = kitchen(&pool).await;
    desembrood(&pool, &k).await;
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let version = version_path(k.dough, k.dough_v1);
    // 90 g over 177%: flour 45.8, water 33.1, salt 1.02, levain 10.2 of 5.1 flour and water.
    let page = baker.get(&format!("{version}?gewicht=90&open=3")).await;
    let cell = |grams: &str| format!("<td class=\"recipe-grams\">{grams}</td>");
    for shown in ["46", "33", "1.0", "10.2", "5.1"] {
        page.shows(&cell(shown));
    }
    page.lacks(&cell("1"));
    page.lacks(&cell("10"));
    page.shows(&cell("90"));
    page.lacks(&english("recipe-warning-under-tenth"));
}
