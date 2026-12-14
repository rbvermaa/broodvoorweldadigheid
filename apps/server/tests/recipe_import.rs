//! Recipe import from photos (F20, ADR 0061): upload, reading in the background against
//! a fake model, the review, and the draft recipe it creates.
#![forbid(unsafe_code)]
#![cfg(feature = "ai")]

mod support;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use auth::{NewStaff, Role};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::post;
use db::PgPool;
use domain::{AiTaskId, Clock, RecipeId};
use i18n::{FluentArgs, Translator};
use jiff::SignedDuration;
use recipes::recipes as store;
use recipes::{IngredientInput, IngredientRole, LinePart, Method, Pct, ingredients};
use server::AppState;
use server::ai_reader::Reader;
use server::config::Config;
use support::signed_in_at;
use testkit::FakeClock;
use tower::ServiceExt;

const NOW: &str = "2026-12-04T08:58:00Z";

/// A 1×1 transparent PNG: a synthetic photo, no real data.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// What the fake model read: a loaf with grams written canonically.
const READ: &str = r#"{
    "name": "Fotobrood",
    "kind": "brood",
    "dough_weight_g": null,
    "lines": [
        {"text": "400 g tarwebloem", "name": "tarwebloem", "amount": "400", "unit": "g", "role_hint": "flour", "section": null},
        {"text": "100 g roggebloem", "name": "roggebloem", "amount": "100", "unit": "g", "role_hint": "flour", "section": null},
        {"text": "350 g water", "name": "water", "amount": "350", "unit": "g", "role_hint": "water", "section": null},
        {"text": "1 el honing", "name": "honing", "amount": "1", "unit": "el", "role_hint": "other", "section": null}
    ],
    "steps": ["Alles mengen", "Bakken op 230 graden"],
    "notes": null
}"#;

fn completion(content: &str) -> String {
    serde_json::json!({
        "model": "fake-vl",
        "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
    })
    .to_string()
}

/// An OpenAI-compatible server that answers with canned replies, in order.
struct FakeModel {
    url: String,
}

async fn fake_model(replies: Vec<(u16, String)>) -> FakeModel {
    let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let replies = Arc::clone(&replies);
            async move {
                let (status, body) = replies
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop_front()
                    .unwrap_or((500, "no reply left".to_owned()));
                (
                    StatusCode::from_u16(status).expect("status"),
                    [(CONTENT_TYPE, "application/json")],
                    body,
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let url = format!("http://{}", listener.local_addr().expect("addr"));
    tokio::spawn(async move { axum::serve(listener, app).await });
    FakeModel { url }
}

struct App {
    router: Router,
    pool: PgPool,
    clock: Arc<FakeClock>,
}

fn reader(url: &str) -> Reader {
    let providers = ai::Providers::from_vars(|name| match name {
        "AI_BASE_URL" => Some(url.to_owned()),
        "AI_MODEL" => Some("fake-vl".to_owned()),
        "AI_TIMEOUT_SECS" => Some("5".to_owned()),
        _ => None,
    })
    .expect("providers");
    Reader::new(providers)
}

fn app(pool: PgPool, model: Option<&FakeModel>) -> App {
    let config = Config::from_lookup(|key| {
        (key == "DATABASE_URL").then(|| "postgres://unused/db".to_string())
    })
    .expect("config");
    let clock = Arc::new(FakeClock::new(NOW.parse().expect("now")));
    let mut state = AppState::new(
        pool.clone(),
        Translator::dutch().expect("Dutch texts"),
        config,
    )
    .with_clock(clock.clone());
    if let Some(model) = model {
        state = state.with_ai(reader(&model.url));
    }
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

fn escaped(text: &str) -> String {
    text.replace('&', "&#38;")
        .replace('<', "&#60;")
        .replace('>', "&#62;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    #[track_caller]
    fn shows(&self, text: &str) {
        let page = self.text();
        assert!(page.contains(text), "expected {text:?} in:\n{page}");
    }

    #[track_caller]
    fn shows_text(&self, text: &str) {
        self.shows(&escaped(text));
    }

    #[track_caller]
    fn lacks(&self, text: &str) {
        assert!(!self.text().contains(text), "unexpected {text:?}");
    }

    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map(|v| v.to_str().expect("ascii"))
            .unwrap_or_default()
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

const BOUNDARY: &str = "----bvw-test-boundary";

/// A multipart body with the "Read with" choice and one `photos` part per file.
fn multipart(read_with: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut body = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"read_with\"\r\n\r\n{read_with}\r\n"
    )
    .into_bytes();
    for (name, bytes) in files {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"photos\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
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
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
            .await
            .expect("body")
            .to_vec();
        Reply {
            status,
            headers,
            bytes,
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
        let body = all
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

    /// The upload as htmx sends it: multipart, with the CSRF token in the header.
    async fn upload(&self, files: &[(&str, &[u8])]) -> Reply {
        self.upload_with("local", files).await
    }

    async fn upload_with(&self, read_with: &str, files: &[(&str, &[u8])]) -> Reply {
        self.send(
            Request::post("/staff/recipes/import")
                .header(COOKIE, &self.cookie)
                .header(
                    CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .header("hx-request", "true")
                .header("x-csrf-token", &self.token)
                .body(Body::from(multipart(read_with, files)))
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

/// The task an upload redirected to.
fn uploaded(reply: &Reply) -> AiTaskId {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    let target = reply.header("hx-redirect");
    let id = target
        .strip_prefix("/staff/recipes/import/")
        .unwrap_or_else(|| panic!("redirect to a task, got {target:?}: {}", reply.text()));
    AiTaskId::new(id.parse().expect("task id"))
}

async fn wait_until_read(pool: &PgPool, task: AiTaskId) -> ai::tasks::Task {
    for _ in 0..200 {
        let mut conn = pool.acquire().await.expect("conn");
        let stored = ai::tasks::get(&mut conn, task).await.expect("task");
        if matches!(
            stored.status,
            ai::tasks::Status::Done | ai::tasks::Status::Failed
        ) {
            return stored;
        }
        drop(conn);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the task was not read in time");
}

async fn flour(pool: &PgPool, name: &str) -> recipes::Ingredient {
    let mut conn = pool.acquire().await.expect("conn");
    ingredients::create(
        &mut conn,
        &IngredientInput {
            name: name.to_owned(),
            label_name: String::new(),
            role: IngredientRole::Flour,
            hydration: None,
            supplier_name: String::new(),
            allergens: [domain::Allergen::CerealsContainingGluten].into(),
        },
    )
    .await
    .expect("ingredient")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_a_model_the_chat_apps_read_and_an_empty_recipe_is_offered(pool: PgPool) {
    let app = app(pool, None);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let page = baker.get("/staff/recipes/import").await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows_text(&english("import-no-model"));
    page.shows("href=\"/staff/recipes/new\"");
    page.shows("<option value=\"claude-app\" selected>");
    page.shows("<option value=\"gemini-app\">");
    page.lacks("<option value=\"local\"");
    baker
        .get("/staff/recipes")
        .await
        .shows("href=\"/staff/recipes/import\"");

    let refused = baker.upload(&[("a.png", PNG)]).await;
    refused.shows_text(&english("import-error-read-with"));
}

/// What a chat app answers: prose around a fenced JSON block.
fn chat_answer() -> String {
    format!("Here is the recipe:\n\n```json\n{READ}\n```\n\nEnjoy baking!")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_chat_app_answer_is_pasted_back_and_reviewed(pool: PgPool) {
    let app = app(pool.clone(), None);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let task = uploaded(
        &baker
            .upload_with("claude-app", &[("recept.png", PNG)])
            .await,
    );
    let path = format!("/staff/recipes/import/{}", task.get());
    let waiting = baker.get(&path).await;
    waiting.lacks("hx-trigger=\"every 2s\"");
    waiting.shows_text(&english("import-paste-title"));
    waiting.shows("data-copy=\"import-prompt\"");
    waiting.shows_text("Read the recipe in the attached photos.");
    waiting.shows("href=\"https://claude.ai/new\"");
    waiting.shows(&format!("action=\"{path}/paste\""));
    waiting.shows("name=\"app\" value=\"claude-app\"");

    let refused = baker
        .post(
            &format!("{path}/paste"),
            &[
                ("app", "claude-app"),
                ("answer", "Sorry, I cannot read it."),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows_text(&english("import-paste-no-json"));
    refused.shows_text(&ai::recipe::PasteError::NoJson.fix());
    refused.shows("data-copy=\"import-fix\"");
    refused.shows_text("Sorry, I cannot read it.");

    let pasted = baker
        .post(
            &format!("{path}/paste"),
            &[("app", "claude-app"), ("answer", &chat_answer())],
        )
        .await;
    assert_eq!(pasted.status, StatusCode::SEE_OTHER, "{}", pasted.text());
    assert_eq!(pasted.header(LOCATION.as_str()), path);
    let review = baker.get(&path).await;
    review.shows_text(&english("import-review"));
    review.shows("value=\"Fotobrood\"");
    let mut conn = app.pool.acquire().await.expect("conn");
    let stored = ai::tasks::get(&mut conn, task).await.expect("task");
    assert_eq!(stored.model, "claude-app (pasted)");
    assert_eq!(stored.raw_output, Some(chat_answer()));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_chat_app_import_can_be_read_by_another_reader(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(
        &baker
            .upload_with("claude-app", &[("recept.png", PNG)])
            .await,
    );
    let path = format!("/staff/recipes/import/{}", task.get());
    let stored = |pool: PgPool| async move {
        let mut conn = pool.acquire().await.expect("conn");
        ai::tasks::get(&mut conn, task).await.expect("task")
    };

    let waiting = baker.get(&path).await;
    waiting.shows(&format!("action=\"{path}/switch\""));
    waiting.shows_text(&english("import-switch"));
    waiting.shows("<option value=\"local\"");

    let to_gemini = baker
        .post(&format!("{path}/switch"), &[("read_with", "gemini-app")])
        .await;
    assert_eq!(to_gemini.status, StatusCode::SEE_OTHER);
    assert_eq!(to_gemini.header(LOCATION.as_str()), path);
    assert_eq!(stored(pool.clone()).await.model, "gemini-app (pasted)");
    let stale_tab = baker
        .post(
            &format!("{path}/paste"),
            &[("app", "claude-app"), ("answer", &chat_answer())],
        )
        .await;
    assert_eq!(stale_tab.header(LOCATION.as_str()), path);
    assert_eq!(
        stored(pool.clone()).await.status,
        ai::tasks::Status::Pending,
        "a paste from the Claude form does not finish a Gemini task"
    );
    baker
        .get(&path)
        .await
        .shows("href=\"https://gemini.google.com/app\"");

    let to_model = baker
        .post(&format!("{path}/switch"), &[("read_with", "local")])
        .await;
    assert_eq!(to_model.header(LOCATION.as_str()), path);
    let read = wait_until_read(&pool, task).await;
    assert_eq!(read.status, ai::tasks::Status::Done);
    assert!(read.model.starts_with("local:"), "{}", read.model);

    let again = baker
        .post(&format!("{path}/switch"), &[("read_with", "claude-app")])
        .await;
    assert_eq!(again.header(LOCATION.as_str()), path);
    assert_eq!(
        stored(pool.clone()).await.model,
        read.model,
        "a task that was read keeps its reader"
    );

    let images: Vec<(i64, Vec<u8>)> = sqlx::query_as("SELECT ai_task_id, bytes FROM ai_task_image")
        .fetch_all(&pool)
        .await
        .expect("images");
    assert_eq!(
        images,
        [(task.get(), PNG.to_vec())],
        "the same photos, once"
    );
    let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_task")
        .fetch_one(&pool)
        .await
        .expect("tasks");
    assert_eq!(tasks, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn settings_mark_the_models_that_are_not_set_up(pool: PgPool) {
    let model = fake_model(Vec::new()).await;
    let app = app(pool, Some(&model));
    let owner = client(&app, "Eigenaar Eva", Role::Owner).await;

    let page = owner.get("/staff/settings").await;
    page.shows(&format!(
        ">{}</option>",
        english("settings-import-provider-local")
    ));
    page.shows_text(&format!(
        "{} {}",
        english("settings-import-provider-claude"),
        english("settings-import-provider-not-set-up")
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_recipe_roles_import_or_see_the_photos(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let counter = client(&app, "Toonbank Tess", Role::Counter).await;

    assert_eq!(
        counter.get("/staff/recipes/import").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter.upload(&[("a.png", PNG)]).await.status,
        StatusCode::FORBIDDEN
    );
    let task = uploaded(&baker.upload(&[("a.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    assert_eq!(counter.get(&path).await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        counter.get(&format!("{path}/photos/0")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        counter.post(&format!("{path}/create"), &[]).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn uploads_are_checked_before_anything_is_stored(pool: PgPool) {
    let model = fake_model(Vec::new()).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let form = baker.get("/staff/recipes/import").await;
    form.shows("accept=\"image/jpeg,image/png,image/webp\"");
    form.shows("hx-encoding=\"multipart/form-data\"");
    baker
        .get("/staff/recipes")
        .await
        .shows("href=\"/staff/recipes/import\"");

    let none = baker.upload(&[]).await;
    none.shows_text(&english("import-error-none"));

    let heic = baker
        .upload(&[("IMG_0001.HEIC", b"\0\0\0\x18ftypheic")])
        .await;
    heic.shows_text(&english_with(
        "import-error-type",
        &[("name", "IMG_0001.HEIC")],
    ));

    let seven: Vec<(&str, &[u8])> = (0..7).map(|_| ("a.png", PNG)).collect();
    let too_many = baker.upload(&seven).await;
    too_many.shows_text(&english_with("import-error-too-many", &[("max", "6")]));

    let mut big = PNG.to_vec();
    big.resize(10 * 1024 * 1024 + 1, 0);
    let too_large = baker.upload(&[("groot.png", &big)]).await;
    too_large.shows_text(&english_with(
        "import-error-too-large",
        &[("name", "groot.png"), ("mb", "10")],
    ));

    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_task")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(stored, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_paste_box_waits_for_the_script(pool: PgPool) {
    let model = fake_model(Vec::new()).await;
    let app = app(pool, Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let form = baker.get("/staff/recipes/import").await;
    form.shows(
        "id=\"import-clip\" hidden data-import-clip data-max=\"6\" data-max-bytes=\"10485760\"",
    );
    form.shows(
        "contenteditable=\"true\" role=\"textbox\" inputmode=\"none\" aria-labelledby=\"import-clip-label\"",
    );
    form.shows("hx-disabled-elt=\"find button[type=submit]\"");
    form.shows(&format!(
        "<p class=\"import-uploading htmx-indicator\" role=\"status\" data-import-uploading='{}'>",
        escaped(&english("import-uploading"))
    ));
    form.shows("<span data-import-uploading-text></span></p>");
    form.shows_text(&english("import-clip"));
    form.shows_text(&english("import-clip-hint"));
    form.shows_text(&english("import-clip-remove-all"));
    form.shows_text(&english_with("import-clip-full", &[("max", "6")]));
    form.shows_text(&english_with("import-clip-too-large", &[("mb", "10")]));
    for n in ["1", "6"] {
        form.shows_text(&english_with("import-clip-page", &[("n", n)]));
        form.shows_text(&english_with("import-clip-added", &[("n", n)]));
    }
    form.lacks(&english_with("import-clip-page", &[("n", "7")]));
    assert_eq!(form.text().matches("data-import-clip-page ").count(), 6);

    let refused = baker.upload(&[]).await;
    refused.shows("id=\"import-clip\" hidden");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_refused_upload_keeps_who_reads(pool: PgPool) {
    let model = fake_model(Vec::new()).await;
    let app = app(pool, Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let seven: Vec<(&str, &[u8])> = (0..7).map(|_| ("a.png", PNG)).collect();
    let heic: &[(&str, &[u8])] = &[("IMG_0001.HEIC", b"\0\0\0\x18ftypheic")];
    for files in [&seven[..], heic, &[]] {
        let refused = baker.upload_with("gemini-app", files).await;
        refused.shows("<option value=\"gemini-app\" selected>");
        refused.lacks("<option value=\"local\" selected>");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn photos_are_read_reviewed_and_made_into_one_draft(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let tarwe = flour(&pool, "Tarwebloem").await;
    let spelt = flour(&pool, "Speltbloem").await;

    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    let read = wait_until_read(&pool, task).await;
    assert_eq!(read.status, ai::tasks::Status::Done, "{:?}", read.error);
    assert_eq!(read.answered_model.as_deref(), Some("local:fake-vl"));

    let review = baker.get(&path).await;
    assert_eq!(review.status, StatusCode::OK);
    review.lacks("hx-trigger=\"every 2s\"");
    review.shows_text(&english("import-review"));
    review.shows("value=\"Fotobrood\"");
    review.shows_text("400 g tarwebloem");
    assert!(selected_ingredient(&review.text(), 0, &tarwe).contains("data-role=\"Flour\""));
    review.shows_text(&english("import-line-new"));
    review.shows_text(&english("import-warn-no-match"));
    review.shows_text(&english_with("import-warn-not-a-weight", &[("unit", "el")]));
    review.shows_text(&english("import-line-left-out"));
    review.shows_text(&english_with("import-total", &[("grams", "850")]));
    review.shows_text(&english_count("import-total-uncounted", 1));
    review.shows("1. Alles mengen\n2. Bakken op 230 graden");
    review.shows(&format!("href=\"{path}/photos/0\""));

    let photo = baker.get(&format!("{path}/photos/0")).await;
    assert_eq!(photo.status, StatusCode::OK);
    assert_eq!(photo.header(CONTENT_TYPE.as_str()), "image/png");
    assert_eq!(photo.bytes, PNG);

    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Fotobrood"),
                ("kind", "dough"),
                ("line-0", &spelt.id.get().to_string()),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "flour"),
                ("line-2", "new"),
                ("role-2", "water"),
                ("method", "1. Alles mengen\n2. Bakken op 230 graden"),
                ("notes", ""),
            ],
        )
        .await;
    assert_eq!(made.status, StatusCode::SEE_OTHER, "{}", made.text());
    let location = made.header(LOCATION.as_str()).to_owned();
    let id: i64 = location
        .strip_prefix("/staff/recipes/")
        .and_then(|rest| rest.strip_suffix("?nieuw=1&gewicht=850"))
        .expect("recipe page")
        .parse()
        .expect("id");
    let recipe_id = RecipeId::new(id);

    let mut conn = pool.acquire().await.expect("conn");
    let versions = store::versions(&mut conn, recipe_id)
        .await
        .expect("versions");
    assert_eq!(versions.len(), 1);
    assert!(!versions[0].is_frozen(), "an import never freezes");
    let lines = store::lines(&mut conn, versions[0].id)
        .await
        .expect("lines");
    let all = ingredients::list(&mut conn).await.expect("ingredients");
    let named = |part: LinePart| match part {
        LinePart::Ingredient(id) => all.iter().find(|i| i.id == id).expect("ingredient"),
        LinePart::Sub(_) => panic!("no sub-recipes"),
    };
    let shown: Vec<(&str, Pct)> = lines
        .iter()
        .map(|line| (named(line.part).name.as_str(), line.pct))
        .collect();
    assert_eq!(
        shown,
        [
            ("Speltbloem", Pct::from_thousandths(80_000)),
            ("roggebloem", Pct::from_thousandths(20_000)),
            ("water", Pct::from_thousandths(70_000)),
        ]
    );
    let rogge = named(lines[1].part);
    assert!(rogge.allergens.is_empty(), "nothing is approved for it");
    assert_eq!(rogge.role, IngredientRole::Flour);
    assert_eq!(
        recipes::method::method(&mut conn, versions[0].id)
            .await
            .expect("method"),
        Method::Text("1. Alles mengen\n2. Bakken op 230 graden".to_owned())
    );
    let linked = ai::tasks::get(&mut conn, task).await.expect("task");
    assert_eq!(linked.recipe_id, Some(recipe_id));
    let audit: Vec<(String, i64)> =
        sqlx::query_as("SELECT action, entity_id FROM audit_log WHERE entity = 'recipe'")
            .fetch_all(&mut *conn)
            .await
            .expect("audit");
    assert_eq!(audit, [("imported".to_owned(), id)]);
    drop(conn);

    let again = baker
        .post(
            &format!("{path}/create"),
            &[("name", "Fotobrood 2"), ("kind", "dough")],
        )
        .await;
    assert_eq!(again.status, StatusCode::SEE_OTHER);
    assert_eq!(
        again.header(LOCATION.as_str()),
        format!("/staff/recipes/{id}")
    );
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 1, "a second create does nothing");

    let page = baker.get(&format!("/staff/recipes/{id}")).await;
    page.shows_text(&english("recipe-source"));
    page.shows_text(&english_with(
        "recipe-source-import",
        &[
            ("date", "4 Dec 2026"),
            ("who", "Bakker Bas"),
            ("model", "local:fake-vl"),
        ],
    ));
    page.shows(&format!("href=\"{path}/photos/0\""));
    page.shows(&format!("href=\"/staff/recipes/{id}?gewicht=850\""));
    page.shows_text(&english_with("recipe-source-weight", &[("grams", "850")]));
    assert_eq!(
        scaled_grams(&pool, recipe_id, 850).await,
        [400, 100, 350],
        "at the photo's weight every line weighs what was read"
    );
    baker
        .get(&path)
        .await
        .shows_text(&english_with("import-made", &[("recipe", "Fotobrood")]));
}

fn selected_ingredient<'a>(
    page: &'a str,
    line: usize,
    ingredient: &recipes::Ingredient,
) -> &'a str {
    let (_, select) = page
        .split_once(&format!("id=\"line-{line}\""))
        .expect("ingredient field");
    let (select, _) = select.split_once("</select>").expect("end of choices");
    let mut selected = select.split("<option ").skip(1).filter_map(|option| {
        let (attrs, text) = option.split_once('>')?;
        attrs
            .split_ascii_whitespace()
            .any(|attr| attr == "selected")
            .then_some((attrs, text))
    });
    let (attrs, text) = selected.next().expect("selected ingredient");
    assert!(selected.next().is_none(), "multiple choices on line {line}");
    assert!(
        attrs.contains(&format!("value=\"{}\"", ingredient.id.get())),
        "{attrs}"
    );
    assert!(
        text.starts_with(&format!("{}</option>", escaped(&ingredient.name))),
        "{text}"
    );
    attrs
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn f20_english_photo_lines_reuse_the_reviewed_dutch_ingredients(pool: PgPool) {
    let read = r#"{
        "name": "Feestbrood", "kind": "brood", "dough_weight_g": null,
        "lines": [
            {"text":"500 g wheat flour","name":"wheat flour","amount":"500","unit":"g","role_hint":"flour","section":null},
            {"text":"300 g water","name":"water","amount":"300","unit":"g","role_hint":"water","section":null},
            {"text":"80 g raisins","name":"raisins","amount":"80","unit":"g","role_hint":"other","section":null},
            {"text":"120 g almond paste","name":"almond paste","amount":"120","unit":"g","role_hint":"other","section":null}
        ],
        "steps": [], "notes": null
    }"#;
    let model = fake_model(vec![(200, completion(read))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let mut pantry = vec![flour(&pool, "Tarwebloem").await];
    let mut conn = pool.acquire().await.expect("conn");
    for (name, role) in [
        ("Water", IngredientRole::Water),
        ("Rozijnen", IngredientRole::Other),
        ("Amandelspijs", IngredientRole::Other),
    ] {
        let ingredient = ingredients::create(
            &mut conn,
            &IngredientInput {
                name: name.to_owned(),
                label_name: String::new(),
                role,
                hydration: None,
                supplier_name: String::new(),
                allergens: (name == "Amandelspijs")
                    .then_some(domain::Allergen::Nuts)
                    .into_iter()
                    .collect(),
            },
        )
        .await
        .expect("ingredient");
        pantry.push(ingredient);
    }
    drop(conn);
    let path = sections_review(&baker, &pool).await;
    let review = baker.get(&path).await;
    review.shows_text("80 g raisins");
    review.shows_text("120 g almond paste");
    let html = review.text();
    let mut fields = vec![
        ("name".to_owned(), "Feestbrood".to_owned()),
        ("kind".to_owned(), "dough".to_owned()),
    ];
    for (i, ingredient) in pantry.iter().enumerate() {
        let attrs = selected_ingredient(&html, i, ingredient);
        if ingredient.name == "Rozijnen" {
            let (_, terms) = attrs
                .split_once("data-import-terms=\"")
                .expect("search terms");
            let (terms, _) = terms.split_once('"').expect("end of terms");
            assert!(terms.contains("raisins"), "{terms}");
        }
        fields.push((format!("line-{i}"), ingredient.id.get().to_string()));
    }
    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    let mut conn = pool.acquire().await.expect("conn");
    let draft = store::versions(&mut conn, made_recipe(&made))
        .await
        .expect("draft");
    let lines = store::lines(&mut conn, draft[0].id).await.expect("lines");
    let stored: Vec<_> = lines.iter().map(|line| line.part).collect();
    let expected: Vec<_> = pantry
        .iter()
        .map(|item| LinePart::Ingredient(item.id))
        .collect();
    assert_eq!(stored, expected);
    assert_eq!(
        ingredients::list(&mut conn).await.unwrap().len(),
        pantry.len()
    );
}

/// The opening tag of the element with this id.
fn tag_of<'a>(html: &'a str, id: &str) -> &'a str {
    let at = html
        .find(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("no #{id}"));
    let start = html[..at].rfind('<').expect("tag start");
    let end = at + html[at..].find('>').expect("tag end");
    &html[start..=end]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_review_is_a_table_with_a_row_group_per_line(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    flour(&pool, "Tarwebloem").await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let page = baker.get(&path).await.text();
    let table = &page[page
        .find("<table class=\"import-table\"")
        .expect("the table")..];
    let table = &table[..table.find("</table>").expect("its end")];
    let lines: Vec<&str> = table.split("<tbody").skip(1).collect();
    assert_eq!(lines.len(), 4, "one row group per line read");
    for line in &lines[..3] {
        assert!(
            line.split("<input ").skip(1).any(|input| {
                input
                    .split('>')
                    .next()
                    .unwrap()
                    .contains("data-import-search")
            }),
            "{line}"
        );
    }
    assert!(!lines[3].contains("data-import-search"));
    for (i, read) in [
        "400 g tarwebloem",
        "100 g roggebloem",
        "350 g water",
        "1 el honing",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(lines[i].contains(&escaped(read)), "line {i}: {}", lines[i]);
    }
    assert!(
        !table.contains("field-required"),
        "no per-row required labels"
    );

    let existing = tag_of(table, "role-0");
    assert!(existing.contains(" hidden"), "{existing}");
    assert!(lines[0].contains(&format!(
        "data-import-role-text>{}</span>",
        english("ingredient-role-flour")
    )));
    assert!(tag_of(table, "hydration-0").contains(" hidden"));
    let new = tag_of(table, "role-1");
    assert!(!new.contains(" hidden"), "{new}");
    assert!(lines[1].contains("data-import-role-text></span>"));
    assert!(
        tag_of(table, "line-1").contains("aria-labelledby=\"import-col-ingredient import-read-1\"")
    );
    assert!(lines[0].contains(&escaped(&english_with(
        "import-line-grams",
        &[("grams", "400")]
    ))));
    assert!(lines[0].contains("80%"));

    let notes = |line: &str| {
        line.split("<tr class=\"import-notes\">")
            .nth(1)
            .map(str::to_owned)
            .unwrap_or_default()
    };
    assert_eq!(notes(lines[0]), "", "a clean line has no warnings row");
    assert!(notes(lines[1]).contains(&escaped(&english("import-warn-no-match"))));
    assert!(lines[1].contains("class=\"import-flag\"><svg"));
    let honing = notes(lines[3]);
    assert!(lines[3].starts_with(" class=\"import-line import-line-out\""));
    assert!(
        !lines[3].contains("<select"),
        "a line left out has no fields"
    );
    assert!(honing.contains(&escaped(&english("import-line-left-out"))));
    assert!(honing.contains(&escaped(&english_with(
        "import-warn-not-a-weight",
        &[("unit", "el")]
    ))));
    assert!(
        tag_of(table, "line-1").contains("aria-describedby=\"import-warnings-1\""),
        "the select names its warnings"
    );

    let refused = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Fotobrood"),
                ("kind", "dough"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "starter"),
                ("line-2", "new"),
                ("role-2", "water"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let page = refused.text();
    let hydration = tag_of(&page, "hydration-1");
    assert!(!hydration.contains(" hidden"), "{hydration}");
    assert!(hydration.contains("aria-describedby=\"hydration-1-error\""));
    assert!(!tag_of(&page, "role-0").contains(" hidden"));
    assert!(tag_of(&page, "hydration-0").contains(" hidden"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_review_keeps_what_was_typed_when_something_is_missing(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let refused = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Mijn fotobrood"),
                ("kind", "dough"),
                ("line-0", ""),
                ("line-1", "new"),
                ("role-1", "flour"),
                ("line-2", "new"),
                ("role-2", "water"),
            ],
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    refused.shows_text(&english("import-error-choose"));
    refused.shows("value=\"Mijn fotobrood\"");
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(made, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_reading_can_be_tried_again_with_the_same_photos(pool: PgPool) {
    let model = fake_model(vec![
        (503, "model is loading".to_owned()),
        (200, completion(READ)),
    ])
    .await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;

    let first = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", first.get());
    let failed = wait_until_read(&pool, first).await;
    assert_eq!(failed.status, ai::tasks::Status::Failed);

    let page = baker.get(&path).await;
    page.shows_text(&english("import-failed"));
    page.shows("model is loading");
    page.shows(&format!("action=\"{path}/retry\""));
    page.shows("href=\"/staff/recipes/new\"");

    let retried = baker
        .post(&format!("{path}/retry"), &[("read_with", "local")])
        .await;
    assert_eq!(retried.status, StatusCode::SEE_OTHER);
    let second = AiTaskId::new(
        retried
            .header(LOCATION.as_str())
            .strip_prefix("/staff/recipes/import/")
            .expect("task")
            .parse()
            .expect("id"),
    );
    assert_ne!(second, first);
    let done = wait_until_read(&pool, second).await;
    assert_eq!(done.status, ai::tasks::Status::Done);
    let mut conn = pool.acquire().await.expect("conn");
    let photos = ai::tasks::images(&mut conn, second).await.expect("images");
    assert_eq!(photos.len(), 1);
    assert_eq!(photos[0].bytes, PNG);
    assert_eq!(photos[0].filename, "recept.png");
    let old = ai::tasks::get(&mut conn, first).await.expect("old task");
    assert_eq!(old.status, ai::tasks::Status::Failed, "the old one stays");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn reading_polls_and_a_lost_reading_shows_as_failed(pool: PgPool) {
    let app = app(pool.clone(), None);
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let mut conn = pool.acquire().await.expect("conn");
    let task = ai::tasks::create(
        &mut conn,
        app.clock.as_ref(),
        &ai::tasks::NewTask {
            kind: ai::tasks::Kind::RecipeImport,
            model: "fake-vl",
            prompt: "read",
            staff_user_id: None,
        },
        &[ai::tasks::NewImage {
            filename: "recept.png",
            mime: "image/png",
            bytes: PNG,
        }],
    )
    .await
    .expect("task");
    drop(conn);
    let path = format!("/staff/recipes/import/{}", task.get());

    let reading = baker.get(&path).await;
    reading.shows_text(&english("import-reading"));
    reading.shows(&format!("hx-get=\"{path}\" hx-trigger=\"every 2s\""));

    app.clock.advance(SignedDuration::from_hours(1));
    let lost = baker.get(&path).await;
    lost.lacks("hx-trigger=\"every 2s\"");
    lost.shows_text(&english_with(
        "import-failed-reason",
        &[("reason", &english("import-interrupted"))],
    ));
}

async fn draft_pcts(pool: &PgPool, recipe: RecipeId) -> Vec<Pct> {
    let mut conn = pool.acquire().await.expect("conn");
    let versions = store::versions(&mut conn, recipe).await.expect("versions");
    store::lines(&mut conn, versions[0].id)
        .await
        .expect("lines")
        .iter()
        .map(|line| line.pct)
        .collect()
}

fn made_recipe(reply: &Reply) -> RecipeId {
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.text());
    let id = reply
        .header(LOCATION.as_str())
        .strip_prefix("/staff/recipes/")
        .and_then(|rest| rest.split('?').next())
        .expect("recipe page")
        .parse()
        .expect("id");
    RecipeId::new(id)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_line_that_stops_being_flour_is_worked_out_again_from_grams(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Fotobrood"),
                ("kind", "dough"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "other"),
                ("line-2", "new"),
                ("role-2", "water"),
            ],
        )
        .await;
    let recipe = made_recipe(&made);
    assert_eq!(
        draft_pcts(&pool, recipe).await,
        [
            Pct::HUNDRED,
            Pct::from_thousandths(25_000),
            Pct::from_thousandths(87_500),
        ]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_old_answer_with_a_starter_heading_makes_the_starter_its_own_recipe(pool: PgPool) {
    let read = READ.replacen(
        r#""role_hint": "flour", "section": null},
        {"text": "100 g roggebloem""#,
        r#""role_hint": "flour", "section": null},
        {"text": "50 g bloem", "name": "bloem", "amount": "50", "unit": "g", "role_hint": "flour", "section": "Levain"},
        {"text": "100 g roggebloem""#,
        1,
    );
    let read = read.replacen(
        r#"{"text": "1 el honing", "name": "honing", "amount": "1", "unit": "el", "role_hint": "other", "section": null}"#,
        r#"{"text": "100 g levain", "name": "levain", "amount": "100", "unit": "g", "role_hint": "starter", "section": null}"#,
        1,
    );
    assert!(read.contains("\"bloem\"") && read.contains("100 g levain"));
    let model = fake_model(vec![(200, completion(&read))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let page = baker.get(&path).await;
    page.shows_text(&english_with(
        "import-line-sub",
        &[("recipe", "Fotobrood – Levain")],
    ));
    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name-0", "Fotobrood – Levain"),
                ("kind-0", "preferment"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("name", "Fotobrood"),
                ("kind", "dough"),
                ("line-1", "new"),
                ("role-1", "flour"),
                ("line-2", "new"),
                ("role-2", "flour"),
                ("line-3", "new"),
                ("role-3", "water"),
            ],
        )
        .await;
    let recipe = made_recipe(&made);
    assert_eq!(
        draft_pcts(&pool, recipe).await,
        [
            Pct::from_thousandths(80_000),
            Pct::from_thousandths(20_000),
            Pct::from_thousandths(70_000),
            Pct::from_thousandths(20_000),
        ]
    );
    let links = sub_links(&pool, recipe).await;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].0, "Fotobrood – Levain");
    assert_eq!(draft_pcts(&pool, links[0].1).await, [Pct::HUNDRED]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_double_click_opens_the_one_recipe_it_made(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let create = format!("/staff/recipes/import/{}/create", task.get());
    wait_until_read(&pool, task).await;

    let fields = [
        ("name", "Fotobrood"),
        ("kind", "dough"),
        ("line-0", "new"),
        ("role-0", "flour"),
        ("line-1", "new"),
        ("role-1", "flour"),
        ("line-2", "new"),
        ("role-2", "water"),
    ];
    let (first, second) = tokio::join!(baker.post(&create, &fields), baker.post(&create, &fields));
    assert_eq!(made_recipe(&first), made_recipe(&second));
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_levain_recipe_keeps_its_section_lines(pool: PgPool) {
    let read = r#"{"name": "Levain", "kind": "levain", "dough_weight_g": null, "lines": [
        {"text": "50 g bloem", "name": "bloem", "amount": "50", "unit": "g", "role_hint": "flour", "section": "Levain"},
        {"text": "50 g water", "name": "water", "amount": "50", "unit": "g", "role_hint": "water", "section": "Levain"}
    ], "steps": [], "notes": null}"#;
    let model = fake_model(vec![(200, completion(read))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("levain.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Levain"),
                ("kind", "preferment"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "water"),
            ],
        )
        .await;
    let recipe = made_recipe(&made);
    assert_eq!(
        draft_pcts(&pool, recipe).await,
        [Pct::HUNDRED, Pct::HUNDRED]
    );
}

/// The sub-recipe lines of a recipe's draft: the name of the recipe each uses and its id.
async fn sub_links(pool: &PgPool, recipe: RecipeId) -> Vec<(String, RecipeId)> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT r.name, r.id FROM recipe_line l
        JOIN recipe_version v ON v.id = l.sub_recipe_version_id
        JOIN recipe r ON r.id = v.recipe_id
        JOIN recipe_version mine ON mine.id = l.recipe_version_id
        WHERE mine.recipe_id = $1 ORDER BY l.position",
    )
    .bind(recipe.get())
    .fetch_all(pool)
    .await
    .expect("links")
    .into_iter()
    .map(|(name, id)| (name, RecipeId::new(id)))
    .collect()
}

/// A synthetic page with a starter, a dough that uses it, a cinnamon sugar, a schmear that
/// uses the sugar and a note for the tin, in the wire format with sections.
const SECTIONS: &str = r#"{
    "name": "Kaneelbroodjes", "kind": null, "yield_text": "Voor 8 broodjes van 120 gram",
    "dough_weight_g": null,
    "sections": [
        {"title": "DESEM", "kind_hint": "starter", "text": null},
        {"title": "DEEG", "kind_hint": "dough", "text": null},
        {"title": "KANEELSUIKER", "kind_hint": "filling", "text": null},
        {"title": "KANEELBOTER", "kind_hint": "filling", "text": null},
        {"title": "Extra", "kind_hint": "note", "text": "50 g zachte boter (voor de vorm)"}
    ],
    "lines": [
        {"text": "60 g warm water", "name": "warm water", "amount": "60", "unit": "g", "pct": "100", "role_hint": "water", "section": "DESEM", "refers_to": null},
        {"text": "60 g volkoren tarwebloem", "name": "volkoren tarwebloem", "amount": "60", "unit": "g", "pct": "100", "role_hint": "flour", "section": "DESEM", "refers_to": null},
        {"text": "200 g tarwebloem", "name": "tarwebloem", "amount": "200", "unit": "g", "pct": "50", "role_hint": "flour", "section": "DEEG", "refers_to": null},
        {"text": "200 g patentbloem", "name": "patentbloem", "amount": "200", "unit": "g", "pct": "50", "role_hint": "flour", "section": "DEEG", "refers_to": null},
        {"text": "140 g lauw water", "name": "lauw water", "amount": "140", "unit": "g", "pct": "35", "role_hint": "water", "section": "DEEG", "refers_to": null},
        {"text": "120 g gevoede desem (hierboven)", "name": "gevoede desem", "amount": "120", "unit": "g", "pct": "30", "role_hint": "starter", "section": "DEEG", "refers_to": "DESEM"},
        {"text": "100 g suiker", "name": "suiker", "amount": "100", "unit": "g", "pct": "100", "role_hint": "other", "section": "KANEELSUIKER", "refers_to": null},
        {"text": "8 g kaneel", "name": "kaneel", "amount": "8", "unit": "g", "pct": "8", "role_hint": "other", "section": "KANEELSUIKER", "refers_to": null},
        {"text": "120 g zachte boter", "name": "zachte boter", "amount": "120", "unit": "g", "pct": "100", "role_hint": "other", "section": "KANEELBOTER", "refers_to": null},
        {"text": "120 g kaneelsuiker (hierboven)", "name": "kaneelsuiker", "amount": "120", "unit": "g", "pct": "100", "role_hint": "other", "section": "KANEELBOTER", "refers_to": "KANEELSUIKER"}
    ],
    "steps": ["Meng het deeg."],
    "notes": null
}"#;

/// The review form for [`SECTIONS`], every ingredient new. Lines in the form: the starter
/// 0–1, the dough 2–6 (5 uses the starter, 6 adds the schmear), the sugar 7–8, the schmear
/// 9–10 (10 uses the sugar).
fn section_fields(add_schmear: bool) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = [
        ("name-0", "Kaneelbroodjes – Desem"),
        ("kind-0", "preferment"),
        ("name", "Kaneelbroodjes"),
        ("kind", "dough"),
        ("name-2", "Kaneelbroodjes – Kaneelsuiker"),
        ("kind-2", "filling"),
        ("name-3", "Kaneelbroodjes – Kaneelboter"),
        ("kind-3", "filling"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    fields.push(("notes".to_owned(), "Voor 8 broodjes".to_owned()));
    if add_schmear {
        fields.push(("add-3".to_owned(), "ja".to_owned()));
    }
    for (i, role) in [
        (0, "water"),
        (1, "flour"),
        (2, "flour"),
        (3, "flour"),
        (4, "water"),
        (7, "other"),
        (8, "other"),
        (9, "other"),
    ] {
        fields.push((format!("line-{i}"), "new".to_owned()));
        fields.push((format!("role-{i}"), role.to_owned()));
    }
    fields
}

async fn recipe_kind(pool: &PgPool, recipe: RecipeId) -> String {
    sqlx::query_scalar("SELECT kind FROM recipe WHERE id = $1")
        .bind(recipe.get())
        .fetch_one(pool)
        .await
        .expect("kind")
}

async fn imported_sections(
    baker: &Client<'_>,
    pool: &PgPool,
    add_schmear: bool,
) -> (String, RecipeId) {
    let task = uploaded(&baker.upload(&[("kaneel.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(pool, task).await;
    let fields = section_fields(add_schmear);
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let made = baker.post(&format!("{path}/create"), &fields).await;
    (path, made_recipe(&made))
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_page_with_sections_is_reviewed_per_section(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("kaneel.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let page = baker.get(&path).await;
    let html = page.text();
    assert_eq!(html.matches("<table class=\"import-table\"").count(), 4);
    for title in ["DESEM", "DEEG", "KANEELSUIKER", "KANEELBOTER"] {
        page.shows_text(title);
    }
    page.shows_text(&english("import-section-main"));
    assert!(tag_of(&html, "add-3").contains(" checked"));
    assert!(
        !html.contains("id=\"add-0\""),
        "a starter that is used has no checkbox"
    );
    assert!(!html.contains("id=\"add-2\""));
    page.shows_text(&english_with(
        "import-section-used-in",
        &[("recipes", "Kaneelbroodjes – Kaneelboter")],
    ));
    page.shows_text(&english_with(
        "import-line-sub",
        &[("recipe", "Kaneelbroodjes – Desem")],
    ));
    assert!(tag_of(&html, "kind-2").contains("name=\"kind-2\""));
    assert!(html.contains("aria-labelledby=\"import-col-ingredient-2 import-read-7\""));
    assert!(html.contains("Extra\n50 g zachte boter (voor de vorm)"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn create_makes_every_section_a_linked_draft(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let (path, main) = imported_sections(&baker, &pool, true).await;

    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 4);
    assert_eq!(recipe_kind(&pool, main).await, "dough");
    let dough_links = sub_links(&pool, main).await;
    let names: Vec<&str> = dough_links.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["Kaneelbroodjes – Desem", "Kaneelbroodjes – Kaneelboter"]
    );
    let (starter, schmear) = (dough_links[0].1, dough_links[1].1);
    assert_eq!(recipe_kind(&pool, starter).await, "preferment");
    assert_eq!(recipe_kind(&pool, schmear).await, "filling");
    assert_eq!(
        draft_pcts(&pool, main).await,
        [
            Pct::from_thousandths(50_000),
            Pct::from_thousandths(50_000),
            Pct::from_thousandths(35_000),
            Pct::from_thousandths(30_000),
            Pct::from_thousandths(60_000),
        ]
    );
    let schmear_links = sub_links(&pool, schmear).await;
    assert_eq!(schmear_links.len(), 1);
    assert_eq!(schmear_links[0].0, "Kaneelbroodjes – Kaneelsuiker");
    let sugar = schmear_links[0].1;
    assert_eq!(recipe_kind(&pool, sugar).await, "filling");
    assert_eq!(
        draft_pcts(&pool, schmear).await,
        [Pct::HUNDRED, Pct::HUNDRED]
    );
    assert_eq!(
        draft_pcts(&pool, sugar).await,
        [Pct::HUNDRED, Pct::from_thousandths(8_000)]
    );
    assert!(sub_links(&pool, starter).await.is_empty());

    let frozen: i64 =
        sqlx::query_scalar("SELECT count(*) FROM recipe_version WHERE frozen_at IS NOT NULL")
            .fetch_one(&pool)
            .await
            .expect("frozen");
    assert_eq!(frozen, 0, "nothing is frozen");
    let notes: Vec<String> = sqlx::query_scalar("SELECT notes FROM recipe_version ORDER BY id")
        .fetch_all(&pool)
        .await
        .expect("notes");
    assert_eq!(
        notes.iter().filter(|n| !n.is_empty()).count(),
        1,
        "only the main recipe"
    );
    assert!(notes.contains(&"Voor 8 broodjes".to_owned()));

    for recipe in [main, starter, schmear, sugar] {
        let page = baker.get(&format!("/staff/recipes/{}", recipe.get())).await;
        page.shows_text(&english("recipe-source"));
        page.shows(&format!("href=\"{path}/photos/0\""));
    }
    let imported: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE entity = 'recipe' AND action = 'imported'",
    )
    .fetch_one(&pool)
    .await
    .expect("audit");
    assert_eq!(imported, 4);

    let fields = section_fields(true);
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let again = baker.post(&format!("{path}/create"), &fields).await;
    assert_eq!(
        made_recipe(&again),
        main,
        "a second create opens the same recipe"
    );
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 4);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_filling_left_out_of_the_main_recipe_stands_alone(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let (_, main) = imported_sections(&baker, &pool, false).await;
    let names: Vec<String> = sub_links(&pool, main)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["Kaneelbroodjes – Desem"]);
    let schmear: i64 = sqlx::query_scalar("SELECT id FROM recipe WHERE name = $1")
        .bind("Kaneelbroodjes – Kaneelboter")
        .fetch_one(&pool)
        .await
        .expect("the schmear is made");
    assert_eq!(
        sub_links(&pool, RecipeId::new(schmear)).await.len(),
        1,
        "it still uses the cinnamon sugar"
    );
    assert_eq!(draft_pcts(&pool, main).await.len(), 4);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_name_in_use_is_refused_on_its_section(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let mut conn = pool.acquire().await.expect("conn");
    store::create(
        &mut conn,
        &recipes::RecipeInput {
            name: "Kaneelbroodjes – Kaneelsuiker".to_owned(),
            kind: recipes::RecipeKind::Filling,
        },
    )
    .await
    .expect("recipe");
    drop(conn);
    let task = uploaded(&baker.upload(&[("kaneel.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let fields = section_fields(true);
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let refused = baker.post(&format!("{path}/create"), &fields).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(tag_of(&refused.text(), "name-2").contains("aria-invalid=\"true\""));
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 1, "nothing of the import is kept");
}

/// The part of a review page for section `s`, from its heading to the next section.
fn section_html(html: &str, s: usize) -> &str {
    let id = if s == 0 {
        "id=\"import-lines\"".to_owned()
    } else {
        format!("id=\"import-lines-{s}\"")
    };
    let start = html.find(&id).unwrap_or_else(|| panic!("no section {s}"));
    let end = html[start..]
        .find("<section")
        .map_or(html.len(), |at| start + at);
    &html[start..end]
}

fn as_pairs(fields: &[(String, String)]) -> Vec<(&str, &str)> {
    fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_duplicate_ingredient_is_refused_on_its_section(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let mut conn = pool.acquire().await.expect("conn");
    ingredients::create(
        &mut conn,
        &IngredientInput {
            name: "kaneel".to_owned(),
            label_name: String::new(),
            role: IngredientRole::Other,
            hydration: None,
            supplier_name: String::new(),
            allergens: std::collections::BTreeSet::new(),
        },
    )
    .await
    .expect("ingredient");
    drop(conn);
    let task = uploaded(&baker.upload(&[("kaneel.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let refused = baker
        .post(&format!("{path}/create"), &as_pairs(&section_fields(true)))
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let html = refused.text();
    let message = escaped(&english("import-error-duplicate-ingredient"));
    assert!(
        section_html(&html, 2).contains(&message),
        "the cinnamon is in the cinnamon sugar"
    );
    assert!(!section_html(&html, 0).contains(&message));
    assert!(!section_html(&html, 1).contains(&message));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_part_without_weights_is_not_added_to_the_main_recipe_unseen(pool: PgPool) {
    let read = SECTIONS.replace(
        r#""text": "120 g zachte boter", "name": "zachte boter", "amount": "120", "unit": "g""#,
        r#""text": "1 el zachte boter", "name": "zachte boter", "amount": "1", "unit": "el""#,
    );
    assert_ne!(read, SECTIONS);
    let model = fake_model(vec![(200, completion(&read))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("kaneel.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let page = baker.get(&path).await;
    let html = page.text();
    assert!(!tag_of(&html, "add-3").contains(" checked"));
    assert!(section_html(&html, 3).contains(&escaped(&english("import-warn-section-no-weight"))));

    let refused = baker
        .post(&format!("{path}/create"), &as_pairs(&section_fields(true)))
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let html = refused.text();
    assert!(tag_of(&html, "add-3").contains("aria-invalid=\"true\""));
    refused.shows_text(&english("import-error-section-no-weight"));
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 0);

    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&section_fields(false)))
        .await;
    let main = made_recipe(&made);
    let names: Vec<String> = sub_links(&pool, main)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["Kaneelbroodjes – Desem"]);
}

/// A dough and four fillings, each of the first three using the next one.
const DEEP: &str = r#"{
    "name": "Taart", "kind": null, "yield_text": null, "dough_weight_g": null,
    "sections": [
        {"title": "DEEG", "kind_hint": "dough", "text": null},
        {"title": "VULLING", "kind_hint": "filling", "text": null},
        {"title": "ROOM", "kind_hint": "filling", "text": null},
        {"title": "KARAMEL", "kind_hint": "filling", "text": null},
        {"title": "NOTEN", "kind_hint": "filling", "text": null}
    ],
    "lines": [
        {"text": "500 g bloem", "name": "bloem", "amount": "500", "unit": "g", "pct": null, "role_hint": "flour", "section": "DEEG", "refers_to": null},
        {"text": "300 g water", "name": "water", "amount": "300", "unit": "g", "pct": null, "role_hint": "water", "section": "DEEG", "refers_to": null},
        {"text": "100 g suiker", "name": "suiker", "amount": "100", "unit": "g", "pct": null, "role_hint": "other", "section": "VULLING", "refers_to": null},
        {"text": "50 g room", "name": "room", "amount": "50", "unit": "g", "pct": null, "role_hint": "other", "section": "VULLING", "refers_to": "ROOM"},
        {"text": "100 g slagroom", "name": "slagroom", "amount": "100", "unit": "g", "pct": null, "role_hint": "other", "section": "ROOM", "refers_to": null},
        {"text": "50 g karamel", "name": "karamel", "amount": "50", "unit": "g", "pct": null, "role_hint": "other", "section": "ROOM", "refers_to": "KARAMEL"},
        {"text": "100 g stroop", "name": "stroop", "amount": "100", "unit": "g", "pct": null, "role_hint": "other", "section": "KARAMEL", "refers_to": null},
        {"text": "50 g noten", "name": "noten", "amount": "50", "unit": "g", "pct": null, "role_hint": "other", "section": "KARAMEL", "refers_to": "NOTEN"},
        {"text": "100 g walnoten", "name": "walnoten", "amount": "100", "unit": "g", "pct": null, "role_hint": "other", "section": "NOTEN", "refers_to": null}
    ],
    "steps": [],
    "notes": null
}"#;

/// The review form for [`DEEP`], every ingredient new. Lines in the form: the dough 0–1
/// and 2 (adds the filling), the filling 3–4, the cream 5–6, the caramel 7–8, the nuts 9.
fn deep_fields(add_filling: bool) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = vec![
        ("name".to_owned(), "Taart".to_owned()),
        ("kind".to_owned(), "dough".to_owned()),
    ];
    for (s, title) in [(1, "Vulling"), (2, "Room"), (3, "Karamel"), (4, "Noten")] {
        fields.push((format!("name-{s}"), format!("Taart – {title}")));
        fields.push((format!("kind-{s}"), "filling".to_owned()));
    }
    if add_filling {
        fields.push(("add-1".to_owned(), "ja".to_owned()));
    }
    for (i, role) in [
        (0, "flour"),
        (1, "water"),
        (3, "other"),
        (5, "other"),
        (7, "other"),
        (9, "other"),
    ] {
        fields.push((format!("line-{i}"), "new".to_owned()));
        fields.push((format!("role-{i}"), role.to_owned()));
    }
    fields
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn nesting_too_deep_is_flagged_on_the_review(pool: PgPool) {
    let model = fake_model(vec![(200, completion(DEEP))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("taart.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let warning = escaped(&english("import-warn-too-deep"));
    let page = baker.get(&path).await;
    let html = page.text();
    assert!(tag_of(&html, "add-1").contains(" checked"));
    assert!(section_html(&html, 0).contains(&warning), "the dough");
    for s in 1..=4 {
        assert!(!section_html(&html, s).contains(&warning), "section {s}");
    }

    let refused = baker
        .post(&format!("{path}/create"), &as_pairs(&deep_fields(true)))
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let html = refused.text();
    assert!(section_html(&html, 0).contains(&escaped(&english("recipe-error-nesting"))));
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(recipes_made, 0);

    let unticked = baker
        .post(&format!("{path}/create"), &as_pairs(&deep_fields(false)))
        .await;
    let main = made_recipe(&unticked);
    assert!(sub_links(&pool, main).await.is_empty());
    let recipes_made: i64 = sqlx::query_scalar("SELECT count(*) FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(
        recipes_made, 5,
        "three levels below the filling are allowed"
    );
}

/// [`section_fields`] with the starter section (lines 0–1) as one starter ingredient: its
/// own name, kind and lines are not sent, as `design/app.js` switches them off.
fn starter_fields(choice: &str, name: &str, hydration: &str) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = section_fields(true)
        .into_iter()
        .filter(|(field, _)| {
            !["name-0", "kind-0", "line-0", "role-0", "line-1", "role-1"].contains(&field.as_str())
        })
        .collect();
    for (field, value) in [
        ("as-0", "starter"),
        ("starter-0", choice),
        ("starter-name-0", name),
        ("starter-hydration-0", hydration),
    ] {
        fields.push((field.to_owned(), value.to_owned()));
    }
    fields
}

/// The ingredient lines of a recipe's draft: name, role, starter hydration, percentage.
async fn ingredient_lines(
    pool: &PgPool,
    recipe: RecipeId,
) -> Vec<(String, String, Option<i32>, i32)> {
    sqlx::query_as(
        "SELECT i.name, i.role, i.starter_hydration_x1000, l.bakers_pct_x1000 FROM recipe_line l
        JOIN ingredient i ON i.id = l.ingredient_id
        JOIN recipe_version v ON v.id = l.recipe_version_id
        WHERE v.recipe_id = $1 ORDER BY l.position",
    )
    .bind(recipe.get())
    .fetch_all(pool)
    .await
    .expect("lines")
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .expect("count")
}

async fn starter(pool: &PgPool, name: &str, hydration: u32) -> recipes::Ingredient {
    let mut conn = pool.acquire().await.expect("conn");
    ingredients::create(
        &mut conn,
        &IngredientInput {
            name: name.to_owned(),
            label_name: String::new(),
            role: IngredientRole::Starter,
            hydration: Some(Pct::from_thousandths(hydration)),
            supplier_name: String::new(),
            allergens: std::collections::BTreeSet::new(),
        },
    )
    .await
    .expect("starter")
}

async fn sections_review<'a>(baker: &Client<'a>, pool: &PgPool) -> String {
    let task = uploaded(&baker.upload(&[("kaneel.png", PNG)]).await);
    wait_until_read(pool, task).await;
    format!("/staff/recipes/import/{}", task.get())
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_sourdough_preferment_is_proposed_as_a_starter_ingredient(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;

    let page = baker.get(&path).await;
    let html = page.text();
    let desem = section_html(&html, 0);
    assert!(desem.contains("<option value=\"starter\" selected>"));
    assert!(desem.contains("<option value=\"recipe\">"));
    let grain = english_with(
        "import-starter-grain-whole",
        &[(
            "grain",
            &english_with("import-starter-grain", &[("grain", "wheat")]),
        )],
    );
    assert_eq!(grain, "whole wheat");
    page.shows_text(&english_with(
        "import-starter-computed",
        &[("grain", &grain), ("hydration", "100%")],
    ));
    page.lacks(&escaped(&english("import-starter-seed")));
    assert!(desem.contains("<option value=\"new\" selected>"));
    assert!(tag_of(&html, "starter-name-0").contains("value=\"Whole wheat starter\""));
    assert!(tag_of(&html, "starter-hydration-0").contains("value=\"100\""));
    assert!(desem.contains("<fieldset class=\"import-as\" data-import-as=\"as-0:starter\">"));
    assert_eq!(
        desem
            .matches("<fieldset class=\"import-as\" data-import-as=\"as-0:recipe\" hidden>")
            .count(),
        2,
        "the recipe's name and kind, and its lines"
    );
    // The dough's line says both, and shows the choice made.
    let dough = section_html(&html, 1);
    assert!(dough.contains(&format!(
        "<span data-import-as=\"as-0:recipe\" hidden>{}</span><span data-import-as=\"as-0:starter\">{}</span>",
        escaped(&english_with("import-line-sub", &[("recipe", "Kaneelbroodjes – Desem")])),
        escaped(&english_with("import-line-starter", &[("section", "DESEM")])),
    )));
    // The fillings have no such choice.
    assert!(!html.contains("id=\"as-2\"") && !html.contains("id=\"as-1\""));
    assert!(!section_html(&html, 3).contains("data-import-as"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn create_makes_a_sourdough_preferment_one_starter_ingredient(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;

    let made = baker
        .post(
            &format!("{path}/create"),
            &as_pairs(&starter_fields("new", " Volkoren desem ", "100")),
        )
        .await;
    let main = made_recipe(&made);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM recipe").await,
        3,
        "no recipe for the starter"
    );
    let names: Vec<String> = sub_links(&pool, main)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["Kaneelbroodjes – Kaneelboter"]);
    let lines = ingredient_lines(&pool, main).await;
    assert_eq!(
        lines[3],
        (
            "Volkoren desem".to_owned(),
            "starter".to_owned(),
            Some(100_000),
            30_000
        )
    );
    assert_eq!(
        draft_pcts(&pool, main).await,
        [
            Pct::from_thousandths(50_000),
            Pct::from_thousandths(50_000),
            Pct::from_thousandths(35_000),
            Pct::from_thousandths(30_000),
            Pct::from_thousandths(60_000),
        ],
        "the dough is as read"
    );
    // The starter's own flour and water are not made into ingredients.
    assert_eq!(count(&pool, "SELECT count(*) FROM ingredient").await, 7);
    let approved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ingredient WHERE name = 'Volkoren desem' AND allergens <> '{}'",
    )
    .fetch_one(&pool)
    .await
    .expect("allergens");
    assert_eq!(approved, 0, "a new starter starts without allergens");
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM recipe_version WHERE frozen_at IS NOT NULL"
        )
        .await,
        0
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_existing_starter_of_the_same_type_is_chosen_for_the_preferment(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let stiff = starter(&pool, "Whole wheat stiff starter", 50_000).await;
    let liquid = starter(&pool, "Volkoren tarwedesem", 102_000).await;
    let rye = starter(&pool, "Roggedesem", 100_000).await;
    let wheat = flour(&pool, "Emmerbloem").await;
    let path = sections_review(&baker, &pool).await;

    let page = baker.get(&path).await;
    let html = page.text();
    let desem = section_html(&html, 0);
    assert!(desem.contains(&format!(
        "<option value=\"{}\" selected>{}</option>",
        liquid.id.get(),
        escaped(&english_with(
            "import-starter-existing",
            &[("name", "Volkoren tarwedesem"), ("hydration", "102%")]
        )),
    )));
    for other in [&stiff, &rye] {
        assert!(desem.contains(&format!("<option value=\"{}\">", other.id.get())));
    }
    let choices = &desem[desem.find("id=\"starter-0\"").expect("the starter field")..];
    let choices = &choices[..choices.find("</select>").expect("its end")];
    assert!(
        !choices.contains(&format!("value=\"{}\"", wheat.id.get())),
        "only starters can be chosen"
    );

    // Something that is not a starter is refused.
    let wrong = wheat.id.get().to_string();
    for choice in [wrong.as_str(), "", "999999"] {
        let refused = baker
            .post(
                &format!("{path}/create"),
                &as_pairs(&starter_fields(choice, "", "")),
            )
            .await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{choice}");
        assert!(
            section_html(&refused.text(), 0).contains(&escaped(&english("import-error-choose")))
        );
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 0);

    let made = baker
        .post(
            &format!("{path}/create"),
            &as_pairs(&starter_fields(&rye.id.get().to_string(), "", "")),
        )
        .await;
    let main = made_recipe(&made);
    let lines = ingredient_lines(&pool, main).await;
    assert_eq!(lines[3].0, "Roggedesem", "the baker's choice counts");
    assert_eq!(lines[3].3, 30_000);
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 3);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM ingredient WHERE role = 'starter'"
        )
        .await,
        3
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_starter_needs_a_free_name_and_a_hydration(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    starter(&pool, "Stijve desem", 50_000).await;
    let path = sections_review(&baker, &pool).await;

    for (name, hydration, error, field) in [
        ("", "100", "ingredient-error-name", "starter-name-0"),
        ("  ", "100", "ingredient-error-name", "starter-name-0"),
        (
            "stijve DESEM",
            "100",
            "import-error-duplicate-ingredient",
            "starter-name-0",
        ),
        (
            "Volkoren desem",
            "",
            "import-error-hydration",
            "starter-hydration-0",
        ),
        (
            "Volkoren desem",
            "501",
            "import-error-hydration",
            "starter-hydration-0",
        ),
        // The dough's new "tarwebloem" is planned before the starter of that name.
        (
            "Tarwebloem",
            "100",
            "import-error-duplicate-ingredient",
            "starter-name-0",
        ),
    ] {
        let refused = baker
            .post(
                &format!("{path}/create"),
                &as_pairs(&starter_fields("new", name, hydration)),
            )
            .await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        let html = refused.text();
        assert!(
            tag_of(&html, field).contains(&format!("aria-describedby=\"{field}-error\"")),
            "{name} {hydration}"
        );
        assert!(
            section_html(&html, 0).contains(&escaped(&english(error))),
            "{name}"
        );
        // What was typed stays, and so does the choice; the recipe's own fields keep what
        // was proposed for when the baker switches.
        assert!(section_html(&html, 0).contains("<option value=\"starter\" selected>"));
        assert!(tag_of(&html, "starter-hydration-0").contains(&format!("value=\"{hydration}\"")));
        assert!(tag_of(&html, "name-0").contains("value=\"Kaneelbroodjes – Desem\""));
    }
    // Both mistakes show together.
    let refused = baker
        .post(
            &format!("{path}/create"),
            &as_pairs(&starter_fields("new", "", "veel")),
        )
        .await;
    let html = refused.text();
    assert!(html.contains("id=\"starter-name-0-error\""));
    assert!(html.contains("id=\"starter-hydration-0-error\""));
    // The schmear's new "zachte boter" (line 9) comes after the starter of that name: it
    // must not become the starter.
    let refused = baker
        .post(
            &format!("{path}/create"),
            &as_pairs(&starter_fields("new", "Zachte boter", "100")),
        )
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let html = refused.text();
    assert!(html.contains("id=\"new-name-9-error\""));
    assert!(section_html(&html, 3).contains(&escaped(&english("import-error-name-twice"))));
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM ingredient").await, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_preferment_can_still_be_its_own_recipe(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;

    // "Own recipe" with a name missing: the choice stays, and the starter's fields keep
    // what was proposed.
    let mut fields = section_fields(true);
    fields.push(("as-0".to_owned(), "recipe".to_owned()));
    fields.retain(|(field, _)| field != "name-0");
    let refused = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let html = refused.text();
    let desem = section_html(&html, 0);
    assert!(desem.contains("<option value=\"recipe\" selected>"));
    assert!(
        desem.contains("<fieldset class=\"import-as\" data-import-as=\"as-0:starter\" hidden>")
    );
    assert!(desem.contains("<fieldset class=\"import-as\" data-import-as=\"as-0:recipe\">"));
    assert!(tag_of(&html, "starter-name-0").contains("value=\"Whole wheat starter\""));
    assert!(section_html(&html, 1).contains("<span data-import-as=\"as-0:starter\" hidden>"));

    fields.push(("name-0".to_owned(), "Kaneelbroodjes – Desem".to_owned()));
    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    let main = made_recipe(&made);
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 4);
    assert_eq!(sub_links(&pool, main).await.len(), 2);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM ingredient WHERE role = 'starter'"
        )
        .await,
        0
    );
}

/// A synthetic page with a yeasted poolish, a levain fed with a starter that no line
/// names, and a dough with two starter lines of its own.
const PREFERMENTS: &str = r#"{
    "name": "Landbrood", "kind": null, "yield_text": null, "dough_weight_g": null,
    "sections": [
        {"title": "Poolish", "kind_hint": "starter", "text": null},
        {"title": "Levain", "kind_hint": "starter", "text": null},
        {"title": "Deeg", "kind_hint": "dough", "text": null}
    ],
    "lines": [
        {"text": "100 g bloem", "name": "bloem", "amount": "100", "unit": "g", "pct": null, "role_hint": "flour", "section": "Poolish", "refers_to": null},
        {"text": "100 g water", "name": "water", "amount": "100", "unit": "g", "pct": null, "role_hint": "water", "section": "Poolish", "refers_to": null},
        {"text": "1 g gist", "name": "gist", "amount": "1", "unit": "g", "pct": null, "role_hint": "other", "section": "Poolish", "refers_to": null},
        {"text": "100 g roggebloem", "name": "roggebloem", "amount": "100", "unit": "g", "pct": null, "role_hint": "flour", "section": "Levain", "refers_to": null},
        {"text": "100 g water", "name": "water", "amount": "100", "unit": "g", "pct": null, "role_hint": "water", "section": "Levain", "refers_to": null},
        {"text": "20 g starter", "name": "starter", "amount": "20", "unit": "g", "pct": null, "role_hint": "starter", "section": "Levain", "refers_to": null},
        {"text": "1000 g bloem", "name": "bloem", "amount": "1000", "unit": "g", "pct": null, "role_hint": "flour", "section": "Deeg", "refers_to": null},
        {"text": "200 g poolish (hierboven)", "name": "poolish", "amount": "200", "unit": "g", "pct": null, "role_hint": "other", "section": "Deeg", "refers_to": "Poolish"},
        {"text": "150 g rijpe desem", "name": "rijpe desem", "amount": "150", "unit": "g", "pct": null, "role_hint": "starter", "section": "Deeg", "refers_to": null},
        {"text": "50 g stijve desem", "name": "stijve desem", "amount": "50", "unit": "g", "pct": null, "role_hint": "starter", "section": "Deeg", "refers_to": null}
    ],
    "steps": [],
    "notes": null
}"#;

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_yeasted_preferment_stays_a_recipe_and_starter_lines_say_their_type(pool: PgPool) {
    let model = fake_model(vec![
        (200, completion(PREFERMENTS)),
        (200, completion(PREFERMENTS)),
    ])
    .await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;

    let page = baker.get(&path).await;
    let html = page.text();
    assert!(
        !html.contains("id=\"as-0\""),
        "a poolish with yeast has no choice"
    );
    let levain = section_html(&html, 1);
    assert!(levain.contains("<option value=\"starter\" selected>"));
    page.shows_text(&english_with(
        "import-starter-computed",
        &[("grain", "rye"), ("hydration", "100%")],
    ));
    page.shows_text(&english("import-starter-seed"));
    assert!(tag_of(&html, "starter-name-1").contains("value=\"Rye starter\""));
    assert!(!tag_of(&html, "add-1").contains(" checked"));
    page.shows_text(&english_with(
        "import-warn-starter-from-section",
        &[("section", "Levain")],
    ));
    page.shows_text(&english_with(
        "import-warn-starter-hydration-assumed",
        &[("hydration", "50%")],
    ));
    assert!(tag_of(&html, "new-name-8").contains("value=\"Rye starter\""));
    assert!(tag_of(&html, "hydration-8").contains("value=\"100\""));
    assert!(tag_of(&html, "hydration-9").contains("value=\"50\""));

    // Lines in the form: the poolish 0–2, the levain 3–5, the dough 6–9 (7 uses the
    // poolish) and 10, which would add the levain.
    let mut fields: Vec<(String, String)> = [
        ("name-0", "Landbrood – Poolish"),
        ("kind-0", "preferment"),
        ("name", "Landbrood"),
        ("kind", "dough"),
        ("as-1", "starter"),
        ("starter-1", "new"),
        ("starter-name-1", "Rye starter"),
        ("starter-hydration-1", "100"),
        ("hydration-8", "100"),
        ("hydration-9", "50"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    for (i, role) in [
        (0, "flour"),
        (1, "water"),
        (2, "other"),
        (6, "flour"),
        (8, "starter"),
        (9, "starter"),
    ] {
        fields.push((format!("line-{i}"), "new".to_owned()));
        fields.push((format!("role-{i}"), role.to_owned()));
    }
    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    let main = made_recipe(&made);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM recipe").await,
        2,
        "the dough and the poolish"
    );
    let names: Vec<String> = sub_links(&pool, main)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["Landbrood – Poolish"]);
    let lines = ingredient_lines(&pool, main).await;
    assert_eq!(
        lines[1..],
        [
            (
                "Rye starter".to_owned(),
                "starter".to_owned(),
                Some(100_000),
                15_000
            ),
            (
                "stijve desem".to_owned(),
                "starter".to_owned(),
                Some(50_000),
                5_000
            ),
        ]
    );

    // Ticked, the levain is added at its whole weight as the same starter.
    let task = uploaded(&baker.upload(&[("landbrood.png", PNG)]).await);
    wait_until_read(&pool, task).await;
    let path = format!("/staff/recipes/import/{}", task.get());
    for (field, value) in [
        ("name", "Landbrood twee"),
        ("name-0", "Landbrood twee – Poolish"),
    ] {
        fields.retain(|(name, _)| name != field);
        fields.push((field.to_owned(), value.to_owned()));
    }
    fields.push(("add-1".to_owned(), "ja".to_owned()));
    let rye = recipes::ingredients::list(&mut pool.acquire().await.expect("conn"))
        .await
        .expect("ingredients")
        .into_iter()
        .find(|ingredient| ingredient.name == "Rye starter")
        .expect("the starter made before");
    for (field, value) in [
        ("starter-1", rye.id.get().to_string()),
        ("line-8", rye.id.get().to_string()),
    ] {
        fields.retain(|(name, _)| name != field);
        fields.push((field.to_owned(), value));
    }
    for (i, name) in [
        (0, "bloem"),
        (1, "water"),
        (2, "gist"),
        (6, "bloem"),
        (9, "stijve desem"),
    ] {
        let id = recipes::ingredients::list(&mut pool.acquire().await.expect("conn"))
            .await
            .expect("ingredients")
            .into_iter()
            .find(|ingredient| ingredient.name == name)
            .expect(name)
            .id
            .get()
            .to_string();
        fields.retain(|(field, _)| *field != format!("line-{i}"));
        fields.push((format!("line-{i}"), id));
    }
    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    let main = made_recipe(&made);
    let lines = ingredient_lines(&pool, main).await;
    assert_eq!(
        lines[1..],
        [
            (
                "Rye starter".to_owned(),
                "starter".to_owned(),
                Some(100_000),
                15_000
            ),
            (
                "stijve desem".to_owned(),
                "starter".to_owned(),
                Some(50_000),
                5_000
            ),
            (
                "Rye starter".to_owned(),
                "starter".to_owned(),
                Some(100_000),
                22_000
            ),
        ]
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 4);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM ingredient WHERE role = 'starter'"
        )
        .await,
        2
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_starter_ingredient_is_not_a_level_of_nesting(pool: PgPool) {
    // The nuts of [`DEEP`] as a levain of flour and water: one level too deep as a recipe.
    // Each part is mostly the part it uses, so its lines stay percentages a draft can hold.
    let other = |amount: &str| {
        format!(r#""amount": "{amount}", "unit": "g", "pct": null, "role_hint": "other""#)
    };
    let deep = DEEP
        .replace("NOTEN", "LEVAIN")
        .replace(&other("50"), &other("200"))
        .replace(
            r#"{"text": "100 g walnoten", "name": "walnoten", "amount": "100", "unit": "g", "pct": null, "role_hint": "other", "section": "LEVAIN", "refers_to": null}"#,
            r#"{"text": "50 g bloem", "name": "bloem", "amount": "50", "unit": "g", "pct": null, "role_hint": "flour", "section": "LEVAIN", "refers_to": null},
        {"text": "50 g water", "name": "water", "amount": "50", "unit": "g", "pct": null, "role_hint": "water", "section": "LEVAIN", "refers_to": null}"#,
        );
    assert!(deep.contains("50 g water"));
    let model = fake_model(vec![(200, completion(&deep))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("taart.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let warning = escaped(&english("import-warn-too-deep"));
    let page = baker.get(&path).await;
    assert!(section_html(&page.text(), 4).contains("<option value=\"starter\" selected>"));
    page.lacks(&warning);

    let mut fields = deep_fields(true);
    fields.retain(|(field, _)| !["name-4", "kind-4", "line-9", "role-9"].contains(&field.as_str()));
    let own_recipe: Vec<(String, String)> = fields
        .iter()
        .cloned()
        .chain(
            [
                ("as-4", "recipe"),
                ("name-4", "Taart – Levain"),
                ("kind-4", "preferment"),
                ("line-9", "new"),
                ("role-9", "flour"),
                ("line-10", "new"),
                ("role-10", "water"),
            ]
            .map(|(k, v)| (k.to_owned(), v.to_owned())),
        )
        .collect();
    let refused = baker
        .post(&format!("{path}/create"), &as_pairs(&own_recipe))
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(section_html(&refused.text(), 0).contains(&warning));

    for (field, value) in [
        ("as-4", "starter"),
        ("starter-4", "new"),
        ("starter-name-4", "Liquid levain"),
        ("starter-hydration-4", "100"),
    ] {
        fields.push((field.to_owned(), value.to_owned()));
    }
    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    made_recipe(&made);
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 4);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_doubt_about_the_flour_or_water_shows_with_the_starter(pool: PgPool) {
    let read = SECTIONS.replacen(
        r#""name": "warm water", "amount": "60""#,
        r#""name": "warm water", "amount": "1.000""#,
        1,
    );
    assert!(read.contains(r#""amount": "1.000""#));
    let model = fake_model(vec![(200, completion(&read))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;

    let html = baker.get(&path).await.text();
    let start = html
        .find("data-import-as=\"as-0:starter\"")
        .expect("the starter's fields");
    let fields = &html[start..start + html[start..].find("</fieldset>").expect("their end")];
    assert!(fields.contains("60 g warm water"));
    assert!(fields.contains(&escaped(&english("import-warn-ambiguous-number"))));
    assert!(
        !fields.contains(&escaped(&english("import-warn-no-match"))),
        "its flour and water are not made into ingredients"
    );
}

async fn ingredient_names(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM ingredient ORDER BY id")
        .fetch_all(pool)
        .await
        .expect("ingredient names")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_ingredient_gets_the_name_typed_on_its_line(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let tarwe = flour(&pool, "Tarwebloem").await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let page = baker.get(&path).await.text();
    let new = tag_of(&page, "new-name-1");
    assert!(new.contains("value=\"roggebloem\""), "{new}");
    assert!(!new.contains(" hidden"), "{new}");
    assert!(new.contains("aria-labelledby=\"new-name-1-label import-read-1\""));
    let existing = tag_of(&page, "new-name-0");
    assert!(existing.contains("value=\"tarwebloem\""), "{existing}");
    assert!(existing.contains(" hidden"), "{existing}");
    assert!(tag_of(&page, "new-name-0-label").contains(" hidden"));
    assert!(
        !page.contains("id=\"new-name-3\""),
        "a line left out has no fields"
    );

    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Fotobrood"),
                ("kind", "dough"),
                ("line-0", &tarwe.id.get().to_string()),
                ("new-name-0", "tarwebloem"),
                ("line-1", "new"),
                ("new-name-1", "  Roggemeel fijn "),
                ("role-1", "flour"),
                ("line-2", "new"),
                ("role-2", "water"),
            ],
        )
        .await;
    assert_eq!(made.status, StatusCode::SEE_OTHER, "{}", made.text());
    assert_eq!(
        ingredient_names(&pool).await,
        ["Tarwebloem", "Roggemeel fijn", "water"],
        "a form without the name field uses the name read"
    );
    assert!(page.contains(&escaped("100 g roggebloem")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_name_is_checked_on_its_line(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let tarwe = flour(&pool, "Tarwebloem").await.id.get().to_string();
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let long = "a".repeat(81);
    let too_long = english_with("import-error-name-long", &[("max", "80")]);
    let cases = [
        ("", english("ingredient-error-name")),
        ("   ", english("ingredient-error-name")),
        (long.as_str(), too_long),
        ("TARWEBLOEM", english("import-error-duplicate-ingredient")),
    ];
    for (typed, message) in cases {
        let refused = baker
            .post(
                &format!("{path}/create"),
                &[
                    ("name", "Fotobrood"),
                    ("kind", "dough"),
                    ("line-0", &tarwe),
                    ("line-1", "new"),
                    ("new-name-1", typed),
                    ("role-1", "flour"),
                    ("line-2", "new"),
                    ("new-name-2", "Kraanwater"),
                    ("role-2", "water"),
                ],
            )
            .await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{typed}");
        let html = refused.text();
        let line = html.split("<tbody").nth(2).expect("the second line");
        let line = &line[..line.find("</tbody>").expect("its end")];
        assert!(line.contains("id=\"new-name-1-error\""), "{typed}: {line}");
        assert!(line.contains(&escaped(&message)), "{typed}: {line}");
        let field = tag_of(&html, "new-name-1");
        assert!(
            field.contains(&format!("value=\"{}\"", typed.trim())),
            "{field}"
        );
        assert!(field.contains("aria-describedby=\"new-name-1-error\""));
        assert!(field.contains("aria-invalid=\"true\""));
        assert!(!field.contains(" hidden"));
        assert!(tag_of(&html, "new-name-2").contains("value=\"Kraanwater\""));
        assert!(!html.contains("id=\"new-name-2-error\""));
        refused.shows_text("100 g roggebloem");
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM recipe").await, 0);
    assert_eq!(ingredient_names(&pool).await, ["Tarwebloem"]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_same_new_name_on_two_lines_is_one_ingredient(pool: PgPool) {
    let model = fake_model(vec![(200, completion(READ))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let fields = |role: &'static str| {
        [
            ("name", "Fotobrood"),
            ("kind", "dough"),
            ("line-0", "new"),
            ("new-name-0", "Meel"),
            ("role-0", "flour"),
            ("line-1", "new"),
            ("new-name-1", "meel"),
            ("role-1", role),
            ("line-2", "new"),
            ("new-name-2", "water"),
            ("role-2", "water"),
        ]
    };
    let refused = baker
        .post(&format!("{path}/create"), &fields("other"))
        .await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    let html = refused.text();
    assert!(html.contains("id=\"new-name-1-error\""));
    refused.shows_text(&english("import-error-name-twice"));
    assert!(!html.contains("id=\"new-name-0-error\""));
    assert!(ingredient_names(&pool).await.is_empty());

    let made = baker
        .post(&format!("{path}/create"), &fields("flour"))
        .await;
    assert_eq!(made.status, StatusCode::SEE_OTHER, "{}", made.text());
    assert_eq!(ingredient_names(&pool).await, ["Meel", "water"]);
    let lines = ingredient_lines(&pool, made_recipe(&made)).await;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(lines[0].0, "Meel");
    assert_eq!(lines[1].0, "Meel");
}

/// The grams of a recipe's own lines when its draft is scaled to `grams`.
async fn scaled_grams(pool: &PgPool, recipe: RecipeId, grams: u64) -> Vec<u64> {
    let mut conn = pool.acquire().await.expect("conn");
    let versions = store::versions(&mut conn, recipe).await.expect("versions");
    let formula = store::formula(&mut conn, versions[0].id)
        .await
        .expect("formula");
    formula
        .scale(grams)
        .expect("lines")
        .iter()
        .map(|line| line.grams)
        .collect()
}

async fn source_dough(pool: &PgPool, name: &str) -> Option<i32> {
    sqlx::query_scalar("SELECT source_dough_g FROM recipe WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("recipe")
}

/// The text of a section's total paragraph; empty when it has none.
fn total_of(html: &str, s: usize) -> String {
    let section = section_html(html, s);
    section
        .split_once("<p class=\"import-total\">")
        .and_then(|(_, rest)| rest.split_once("</p>"))
        .map(|(total, _)| total.replace("<strong>", "").replace("</strong>", ""))
        .unwrap_or_default()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_printed_weight_that_does_not_fit_the_lines_is_flagged(pool: PgPool) {
    let printed = |grams: &str| {
        completion(&READ.replace(
            "\"dough_weight_g\": null",
            &format!("\"dough_weight_g\": \"{grams}\""),
        ))
    };
    let model = fake_model(vec![(200, printed("900")), (200, printed("851"))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let warning = |printed: &str| {
        english_with(
            "import-warn-total-differs",
            &[("printed", printed), ("sum", "850")],
        )
    };

    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;
    let review = baker.get(&path).await;
    review.shows_text(&warning("900"));
    review.shows_text(&english_with("import-total", &[("grams", "850")]));
    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Fotobrood"),
                ("kind", "dough"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "flour"),
                ("line-2", "new"),
                ("role-2", "water"),
            ],
        )
        .await;
    let recipe = made_recipe(&made);
    assert_eq!(
        made.header(LOCATION.as_str()),
        format!("/staff/recipes/{}?nieuw=1&gewicht=850", recipe.get()),
        "the lines count, not the printed weight"
    );
    assert_eq!(source_dough(&pool, "Fotobrood").await, Some(850));
    let per_piece: Option<i32> = sqlx::query_scalar("SELECT dough_g_per_piece FROM recipe")
        .fetch_one(&pool)
        .await
        .expect("recipe");
    assert_eq!(per_piece, None, "a batch on a photo is not a piece");

    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    wait_until_read(&pool, task).await;
    let review = baker
        .get(&format!("/staff/recipes/import/{}", task.get()))
        .await;
    review.shows_text(&english_with("import-total", &[("grams", "850")]));
    review.lacks(&escaped(&warning("851")));
}

/// A recipe printed in percentages only, with a dough weight.
const PERCENTAGES: &str = r#"{
    "name": "Procentenbrood",
    "kind": "brood",
    "dough_weight_g": "1700",
    "lines": [
        {"text": "100% tarwebloem", "name": "tarwebloem", "amount": "100", "unit": "%", "role_hint": "flour", "section": null},
        {"text": "70% water", "name": "water", "amount": "70", "unit": "%", "role_hint": "water", "section": null}
    ],
    "steps": [],
    "notes": null
}"#;

/// ADR 0053, "Rounding": 12 g of yeast on 5 kg of flour is 0.24%; at 0.2% it would open
/// at 10 g.
const LARGE_BATCH: &str = r#"{
    "name": "Grootbrood",
    "kind": "brood",
    "dough_weight_g": null,
    "lines": [
        {"text": "5 kg tarwebloem", "name": "tarwebloem", "amount": "5", "unit": "kg", "role_hint": "flour", "section": null},
        {"text": "3400 g water", "name": "water", "amount": "3400", "unit": "g", "role_hint": "water", "section": null},
        {"text": "100 g zout", "name": "zout", "amount": "100", "unit": "g", "role_hint": "other", "section": null},
        {"text": "12 g gist", "name": "gist", "amount": "12", "unit": "g", "role_hint": "other", "section": null}
    ],
    "steps": [],
    "notes": null
}"#;

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_little_yeast_in_a_large_batch_opens_at_the_grams_of_the_photo(pool: PgPool) {
    let model = fake_model(vec![(200, completion(LARGE_BATCH))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let review = baker.get(&path).await;
    assert_eq!(review.status, StatusCode::OK);
    review.shows_text("0.24%");
    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Grootbrood"),
                ("kind", "dough"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "water"),
                ("line-2", "new"),
                ("role-2", "other"),
                ("line-3", "new"),
                ("role-3", "other"),
            ],
        )
        .await;
    assert_eq!(made.status, StatusCode::SEE_OTHER, "{}", made.text());
    let recipe = made_recipe(&made);
    assert_eq!(
        made.header(LOCATION.as_str()),
        format!("/staff/recipes/{}?nieuw=1&gewicht=8512", recipe.get())
    );
    assert_eq!(source_dough(&pool, "Grootbrood").await, Some(8_512));
    assert_eq!(
        draft_pcts(&pool, recipe).await,
        [100_000, 68_000, 2_000, 240].map(Pct::from_thousandths)
    );
    assert_eq!(
        scaled_grams(&pool, recipe, 8_512).await,
        [5_000, 3_400, 100, 12]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_photo_in_percentages_has_no_total_and_no_weight_to_open_at(pool: PgPool) {
    let model = fake_model(vec![(200, completion(PERCENTAGES))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let task = uploaded(&baker.upload(&[("recept.png", PNG)]).await);
    let path = format!("/staff/recipes/import/{}", task.get());
    wait_until_read(&pool, task).await;

    let review = baker.get(&path).await;
    assert_eq!(review.status, StatusCode::OK);
    review.shows_text("100% tarwebloem");
    review.lacks("import-total\"");
    let made = baker
        .post(
            &format!("{path}/create"),
            &[
                ("name", "Procentenbrood"),
                ("kind", "dough"),
                ("line-0", "new"),
                ("role-0", "flour"),
                ("line-1", "new"),
                ("role-1", "water"),
            ],
        )
        .await;
    let recipe = made_recipe(&made);
    assert_eq!(
        made.header(LOCATION.as_str()),
        format!("/staff/recipes/{}?nieuw=1", recipe.get())
    );
    assert_eq!(source_dough(&pool, "Procentenbrood").await, None);
    let page = baker.get(&format!("/staff/recipes/{}", recipe.get())).await;
    assert_eq!(page.status, StatusCode::OK);
    page.shows_text(&english("recipe-source"));
    page.lacks("gewicht=1700");
    page.lacks("photo’s weight");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_part_shows_its_total_and_its_recipe_keeps_it(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;

    let html = baker.get(&path).await.text();
    let total = |grams: &str| english_with("import-total", &[("grams", grams)]);
    assert_eq!(
        total_of(&html, 0),
        total("120"),
        "also for a part proposed as a starter ingredient"
    );
    assert_eq!(total_of(&html, 1), total("900"), "with the schmear's line");
    assert_eq!(total_of(&html, 2), total("108"));
    assert_eq!(total_of(&html, 3), total("240"));
    let desem = section_html(&html, 0);
    let table = desem.find("<table").expect("table");
    let hidden = desem[..table]
        .rfind("<fieldset")
        .map(|at| &desem[at..table])
        .expect("fieldset");
    assert!(hidden.contains(" hidden"), "{hidden}");
    let after = &desem[desem.find("</table>").expect("table end")..];
    assert!(
        after.find("</fieldset>").expect("fieldset end")
            < after.find("import-total").expect("total"),
        "the total is outside the hidden lines"
    );

    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&section_fields(true)))
        .await;
    let main = made_recipe(&made);
    assert_eq!(
        made.header(LOCATION.as_str()),
        format!("/staff/recipes/{}?nieuw=1&gewicht=900", main.get())
    );
    for (name, grams) in [
        ("Kaneelbroodjes", 900),
        ("Kaneelbroodjes – Desem", 120),
        ("Kaneelbroodjes – Kaneelsuiker", 108),
        ("Kaneelbroodjes – Kaneelboter", 240),
    ] {
        assert_eq!(source_dough(&pool, name).await, Some(grams), "{name}");
    }
    assert_eq!(
        scaled_grams(&pool, main, 900).await,
        [200, 200, 140, 120, 240]
    );
    let sugar: i64 = sqlx::query_scalar("SELECT id FROM recipe WHERE name = $1")
        .bind("Kaneelbroodjes – Kaneelsuiker")
        .fetch_one(&pool)
        .await
        .expect("sugar");
    assert_eq!(
        scaled_grams(&pool, RecipeId::new(sugar), 108).await,
        [100, 8]
    );
    let page = baker.get(&format!("/staff/recipes/{sugar}")).await;
    page.shows(&format!("href=\"/staff/recipes/{sugar}?gewicht=108\""));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_part_left_out_or_made_a_starter_is_not_a_recipe_with_a_weight(pool: PgPool) {
    let model = fake_model(vec![(200, completion(SECTIONS))]).await;
    let app = app(pool.clone(), Some(&model));
    let baker = client(&app, "Bakker Bas", Role::Baker).await;
    let path = sections_review(&baker, &pool).await;
    let mut fields = starter_fields("new", "Volkoren desem", "100");
    fields.retain(|(field, _)| field != "add-3");
    let made = baker
        .post(&format!("{path}/create"), &as_pairs(&fields))
        .await;
    let main = made_recipe(&made);
    assert_eq!(
        made.header(LOCATION.as_str()),
        format!("/staff/recipes/{}?nieuw=1&gewicht=660", main.get()),
        "without the schmear, with the starter as an ingredient"
    );
    assert_eq!(scaled_grams(&pool, main, 660).await, [200, 200, 140, 120]);
    assert_eq!(
        source_dough(&pool, "Kaneelbroodjes – Kaneelboter").await,
        Some(240)
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM recipe WHERE source_dough_g IS NOT NULL"
        )
        .await,
        3
    );
}
