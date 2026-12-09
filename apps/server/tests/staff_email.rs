//! Staff sign-in by emailed one-time link over HTTP (F13, ADR 0062).
#![forbid(unsafe_code)]

mod visitor;

use std::net::SocketAddr;
use std::sync::Arc;

use auth::staff_link::{LINK_VALID, LINKS_PER_WINDOW};
use auth::{NewStaff, Role, StaffUser};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, SET_COOKIE};
use axum::http::{Request, StatusCode};
use db::PgPool;
use i18n::Translator;
use jiff::{SignedDuration, Timestamp};
use server::AppState;
use server::config::Config;
use server::staff;
use server::staff_email::LINK_PATH;
use testkit::FakeClock;
use tower::ServiceExt;

const ORIGIN: &str = "https://broodvoorweldadigheid.nl";
const BAS: &str = "bas@example.org";

fn english(id: &str) -> String {
    Translator::english().unwrap().t(id, None).unwrap()
}

struct App {
    router: Router,
    clock: Arc<FakeClock>,
}

async fn app_with(pool: &PgPool, vars: &[(&str, &str)]) -> App {
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
        "PUBLIC_URL" => Some(ORIGIN.to_owned()),
        _ => vars
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_owned()),
    })
    .unwrap();
    let clock = Arc::new(FakeClock::new(
        "2026-10-28T12:00:00Z".parse::<Timestamp>().unwrap(),
    ));
    let router = server::router(
        AppState::new(pool.clone(), Translator::dutch().unwrap(), config).with_clock(clock.clone()),
    );
    App { router, clock }
}

async fn app(pool: &PgPool) -> App {
    app_with(pool, &[]).await
}

async fn add(pool: &PgPool, sub: &str, email: Option<&str>, role: Role) -> StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: sub.to_owned(),
            name: "Bakker Bas".to_owned(),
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
    cache_control: Option<String>,
    body: String,
}

async fn send(app: &App, ip: &str, mut request: Request<Body>) -> Reply {
    request.extensions_mut().insert(ConnectInfo(
        format!("{ip}:4000").parse::<SocketAddr>().unwrap(),
    ));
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
    let cache_control = header(CACHE_CONTROL);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    Reply {
        status,
        cookie,
        location,
        cache_control,
        body: String::from_utf8(bytes.to_vec()).unwrap(),
    }
}

async fn get_from(app: &App, ip: &str, path: &str, cookie: Option<&str>) -> Reply {
    let mut request = Request::get(path);
    if let Some(cookie) = cookie.filter(|cookie| !cookie.is_empty()) {
        request = request.header(COOKIE, cookie);
    }
    send(app, ip, request.body(Body::empty()).unwrap()).await
}

async fn get(app: &App, path: &str, cookie: Option<&str>) -> Reply {
    get_from(app, "192.0.2.7", path, cookie).await
}

fn form_post(path: &str, cookie: Option<&str>) -> axum::http::request::Builder {
    let mut request = Request::post(path).header(CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(cookie) = cookie.filter(|cookie| !cookie.is_empty()) {
        request = request.header(COOKIE, cookie);
    }
    request
}

/// A form post as a browser sends it from one of our own pages.
async fn post_from(app: &App, ip: &str, path: &str, cookie: Option<&str>, body: &str) -> Reply {
    let request = form_post(path, cookie).header("sec-fetch-site", "same-origin");
    send(app, ip, request.body(Body::from(body.to_owned())).unwrap()).await
}

async fn post(app: &App, path: &str, cookie: Option<&str>, body: &str) -> Reply {
    post_from(app, "192.0.2.7", path, cookie, body).await
}

/// A form post as it arrives from a page on another site.
async fn post_from_elsewhere(app: &App, path: &str, cookie: Option<&str>, body: &str) -> Reply {
    let request = form_post(path, cookie).header("sec-fetch-site", "cross-site");
    send(
        app,
        "192.0.2.7",
        request.body(Body::from(body.to_owned())).unwrap(),
    )
    .await
}

/// The page's CSRF token; empty on a page for a visitor who is not signed in.
fn csrf_of(body: &str) -> String {
    let marker = "name=\"_csrf\" value=\"";
    let Some(start) = body.find(marker).map(|at| at + marker.len()) else {
        return String::new();
    };
    let end = start + body[start..].find('"').unwrap();
    body[start..end].to_owned()
}

/// The session cookie, if `path` set one, and the page's CSRF token.
async fn session_at(app: &App, path: &str) -> (String, String) {
    let page = get(app, path, None).await;
    assert_eq!(page.status, StatusCode::OK, "{path}: {}", page.body);
    (page.cookie.unwrap_or_default(), csrf_of(&page.body))
}

async fn ask_from(app: &App, ip: &str, email: &str) -> Reply {
    let (cookie, token) = session_at(app, staff::LOGIN_PATH).await;
    let body = format!("_csrf={token}&email={}", email.replace('@', "%40"));
    post_from(app, ip, staff::LOGIN_PATH, Some(&cookie), &body).await
}

async fn ask(app: &App, email: &str) -> Reply {
    ask_from(app, "192.0.2.7", email).await
}

/// (to, subject, text) of every staff sign-in mail.
async fn mails(pool: &PgPool) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT to_address, subject, text_body FROM email_outbox
         WHERE kind = 'staff_login_link' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn last_link(pool: &PgPool) -> String {
    let (_, _, text) = mails(pool).await.pop().expect("a sign-in mail");
    let prefix = format!("{ORIGIN}{LINK_PATH}/");
    let start = text.find(&prefix).expect("link") + ORIGIN.len();
    text[start..start + LINK_PATH.len() + 1 + 43].to_owned()
}

/// Opens the link's page and presses its button; the reply to the POST and the cookie
/// from before.
async fn follow(app: &App, link: &str) -> (Reply, String) {
    let (cookie, token) = session_at(app, link).await;
    let reply = post(app, link, Some(&cookie), &format!("_csrf={token}")).await;
    (reply, cookie)
}

async fn logins(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM staff_login")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_sign_in_page_asks_for_an_email_in_english(pool: PgPool) {
    let app = app(&pool).await;
    let page = get(&app, staff::LOGIN_PATH, None).await;
    assert_eq!(page.status, StatusCode::OK);
    for id in [
        "staff-login-title",
        "staff-login-email",
        "staff-login-submit",
    ] {
        assert!(page.body.contains(&english(id)), "{id}");
    }
    assert!(page.cookie.is_none(), "the sign-in page starts no session");
    assert!(!page.body.contains("name=\"_csrf\""));
    assert!(page.body.contains("lang=\"en-GB\""));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn asking_for_a_link_from_another_site_is_refused(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    let reply = post_from_elsewhere(&app, staff::LOGIN_PATH, None, "email=bas%40example.org").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert!(mails(&pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_address_gets_the_same_answer_and_only_active_staff_get_mail(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let tim = add(&pool, "uuid-tim", Some("tim@example.org"), Role::Counter).await;
    sqlx::query("UPDATE staff_user SET active = false WHERE id = $1")
        .bind(tim.id.get())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO customer (email, name, created_at) VALUES ($1, 'Klant', now())")
        .bind("klant@example.org")
        .execute(&pool)
        .await
        .unwrap();
    let app = app(&pool).await;
    let known = ask(&app, "Bas@Example.org").await;
    assert_eq!(known.status, StatusCode::OK);
    assert!(known.body.contains(&english("staff-login-sent-title")));
    assert!(known.body.contains("15 minutes"), "{}", known.body);
    for other in [
        "onbekend@example.org",
        "tim@example.org",
        "klant@example.org",
    ] {
        let reply = ask(&app, other).await;
        assert_eq!(reply.status, known.status, "{other}");
        assert_eq!(reply.body, known.body, "{other}");
    }

    let mails = mails(&pool).await;
    assert_eq!(mails.len(), 1);
    let (to, subject, text) = &mails[0];
    assert_eq!(to, BAS);
    assert_eq!(subject, &english("email-staff-login-subject"));
    assert!(text.contains(&format!("{ORIGIN}{LINK_PATH}/")), "{text}");
    assert!(text.contains("15 minutes"), "{text}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_address_gets_a_limited_number_of_links_without_noticing(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    let first = ask_from(&app, "192.0.2.1", BAS).await;
    for n in 2..=5 {
        let reply = ask_from(&app, &format!("192.0.2.{n}"), BAS).await;
        assert_eq!(reply.status, first.status);
        assert_eq!(reply.body, first.body);
    }
    assert_eq!(
        mails(&pool).await.len(),
        usize::try_from(LINKS_PER_WINDOW).unwrap()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sign_in_requests_share_the_login_rate_limit(pool: PgPool) {
    let app = app(&pool).await;
    let (cookie, token) = session_at(&app, staff::LOGIN_PATH).await;
    let body = format!("_csrf={token}&email=iemand%40example.org");
    for _ in 1..10 {
        let reply = post(&app, staff::LOGIN_PATH, Some(&cookie), &body).await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let limited = post(&app, staff::LOGIN_PATH, Some(&cookie), &body).await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    let link = get(&app, &format!("{LINK_PATH}/{}", "x".repeat(43)), None).await;
    assert_eq!(link.status, StatusCode::TOO_MANY_REQUESTS);
    let other = post_from(&app, "192.0.2.99", staff::LOGIN_PATH, Some(&cookie), &body).await;
    assert_eq!(other.status, StatusCode::OK);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_bad_address_shows_the_form_again(pool: PgPool) {
    let app = app(&pool).await;
    let reply = ask(&app, "geen-adres").await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(reply.body.contains(&english("staff-login-email-error")));
    assert!(reply.body.contains("value=\"geen-adres\""));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn opening_the_link_does_not_sign_in_and_pressing_the_button_does_once(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    ask(&app, BAS).await;
    let link = last_link(&pool).await;

    let page = get(&app, &link, None).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&english("staff-login-link-submit")));
    assert_eq!(page.cache_control.as_deref(), Some("private, no-store"));
    assert!(page.cookie.is_none(), "opening the link starts no session");
    assert_eq!(logins(&pool).await, 0, "opening the link does not sign in");
    assert_eq!(
        get(&app, "/staff", None).await.status,
        StatusCode::SEE_OTHER
    );

    let before = visitor::stored_session(&pool).await;
    let page = get(&app, &link, Some(&before)).await;
    let body = format!("_csrf={}", csrf_of(&page.body));
    let reply = post(&app, &link, Some(&before), &body).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(reply.location.as_deref(), Some("/staff/passkeys?prompt=1"));
    let after = reply.cookie.expect("a new session id");
    assert_ne!(after, before, "the session id changes on sign-in");
    assert_eq!(logins(&pool).await, 1);
    assert_eq!(
        get(&app, "/staff", Some(&after)).await.status,
        StatusCode::OK
    );
    assert_eq!(
        get(&app, "/staff", Some(&before)).await.status,
        StatusCode::SEE_OTHER,
        "the old session id is not signed in"
    );

    let used = get(&app, &link, None).await;
    assert_eq!(used.status, StatusCode::NOT_FOUND);
    assert!(
        used.body
            .contains(&english("staff-login-link-failed-title"))
    );
    let (cookie, token) = session_at(&app, staff::LOGIN_PATH).await;
    let again = post(&app, &link, Some(&cookie), &format!("_csrf={token}")).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    assert_eq!(logins(&pool).await, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn signing_in_with_the_link_from_another_site_is_refused(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    ask(&app, BAS).await;
    let link = last_link(&pool).await;
    let (cookie, _) = session_at(&app, &link).await;
    let reply = post_from_elsewhere(&app, &link, Some(&cookie), "").await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);
    assert_eq!(logins(&pool).await, 0);
    let (reply, _) = follow(&app, &link).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "the link still works");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_expired_link_signs_nobody_in(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    ask(&app, BAS).await;
    let link = last_link(&pool).await;
    app.clock.advance(LINK_VALID - SignedDuration::from_secs(1));
    assert_eq!(get(&app, &link, None).await.status, StatusCode::OK);
    app.clock.advance(SignedDuration::from_secs(1));
    let page = get(&app, &link, None).await;
    assert_eq!(page.status, StatusCode::NOT_FOUND);
    let (cookie, token) = session_at(&app, staff::LOGIN_PATH).await;
    let reply = post(&app, &link, Some(&cookie), &format!("_csrf={token}")).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(logins(&pool).await, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_deactivated_staff_member_cannot_use_an_outstanding_link(pool: PgPool) {
    add(&pool, "uuid-owner", None, Role::Owner).await;
    let bas = add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    ask(&app, BAS).await;
    let link = last_link(&pool).await;
    let (cookie, token) = session_at(&app, &link).await;
    auth::staff::deactivate(&pool, bas.id).await.unwrap();
    let reply = post(&app, &link, Some(&cookie), &format!("_csrf={token}")).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    assert_eq!(logins(&pool).await, 0);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_sign_in_mail_expires_with_its_link(pool: PgPool) {
    add(&pool, "uuid-bas", Some(BAS), Role::Baker).await;
    let app = app(&pool).await;
    ask(&app, BAS).await;
    let expires: bool = sqlx::query_scalar(
        "SELECT expires_at = created_at + interval '15 minutes' FROM email_outbox
         WHERE kind = 'staff_login_link'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(expires);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bootstrap_email_signs_in_as_the_first_owner(pool: PgPool) {
    let app = app_with(
        &pool,
        &[("BVW_BOOTSTRAP_OWNER_EMAIL", "eigenaar@example.org")],
    )
    .await;
    ask(&app, "eigenaar@example.org").await;
    let (reply, _) = follow(&app, &last_link(&pool).await).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let owner: (String, String) = sqlx::query_as("SELECT role, email FROM staff_user WHERE active")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        owner,
        ("owner".to_owned(), "eigenaar@example.org".to_owned())
    );
    assert_eq!(
        get(&app, "/staff", reply.cookie.as_deref()).await.status,
        StatusCode::OK
    );

    ask(&app, "iemand-anders@example.org").await;
    assert_eq!(mails(&pool).await.len(), 1, "no second bootstrap");
}
