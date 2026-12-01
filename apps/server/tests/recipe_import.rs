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
    review.shows(&format!(
        "<option value=\"{}\" data-role=\"Flour\" selected>Tarwebloem</option>",
        tarwe.id.get()
    ));
    review.shows_text(&english_with("import-line-new", &[("name", "roggebloem")]));
    review.shows_text(&english("import-warn-no-match"));
    review.shows_text(&english_with("import-warn-not-a-weight", &[("unit", "el")]));
    review.shows_text(&english("import-line-left-out"));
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
        .and_then(|rest| rest.strip_suffix("?nieuw=1"))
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
    baker
        .get(&path)
        .await
        .shows_text(&english_with("import-made", &[("recipe", "Fotobrood")]));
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
