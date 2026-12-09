//! Staff passkeys over HTTP (F13, ADR 0063), against the fake authenticator.
#![forbid(unsafe_code)]

mod support;

use std::net::SocketAddr;
use std::sync::Arc;

use auth::{NewStaff, Role, StaffUser};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{Request, StatusCode};
use db::PgPool;
use i18n::Translator;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use server::AppState;
use server::config::Config;
use server::staff;
use server::staff_passkey::{PATH, SIGN_IN_OPTIONS_PATH, SIGN_IN_PATH};
use testkit::webauthn::{Alg, Tamper};
use testkit::{FakeAuthenticator, FakeClock};
use tower::ServiceExt;

const ORIGIN: &str = "https://broodvoorweldadigheid.nl";

fn english(id: &str) -> String {
    Translator::english().unwrap().t(id, None).unwrap()
}

fn start() -> Timestamp {
    "2026-12-01T09:00:00Z".parse().unwrap()
}

struct App {
    router: Router,
    clock: Arc<FakeClock>,
}

fn app_at(pool: &PgPool, public_url: &str) -> App {
    let public_url = public_url.to_owned();
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
        "PUBLIC_URL" => Some(public_url.clone()),
        _ => None,
    })
    .unwrap();
    let clock = Arc::new(FakeClock::new(start()));
    let router = server::router(
        AppState::new(pool.clone(), Translator::dutch().unwrap(), config).with_clock(clock.clone()),
    );
    App { router, clock }
}

fn app(pool: &PgPool) -> App {
    app_at(pool, ORIGIN)
}

fn fake() -> FakeAuthenticator {
    FakeAuthenticator::new("broodvoorweldadigheid.nl", ORIGIN)
}

async fn add(pool: &PgPool, name: &str, email: Option<&str>, role: Role) -> StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: auth::identity::random_sub(),
            name: name.to_owned(),
            email: email.map(str::to_owned),
            role,
        },
    )
    .await
    .unwrap()
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    location: Option<String>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("JSON: {}", self.body))
    }
}

async fn send(app: &App, mut request: Request<Body>) -> Reply {
    request
        .extensions_mut()
        .insert(ConnectInfo("192.0.2.7:4000".parse::<SocketAddr>().unwrap()));
    let response = app.router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let header = |name| {
        response
            .headers()
            .get(name)
            .map(|v: &axum::http::HeaderValue| v.to_str().unwrap().to_owned())
    };
    let cookie = header(SET_COOKIE).map(|v| v.split(';').next().unwrap().to_owned());
    let location = header(LOCATION);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    Reply {
        status,
        cookie,
        location,
        body: String::from_utf8(bytes.to_vec()).unwrap(),
    }
}

async fn get(app: &App, path: &str, cookie: Option<&str>) -> Reply {
    let mut request = Request::get(path);
    if let Some(cookie) = cookie {
        request = request.header(COOKIE, cookie);
    }
    send(app, request.body(Body::empty()).unwrap()).await
}

/// A JSON post. With `csrf` it is sent as app.js does from one of our own pages, with that
/// page's token (empty on a page for a visitor who is not signed in); without, as a page
/// on another site would send it.
async fn post_json(app: &App, path: &str, cookie: &str, csrf: Option<&str>, body: &Value) -> Reply {
    let mut request = Request::post(path).header(CONTENT_TYPE, "application/json");
    if !cookie.is_empty() {
        request = request.header(COOKIE, cookie);
    }
    request = match csrf {
        Some(csrf) => request
            .header("x-csrf-token", csrf)
            .header("sec-fetch-site", "same-origin"),
        None => request.header("sec-fetch-site", "cross-site"),
    };
    send(app, request.body(Body::from(body.to_string())).unwrap()).await
}

async fn post_form(app: &App, path: &str, cookie: &str, body: &str) -> Reply {
    let request = Request::post(path)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, cookie);
    send(app, request.body(Body::from(body.to_owned())).unwrap()).await
}

fn unescape(html: &str) -> String {
    html.replace("&#34;", "\"")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#38;", "&")
        .replace("&amp;", "&")
}

/// The options JSON in the passkey button, if the page has one.
fn options_of(body: &str) -> Option<Value> {
    let marker = "data-options=\"";
    let start = body.find(marker)? + marker.len();
    let end = start + body[start..].find('"')?;
    Some(serde_json::from_str(&unescape(&body[start..end])).expect("options JSON"))
}

/// The page's CSRF token; empty on a page for a visitor who is not signed in.
fn csrf_of(body: &str) -> String {
    let marker = "name=\"csrf-token\" content=\"";
    let Some(start) = body.find(marker).map(|at| at + marker.len()) else {
        return String::new();
    };
    let end = start + body[start..].find('"').unwrap();
    body[start..end].to_owned()
}

/// What app.js does when the sign-in page shows: asks for the sign-in options, which
/// starts the session that holds the challenge. The session cookie and the options.
async fn sign_in_options(app: &App) -> (String, Value) {
    let page = get(app, staff::LOGIN_PATH, None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(page.cookie, None, "the sign-in page starts no session");
    assert!(
        page.body
            .contains(&format!("data-options-from=\"{SIGN_IN_OPTIONS_PATH}\""))
    );
    let reply = post_json(
        app,
        SIGN_IN_OPTIONS_PATH,
        "",
        Some(&csrf_of(&page.body)),
        &Value::Null,
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    let options = reply.json()["options"].clone();
    (reply.cookie.expect("session"), options)
}

/// Opens "Your passkeys" as `staff` and adds a passkey called `name` with `fake`.
async fn register(
    app: &App,
    pool: &PgPool,
    staff: &StaffUser,
    fake: &mut FakeAuthenticator,
    name: &str,
) -> Reply {
    let (cookie, csrf) = support::signed_in_at(pool, staff, app.clock.now_ts()).await;
    let page = get(app, PATH, Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let options = options_of(&page.body).expect("registration options");
    let credential = fake.create(&options, Alg::Es256);
    post_json(
        app,
        PATH,
        &cookie,
        Some(&csrf),
        &json!({ "credential": credential, "name": name }),
    )
    .await
}

/// Opens the sign-in page as a first-time visitor and answers its challenge.
async fn sign_in_with(
    app: &App,
    fake: &mut FakeAuthenticator,
    tamper: &Tamper,
) -> (Reply, String, String, Value) {
    let (cookie, options) = sign_in_options(app).await;
    let csrf = String::new();
    let credential = fake.get_with(&options, tamper);
    let body = json!({ "credential": credential });
    let reply = post_json(app, SIGN_IN_PATH, &cookie, Some(&csrf), &body).await;
    (reply, cookie, csrf, body)
}

async fn passkeys(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM staff_passkey")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// (to, subject) of every passkey notice.
async fn notices(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT to_address, subject FROM email_outbox
         WHERE kind = 'staff_passkey_changed' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

trait Now {
    fn now_ts(&self) -> Timestamp;
}

impl Now for FakeClock {
    fn now_ts(&self) -> Timestamp {
        domain::Clock::now(self)
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_sign_in_page_offers_a_passkey_with_options_for_our_rp_id(pool: PgPool) {
    let app = app(&pool);
    let page = get(&app, staff::LOGIN_PATH, None).await;
    assert!(page.body.contains(&english("staff-login-passkey")));
    assert!(
        page.body
            .contains(&format!("data-action=\"{SIGN_IN_PATH}\""))
    );
    assert!(page.body.contains("data-options=\"\""));
    let (_, options) = sign_in_options(&app).await;
    assert_eq!(options["rpId"], "broodvoorweldadigheid.nl");
    assert_eq!(options["userVerification"], "required");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sign_in_options_are_only_given_to_our_own_page(pool: PgPool) {
    let app = app(&pool);
    let reply = post_json(&app, SIGN_IN_OPTIONS_PATH, "", None, &Value::Null).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(reply.cookie, None);
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM http_session")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 0);

    let lan = app_at(&pool, "https://192.168.1.20:8443");
    let reply = post_json(&lan, SIGN_IN_OPTIONS_PATH, "", Some(""), &Value::Null).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn on_an_ip_address_there_are_no_passkeys(pool: PgPool) {
    let app = app_at(&pool, "https://192.168.1.20:8443");
    let page = get(&app, staff::LOGIN_PATH, None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("data-passkey"));
    assert!(page.body.contains(&english("staff-login-email")));
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let (cookie, _) = support::signed_in_at(&pool, &bas, start()).await;
    let mine = get(&app, PATH, Some(&cookie)).await;
    assert_eq!(mine.status, StatusCode::OK);
    assert!(!mine.body.contains("data-passkey"));
    assert!(mine.body.contains(&english("staff-passkeys-unavailable")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_staff_member_adds_a_passkey_signs_in_with_it_and_the_owners_hear_of_it(pool: PgPool) {
    add(&pool, "Eigenaar", Some("eigenaar@example.org"), Role::Owner).await;
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let mut fake = fake();
    let added = register(&app, &pool, &bas, &mut fake, "Work phone").await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    assert_eq!(added.json()["redirect"], format!("{PATH}?opgeslagen=1"));
    assert_eq!(passkeys(&pool).await, 1);
    assert_eq!(
        notices(&pool).await,
        [(
            "eigenaar@example.org".to_owned(),
            "Bas added a passkey".to_owned()
        )]
    );

    app.clock.advance(SignedDuration::from_hours(1));
    let (reply, before, _, _) = sign_in_with(&app, &mut fake, &Tamper::default()).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.json()["redirect"], "/staff");
    let cookie = reply.cookie.expect("a new session id");
    assert_ne!(cookie, before);
    let home = get(&app, "/staff", Some(&cookie)).await;
    assert_eq!(home.status, StatusCode::OK);
    assert!(home.body.contains(&english("staff-passkeys-link")));

    let (list_cookie, _) = support::signed_in_at(&pool, &bas, app.clock.now_ts()).await;
    let list = get(&app, PATH, Some(&list_cookie)).await;
    assert!(list.body.contains("Work phone"));
    assert!(!list.body.contains(&english("staff-passkeys-never")));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_sign_in_gets_a_fresh_challenge_and_a_challenge_works_once(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let mut fake = fake();
    register(&app, &pool, &bas, &mut fake, "Key").await;
    let bad = Tamper {
        bad_signature: true,
        ..Tamper::default()
    };
    let (reply, cookie, csrf, _) = sign_in_with(&app, &mut fake, &bad).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let answer = reply.json();
    assert_eq!(answer["error"], english("staff-passkey-failed"));
    let fresh = answer["options"].clone();
    assert!(fresh["challenge"].is_string());

    let retry = json!({ "credential": fake.get(&fresh) });
    let ok = post_json(&app, SIGN_IN_PATH, &cookie, Some(&csrf), &retry).await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
    let new_cookie = ok.cookie.expect("signed in");

    let page = get(&app, staff::LOGIN_PATH, Some(&new_cookie)).await;
    let csrf = csrf_of(&page.body);
    let replay = post_json(&app, SIGN_IN_PATH, &new_cookie, Some(&csrf), &retry).await;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_challenge_expires_after_5_minutes(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let mut fake = fake();
    register(&app, &pool, &bas, &mut fake, "Key").await;
    let (cookie, options) = sign_in_options(&app).await;
    app.clock.advance(SignedDuration::from_mins(5));
    let body = json!({ "credential": fake.get(&options) });
    let reply = post_json(&app, SIGN_IN_PATH, &cookie, Some(""), &body).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.json()["error"], english("staff-passkey-expired"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn passkey_posts_from_elsewhere_or_without_the_token_are_refused(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let mut fake = fake();
    register(&app, &pool, &bas, &mut fake, "Key").await;
    let (cookie, options) = sign_in_options(&app).await;
    let body = json!({ "credential": fake.get(&options) });
    let reply = post_json(&app, SIGN_IN_PATH, &cookie, None, &body).await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    let (cookie, _) = support::signed_in_at(&pool, &bas, start()).await;
    for csrf in [None, Some(""), Some("bogus")] {
        let reply = post_json(&app, PATH, &cookie, csrf, &json!({ "credential": {} })).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{csrf:?}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_deactivated_staff_member_cannot_sign_in_with_a_passkey(pool: PgPool) {
    add(&pool, "Eigenaar", None, Role::Owner).await;
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let mut fake = fake();
    register(&app, &pool, &bas, &mut fake, "Key").await;
    auth::staff::deactivate(&pool, bas.id).await.unwrap();
    let (reply, ..) = sign_in_with(&app, &mut fake, &Tamper::default()).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn passkeys_are_renamed_and_removed_by_their_owner_only(pool: PgPool) {
    add(&pool, "Eigenaar", Some("eigenaar@example.org"), Role::Owner).await;
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let eva = add(&pool, "Eva", Some("eva@example.org"), Role::Counter).await;
    let app = app(&pool);
    register(&app, &pool, &bas, &mut fake(), "Key").await;
    let id: i64 = sqlx::query_scalar("SELECT id FROM staff_passkey")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (eva_cookie, eva_csrf) = support::signed_in_at(&pool, &eva, start()).await;
    let theirs = post_form(
        &app,
        &format!("{PATH}/{id}/name"),
        &eva_cookie,
        &format!("_csrf={eva_csrf}&name-{id}=Mine"),
    )
    .await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);
    let theirs = post_form(
        &app,
        &format!("{PATH}/{id}/delete"),
        &eva_cookie,
        &format!("_csrf={eva_csrf}"),
    )
    .await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND);

    let (cookie, csrf) = support::signed_in_at(&pool, &bas, start()).await;
    let renamed = post_form(
        &app,
        &format!("{PATH}/{id}/name"),
        &cookie,
        &format!("_csrf={csrf}&name-{id}=Laptop"),
    )
    .await;
    assert_eq!(
        renamed.location.as_deref(),
        Some("/staff/passkeys?opgeslagen=1")
    );
    assert!(get(&app, PATH, Some(&cookie)).await.body.contains("Laptop"));
    let removed = post_form(
        &app,
        &format!("{PATH}/{id}/delete"),
        &cookie,
        &format!("_csrf={csrf}"),
    )
    .await;
    assert_eq!(
        removed.location.as_deref(),
        Some("/staff/passkeys?opgeslagen=1")
    );
    assert_eq!(passkeys(&pool).await, 0);
    let subjects: Vec<String> = notices(&pool).await.into_iter().map(|(_, s)| s).collect();
    assert_eq!(subjects, ["Bas added a passkey", "Bas removed a passkey"]);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_an_email_the_last_passkey_cannot_be_removed(pool: PgPool) {
    let bas = add(&pool, "Bas", None, Role::Baker).await;
    let app = app(&pool);
    register(&app, &pool, &bas, &mut fake(), "Key").await;
    let id: i64 = sqlx::query_scalar("SELECT id FROM staff_passkey")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (cookie, csrf) = support::signed_in_at(&pool, &bas, start()).await;
    let refused = post_form(
        &app,
        &format!("{PATH}/{id}/delete"),
        &cookie,
        &format!("_csrf={csrf}"),
    )
    .await;
    assert_eq!(refused.location.as_deref(), Some("/staff/passkeys?last=1"));
    assert_eq!(passkeys(&pool).await, 1);
    let page = get(&app, "/staff/passkeys?last=1", Some(&cookie)).await;
    assert!(
        page.body
            .contains(&unescape_text(&english("staff-passkeys-last")))
    );
}

/// Askama escapes the apostrophes in English texts.
fn unescape_text(text: &str) -> String {
    text.replace('\'', "&#39;")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_same_passkey_cannot_be_added_twice(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let eva = add(&pool, "Eva", Some("eva@example.org"), Role::Baker).await;
    let app = app(&pool);
    let mut fake = fake();
    register(&app, &pool, &bas, &mut fake, "Key").await;
    let stolen = fake.credential_id(0).to_vec();
    let (cookie, csrf) = support::signed_in_at(&pool, &eva, start()).await;
    let page = get(&app, PATH, Some(&cookie)).await;
    let options = options_of(&page.body).unwrap();
    let tamper = Tamper {
        attested_id: Some(stolen.clone()),
        response_id: Some(stolen),
        ..Tamper::default()
    };
    let credential = fake.create_with(&options, Alg::Es256, &tamper);
    let reply = post_json(
        &app,
        PATH,
        &cookie,
        Some(&csrf),
        &json!({ "credential": credential }),
    )
    .await;
    assert_eq!(reply.json()["redirect"], format!("{PATH}?duplicate=1"));
    assert_eq!(passkeys(&pool).await, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_registration_answer_needs_the_challenge_from_this_session(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let (cookie, _) = support::signed_in_at(&pool, &bas, start()).await;
    let page = get(&app, PATH, Some(&cookie)).await;
    let options = options_of(&page.body).unwrap();
    let credential = fake().create(&options, Alg::Es256);
    let (other, other_csrf) = support::signed_in_at(&pool, &bas, start()).await;
    let reply = post_json(
        &app,
        PATH,
        &other,
        Some(&other_csrf),
        &json!({ "credential": credential }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(passkeys(&pool).await, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_an_email_link_staff_without_a_passkey_are_asked_to_add_one(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let prompt = server::staff_passkey::after_link_sign_in(&app_state(&pool), bas.id).await;
    assert_eq!(prompt, "/staff/passkeys?prompt=1");
    register(&app, &pool, &bas, &mut fake(), "Key").await;
    let after = server::staff_passkey::after_link_sign_in(&app_state(&pool), bas.id).await;
    assert_eq!(after, "/staff");
    let lan = AppState::new(
        pool.clone(),
        Translator::dutch().unwrap(),
        Config::from_lookup(|key| match key {
            "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
            "PUBLIC_URL" => Some("https://192.168.1.20:8443".to_owned()),
            _ => None,
        })
        .unwrap(),
    );
    let eva = add(&pool, "Eva", Some("eva@example.org"), Role::Baker).await;
    assert_eq!(
        server::staff_passkey::after_link_sign_in(&lan, eva.id).await,
        "/staff"
    );

    let (cookie, _) = support::signed_in_at(&pool, &eva, start()).await;
    let page = get(&app, "/staff/passkeys?prompt=1", Some(&cookie)).await;
    assert!(page.body.contains(&english("staff-passkeys-skip")));
}

fn app_state(pool: &PgPool) -> AppState {
    AppState::new(
        pool.clone(),
        Translator::dutch().unwrap(),
        Config::from_lookup(|key| match key {
            "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
            "PUBLIC_URL" => Some(ORIGIN.to_owned()),
            _ => None,
        })
        .unwrap(),
    )
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_failed_registration_gets_a_fresh_challenge(pool: PgPool) {
    let bas = add(&pool, "Bas", Some("bas@example.org"), Role::Baker).await;
    let app = app(&pool);
    let (cookie, csrf) = support::signed_in_at(&pool, &bas, start()).await;
    let page = get(&app, PATH, Some(&cookie)).await;
    let options = options_of(&page.body).unwrap();
    app.clock.advance(SignedDuration::from_mins(5));
    let mut fake = fake();
    let late = fake.create(&options, Alg::Es256);
    let reply = post_json(
        &app,
        PATH,
        &cookie,
        Some(&csrf),
        &json!({ "credential": late }),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let answer = reply.json();
    assert_eq!(answer["error"], english("staff-passkey-expired"));
    let fresh = fake.create(&answer["options"], Alg::Es256);
    let ok = post_json(
        &app,
        PATH,
        &cookie,
        Some(&csrf),
        &json!({ "credential": fresh }),
    )
    .await;
    assert_eq!(ok.json()["redirect"], format!("{PATH}?opgeslagen=1"));
    assert_eq!(passkeys(&pool).await, 1);
}
