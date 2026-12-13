#![forbid(unsafe_code)]

mod support;
mod visitor;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use auth::{NewStaff, Permission, Role, StaffUser};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, State};
use axum::http::header::{CONTENT_TYPE, COOKIE, HOST, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::routing::get;
use db::PgPool;
use i18n::Translator;
use jiff::Timestamp;
use server::config::Config;
use server::staff::{Forbidden, Staff};
use server::{AppState, csrf, staff};
use support::signed_in_at;
use testkit::FakeClock;
use tokio::sync::{Notify, oneshot};
use tower::ServiceExt;

const LOCAL_PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5000);

const DEV_LOGIN: &[(&str, &str)] = &[("BIND_ADDR", "127.0.0.1:8080"), ("DEV_STAFF_LOGIN", "true")];

fn state(pool: PgPool, vars: &[(&str, &str)]) -> AppState {
    let config = Config::from_lookup(|key| {
        if key == "DATABASE_URL" {
            return Some("postgres://unused/db".to_string());
        }
        vars.iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| (*value).to_string())
    })
    .expect("config");
    AppState::new(pool, Translator::dutch().expect("Dutch texts"), config)
}

fn app(pool: PgPool, vars: &[(&str, &str)]) -> Router {
    server::router(state(pool, vars))
}

fn english(id: &str) -> String {
    Translator::english()
        .expect("English texts")
        .t(id, None)
        .expect("message")
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: impl axum::http::header::AsHeaderName) -> &str {
        self.headers
            .get(name)
            .map(|value| value.to_str().expect("ascii"))
            .unwrap_or_default()
    }

    /// The `name=value` part of the Set-Cookie header, if any.
    fn cookie(&self) -> Option<String> {
        self.headers.get(SET_COOKIE).map(|value| {
            value
                .to_str()
                .expect("ascii")
                .split(';')
                .next()
                .expect("pair")
                .to_string()
        })
    }
}

async fn send(app: &Router, mut request: Request<Body>) -> Reply {
    if request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_none()
    {
        request.extensions_mut().insert(ConnectInfo(LOCAL_PEER));
    }
    if !request.headers().contains_key(HOST) {
        request
            .headers_mut()
            .insert(HOST, HeaderValue::from_static("localhost:8080"));
    }
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    Reply {
        status,
        headers,
        body: String::from_utf8(bytes.to_vec()).expect("utf-8"),
    }
}

async fn get_with(app: &Router, path: &str, cookie: Option<&str>) -> Reply {
    let mut builder = Request::get(path);
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    send(app, builder.body(Body::empty()).expect("request")).await
}

/// A form post as a browser sends it from one of our own pages.
async fn post_form(app: &Router, path: &str, cookie: Option<&str>, body: &str) -> Reply {
    post_form_from(app, path, cookie, body, "same-origin").await
}

/// `fetch_site` is the browser's `Sec-Fetch-Site`: where the page with the form lives.
async fn post_form_from(
    app: &Router,
    path: &str,
    cookie: Option<&str>,
    body: &str,
    fetch_site: &str,
) -> Reply {
    let mut builder = Request::post(path)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header("sec-fetch-site", fetch_site);
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    send(
        app,
        builder.body(Body::from(body.to_string())).expect("request"),
    )
    .await
}

async fn add(pool: &PgPool, sub: &str, name: &str, role: Role) -> StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: sub.to_string(),
            name: name.to_string(),
            email: None,
            role,
        },
    )
    .await
    .expect("add staff")
}

async fn deactivate(pool: &PgPool, staff: &StaffUser) {
    sqlx::query("UPDATE staff_user SET active = false WHERE id = $1")
        .bind(staff.id.get())
        .execute(pool)
        .await
        .expect("deactivate");
}

fn assert_page(reply: &Reply, status: StatusCode, title: &str, text: &str) {
    assert_eq!(reply.status, status, "{}", reply.body);
    assert_eq!(reply.header(CONTENT_TYPE), "text/html; charset=utf-8");
    assert!(
        reply.body.contains(&english(title)),
        "{title}: {}",
        reply.body
    );
    assert!(
        reply.body.contains(&english(text)),
        "{text}: {}",
        reply.body
    );
}

/// The CSRF token in the page's meta tag.
fn token_in(page: &str) -> String {
    page.split("name=\"csrf-token\" content=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("csrf meta tag")
        .to_string()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_staff_page_without_a_session_redirects_to_login(pool: PgPool) {
    let reply = get_with(&app(pool, &[]), "/staff", None).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), staff::LOGIN_PATH);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_signed_in_staff_member_sees_the_staff_page(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bakker Bas", Role::Baker).await;
    let (cookie, _) = signed_in_at(&pool, &baker, Timestamp::now()).await;
    let page = get_with(&app(pool, &[]), "/staff", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("Bakker Bas"), "{}", page.body);
    assert!(page.body.contains(&english("staff-role-baker")));
    assert!(page.body.contains(&english("staff-logout")));
    assert!(page.body.contains(&format!("name=\"{}\"", csrf::FIELD)));
}

async fn manage_staff(
    State(state): State<AppState>,
    staff: Staff,
) -> Result<&'static str, Forbidden> {
    staff.require(&state, Permission::ManageStaff)?;
    Ok("beheer")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_role_without_the_permission_gets_the_english_403(pool: PgPool) {
    let counter = add(&pool, "uuid-counter", "Toonbank Tineke", Role::Counter).await;
    let owner = add(&pool, "uuid-owner", "Eigenaar", Role::Owner).await;
    let routes = Router::new().route("/staff/medewerkers", get(manage_staff));
    let app = server::with_shell(routes, state(pool.clone(), &[]));

    let (cookie, _) = signed_in_at(&pool, &counter, Timestamp::now()).await;
    let reply = get_with(&app, "/staff/medewerkers", Some(&cookie)).await;
    assert_page(
        &reply,
        StatusCode::FORBIDDEN,
        "staff-forbidden-title",
        "staff-forbidden-text",
    );

    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let reply = get_with(&app, "/staff/medewerkers", Some(&cookie)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body, "beheer");

    let reply = get_with(&app, "/staff/medewerkers", None).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), staff::LOGIN_PATH);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_deactivated_staff_member_loses_the_session(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let (cookie, _) = signed_in_at(&pool, &baker, Timestamp::now()).await;
    let app = app(pool.clone(), &[]);
    assert_eq!(
        get_with(&app, "/staff", Some(&cookie)).await.status,
        StatusCode::OK
    );
    deactivate(&pool, &baker).await;
    let reply = get_with(&app, "/staff", Some(&cookie)).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), staff::LOGIN_PATH);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn logout_needs_the_csrf_token_and_ends_the_session(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let (cookie, token) = signed_in_at(&pool, &baker, Timestamp::now()).await;
    let app = app(pool, &[]);

    let without = post_form(&app, "/staff/logout", Some(&cookie), "").await;
    assert_eq!(without.status, StatusCode::FORBIDDEN);
    let wrong = post_form(
        &app,
        "/staff/logout",
        Some(&cookie),
        &format!("{}=wrong", csrf::FIELD),
    )
    .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);
    assert_eq!(
        get_with(&app, "/staff", Some(&cookie)).await.status,
        StatusCode::OK,
        "still signed in"
    );

    let with = post_form(
        &app,
        "/staff/logout",
        Some(&cookie),
        &format!("{}={token}", csrf::FIELD),
    )
    .await;
    assert_eq!(with.status, StatusCode::SEE_OTHER);
    assert_eq!(with.header(LOCATION), "/");
    let after = get_with(&app, "/staff", Some(&cookie)).await;
    assert_eq!(after.status, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_dev_login_there_is_no_dev_form(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let app = app(pool.clone(), &[]);
    let reply = get_with(&app, staff::LOGIN_PATH, None).await;
    assert_email_form_only(&reply);

    let other = add(&pool, "uuid-other", "Ander", Role::Counter).await;
    let (cookie, token) = signed_in_at(&pool, &other, Timestamp::now()).await;
    let reply = post_form(
        &app,
        staff::DEV_LOGIN_PATH,
        Some(&cookie),
        &format!("{}={token}&staff_id={}", csrf::FIELD, baker.id.get()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND, "{}", reply.body);
    assert!(reply.cookie().is_none_or(|after| after == cookie));
}

/// The sign-in page with the email form and without the dev login form.
fn assert_email_form_only(reply: &Reply) {
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.body.contains(&english("staff-login-title")));
    assert!(reply.body.contains("name=\"email\""), "{}", reply.body);
    assert!(!reply.body.contains("name=\"staff_id\""), "{}", reply.body);
    assert!(
        !reply.body.contains(staff::DEV_LOGIN_PATH),
        "{}",
        reply.body
    );
    assert!(!reply.body.contains(&english("staff-dev-login-title")));
}

/// Opens the dev login page as a visitor who already has a session, say from the shop:
/// that session's cookie.
async fn dev_login_page(app: &Router, pool: &PgPool) -> String {
    let cookie = visitor::stored_session(pool).await;
    let reply = get_with(app, staff::LOGIN_PATH, Some(&cookie)).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.body.contains(&english("staff-dev-login-title")));
    assert!(reply.body.contains("name=\"staff_id\""));
    cookie
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn dev_login_signs_in_with_a_new_session_id(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bakker Bas", Role::Baker).await;
    let app = app(pool.clone(), DEV_LOGIN);
    let before = dev_login_page(&app, &pool).await;

    let reply = post_form(
        &app,
        staff::DEV_LOGIN_PATH,
        Some(&before),
        &format!("staff_id={}", baker.id.get()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    assert_eq!(reply.header(LOCATION), "/staff");
    let after = reply.cookie().expect("new cookie");
    assert_ne!(after, before, "the session id changes on sign-in");

    let page = get_with(&app, "/staff", Some(&after)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("Bakker Bas"));
    assert_eq!(token_in(&page.body).len(), 43, "signed in, so with a token");

    let old = get_with(&app, "/staff", Some(&before)).await;
    assert_eq!(
        old.status,
        StatusCode::SEE_OTHER,
        "the old session id is gone"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_first_time_visitor_signs_in_with_the_dev_login_in_one_step(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bakker Bas", Role::Baker).await;
    let app = app(pool, DEV_LOGIN);
    let page = get_with(&app, staff::LOGIN_PATH, None).await;
    assert_eq!(page.cookie(), None, "the sign-in page starts no session");
    let reply = post_form(
        &app,
        staff::DEV_LOGIN_PATH,
        None,
        &format!("staff_id={}", baker.id.get()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let cookie = reply.cookie().expect("signed in");
    assert_eq!(
        get_with(&app, "/staff", Some(&cookie)).await.status,
        StatusCode::OK
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn dev_login_from_another_site_is_refused(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let app = app(pool.clone(), DEV_LOGIN);
    let cookie = dev_login_page(&app, &pool).await;
    for elsewhere in ["cross-site", "same-site", "none"] {
        let reply = post_form_from(
            &app,
            staff::DEV_LOGIN_PATH,
            Some(&cookie),
            &format!("staff_id={}", baker.id.get()),
            elsewhere,
        )
        .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{elsewhere}");
    }
    assert_eq!(
        get_with(&app, "/staff", Some(&cookie)).await.status,
        StatusCode::SEE_OTHER
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn dev_login_refuses_unknown_and_inactive_staff(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    deactivate(&pool, &baker).await;
    let app = app(pool.clone(), DEV_LOGIN);
    for staff_id in [
        baker.id.get().to_string(),
        "999999".to_string(),
        "bas".to_string(),
    ] {
        let cookie = dev_login_page(&app, &pool).await;
        let reply = post_form(
            &app,
            staff::DEV_LOGIN_PATH,
            Some(&cookie),
            &format!("staff_id={staff_id}"),
        )
        .await;
        assert_page(
            &reply,
            StatusCode::FORBIDDEN,
            "staff-not-allowed-title",
            "staff-not-allowed-text",
        );
        assert_eq!(
            get_with(&app, "/staff", Some(&cookie)).await.status,
            StatusCode::SEE_OTHER,
            "{staff_id}"
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn dev_login_refuses_requests_from_elsewhere_or_through_a_proxy(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let app = app(pool.clone(), DEV_LOGIN);
    let remote = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 5000);

    let mut request = Request::get(staff::LOGIN_PATH)
        .body(Body::empty())
        .expect("request");
    request.extensions_mut().insert(ConnectInfo(remote));
    assert_email_form_only(&send(&app, request).await);
    let request = Request::get(staff::LOGIN_PATH)
        .header(HOST, "evil.example:8080")
        .body(Body::empty())
        .expect("request");
    assert_email_form_only(&send(&app, request).await);
    for header in ["x-forwarded-for", "forwarded", "x-real-ip"] {
        let request = Request::get(staff::LOGIN_PATH)
            .header(header, "192.0.2.10")
            .body(Body::empty())
            .expect("request");
        assert_email_form_only(&send(&app, request).await);
    }

    let cookie = dev_login_page(&app, &pool).await;
    let body = format!("staff_id={}", baker.id.get());
    let mut request = Request::post(staff::DEV_LOGIN_PATH)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, &cookie)
        .header("sec-fetch-site", "same-origin")
        .body(Body::from(body.clone()))
        .expect("request");
    request.extensions_mut().insert(ConnectInfo(remote));
    assert_eq!(send(&app, request).await.status, StatusCode::NOT_FOUND);
    let request = Request::post(staff::DEV_LOGIN_PATH)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, &cookie)
        .header("sec-fetch-site", "same-origin")
        .header(HOST, "evil.example")
        .body(Body::from(body.clone()))
        .expect("request");
    assert_eq!(send(&app, request).await.status, StatusCode::NOT_FOUND);
    let request = Request::post(staff::DEV_LOGIN_PATH)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(COOKIE, &cookie)
        .header("sec-fetch-site", "same-origin")
        .header("x-forwarded-for", "192.0.2.10")
        .body(Body::from(body))
        .expect("request");
    assert_eq!(send(&app, request).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        get_with(&app, "/staff", Some(&cookie)).await.status,
        StatusCode::SEE_OTHER
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn htmx_requests_without_a_login_get_hx_redirect(pool: PgPool) {
    let request = Request::get("/staff")
        .header("hx-request", "true")
        .body(Body::empty())
        .expect("request");
    let reply = send(&app(pool, &[]), request).await;
    assert_eq!(reply.status, StatusCode::NO_CONTENT);
    assert_eq!(reply.header("hx-redirect"), staff::LOGIN_PATH);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_role_change_applies_on_the_next_request(pool: PgPool) {
    let counter = add(&pool, "uuid-counter", "Tineke", Role::Counter).await;
    add(&pool, "uuid-owner", "Eigenaar", Role::Owner).await;
    let routes = Router::new().route("/staff/medewerkers", get(manage_staff));
    let app = server::with_shell(routes, state(pool.clone(), &[]));
    let (cookie, _) = signed_in_at(&pool, &counter, Timestamp::now()).await;
    assert_eq!(
        get_with(&app, "/staff/medewerkers", Some(&cookie))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    auth::staff::set_role(&pool, counter.id, Role::Owner)
        .await
        .expect("promote");
    assert_eq!(
        get_with(&app, "/staff/medewerkers", Some(&cookie))
            .await
            .status,
        StatusCode::OK
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_idle_login_ends_after_twelve_hours(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let start: Timestamp = "2026-11-24T09:00:00Z".parse().expect("timestamp");
    let clock = Arc::new(FakeClock::new(start));
    let app = server::router(state(pool.clone(), &[]).with_clock(clock.clone()));
    let (cookie, _) = signed_in_at(&pool, &baker, start).await;

    clock.advance(jiff::SignedDuration::from_hours(11));
    assert_eq!(
        get_with(&app, "/staff", Some(&cookie)).await.status,
        StatusCode::OK
    );
    clock.advance(jiff::SignedDuration::from_hours(12));
    let reply = get_with(&app, "/staff", Some(&cookie)).await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER);
    assert_eq!(reply.header(LOCATION), staff::LOGIN_PATH);
}

/// Holds a staff request open until the test lets it go.
#[derive(Clone)]
struct Gate {
    entered: Arc<std::sync::Mutex<Option<oneshot::Sender<()>>>>,
    release: Arc<Notify>,
}

async fn held(axum::Extension(gate): axum::Extension<Gate>, _staff: Staff) -> &'static str {
    let entered = gate
        .entered
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(entered) = entered {
        let _ = entered.send(());
    }
    gate.release.notified().await;
    "klaar"
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_request_in_flight_cannot_undo_logout(pool: PgPool) {
    let baker = add(&pool, "uuid-baker", "Bas", Role::Baker).await;
    let (cookie, token) = signed_in_at(&pool, &baker, Timestamp::now()).await;
    let (entered_tx, entered_rx) = oneshot::channel();
    let gate = Gate {
        entered: Arc::new(std::sync::Mutex::new(Some(entered_tx))),
        release: Arc::new(Notify::new()),
    };
    let state = state(pool, &[]);
    let routes = Router::new()
        .route("/staff", get(server::backoffice::today::page))
        .route("/staff/logout", axum::routing::post(staff::logout))
        .route("/staff/held", get(held))
        .layer(axum::Extension(gate.clone()));
    let app = server::with_shell(routes, state);

    let in_flight = tokio::spawn({
        let app = app.clone();
        let cookie = cookie.clone();
        async move { get_with(&app, "/staff/held", Some(&cookie)).await }
    });
    entered_rx
        .await
        .expect("the held request is in its handler");

    let logout = post_form(
        &app,
        "/staff/logout",
        Some(&cookie),
        &format!("{}={token}", csrf::FIELD),
    )
    .await;
    assert_eq!(logout.status, StatusCode::SEE_OTHER);

    gate.release.notify_one();
    let held = in_flight.await.expect("held request");
    assert_eq!(held.status, StatusCode::OK, "{}", held.body);

    let after = get_with(&app, "/staff", Some(&cookie)).await;
    assert_eq!(after.status, StatusCode::SEE_OTHER, "logout stays done");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn signing_in_on_a_shared_browser_ends_the_previous_login(pool: PgPool) {
    let first = add(&pool, "uuid-first", "Eerste", Role::Counter).await;
    let second = add(&pool, "uuid-second", "Tweede", Role::Baker).await;
    let (cookie, token) = signed_in_at(&pool, &first, Timestamp::now()).await;
    let app = app(pool.clone(), DEV_LOGIN);
    let reply = post_form(
        &app,
        staff::DEV_LOGIN_PATH,
        Some(&cookie),
        &format!("{}={token}&staff_id={}", csrf::FIELD, second.id.get()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::SEE_OTHER, "{}", reply.body);
    let left: Vec<i64> = sqlx::query_scalar("SELECT staff_id FROM staff_login")
        .fetch_all(&pool)
        .await
        .expect("logins");
    assert_eq!(left, [second.id.get()]);
}

/// The staff menu as served: a rail of icons on a phone that gets labels on wide screens,
/// with the section of the current page marked for screen readers and the rail.
fn staff_menu(page: &str) -> &str {
    let start = page.find("<nav class=\"staff-rail").expect("staff rail");
    let end = page[start..].find("</nav>").expect("end of the menu") + start + "</nav>".len();
    &page[start..end]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_staff_menu_marks_the_section_of_the_page(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);
    let home = get_with(&app, "/staff", Some(&cookie)).await;
    assert_eq!(home.status, StatusCode::OK, "{}", home.body);
    insta::assert_snapshot!(staff_menu(&home.body));
    let deeper = get_with(&app, "/staff/bake-days/new", Some(&cookie)).await;
    assert_eq!(deeper.status, StatusCode::OK, "{}", deeper.body);
    let menu = staff_menu(&deeper.body);
    assert_eq!(menu.matches("aria-current").count(), 1, "{menu}");
    assert!(
        menu.contains("<a class=\"staff-nav-link\" href=\"/staff/bake-days\" title=\"Bread Drops\" aria-current=\"true\">"),
        "{menu}"
    );
}

/// The bottom bar a phone shows instead of the rail.
fn staff_bar(page: &str) -> &str {
    let start = page.find("<nav class=\"staff-bar\"").expect("bottom bar");
    let end = page[start..].find("</nav>").expect("end of the bar") + start + "</nav>".len();
    &page[start..end]
}

/// The targets of the links with exactly this class, in page order.
fn hrefs<'a>(html: &'a str, class: &str) -> Vec<&'a str> {
    let opening = format!("<a class=\"{class}\" href=\"");
    html.match_indices(&opening)
        .map(|(at, _)| {
            let rest = &html[at + opening.len()..];
            &rest[..rest.find('"').expect("end of href")]
        })
        .collect()
}

/// Text a screen reader reads for a piece of markup: everything outside tags.
fn text_of(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    text.trim().to_owned()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_phone_gets_a_bottom_bar_with_four_sections_and_more(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);
    let home = get_with(&app, "/staff", Some(&cookie)).await;
    assert_eq!(home.status, StatusCode::OK, "{}", home.body);
    let bar = staff_bar(&home.body);
    assert_eq!(
        hrefs(bar, "staff-bar-link"),
        [
            "/staff",
            "/staff/bake-days",
            "/staff/orders",
            "/staff/recipes",
            "/staff/menu"
        ],
        "{bar}"
    );
    for id in [
        "vandaag-title",
        "staff-nav-bake-days",
        "staff-nav-orders",
        "staff-nav-recipes",
        "staff-more",
    ] {
        assert!(
            bar.contains(&format!("</span>{}</a>", english(id))),
            "{id}: {bar}"
        );
    }

    for (path, marked, current) in [
        ("/staff", "/staff", "page"),
        ("/staff/bake-days", "/staff/bake-days", "page"),
        ("/staff/orders", "/staff/orders", "page"),
        ("/staff/recipes", "/staff/recipes", "page"),
        ("/staff/menu", "/staff/menu", "page"),
        ("/staff/bake-days/new", "/staff/bake-days", "true"),
        ("/staff/settings", "/staff/menu", "true"),
        ("/staff/reports", "/staff/menu", "true"),
        ("/staff/name", "/staff/menu", "true"),
        ("/staff/passkeys", "/staff/menu", "true"),
    ] {
        let page = get_with(&app, path, Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK, "{path}: {}", page.body);
        let bar = staff_bar(&page.body);
        assert_eq!(bar.matches("aria-current").count(), 1, "{path}: {bar}");
        assert!(
            bar.contains(&format!("href=\"{marked}\" aria-current=\"{current}\">")),
            "{path}: {bar}"
        );
    }
}

/// "More" holds every section of the rail that the bar leaves out, so a new section
/// cannot be missing on a phone; a section the role may not open is in neither.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn more_lists_every_section_the_bar_leaves_out(pool: PgPool) {
    let app = app(pool.clone(), &[]);
    for (sub, role) in [
        ("uuid-owner", Role::Owner),
        ("uuid-baker", Role::Baker),
        ("uuid-counter", Role::Counter),
    ] {
        let staff = add(&pool, sub, "Medewerker Mo", role).await;
        let (cookie, _) = signed_in_at(&pool, &staff, Timestamp::now()).await;
        let page = get_with(&app, "/staff/menu", Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK, "{role:?}: {}", page.body);
        let main = &page.body[page.body.find("<main").expect("main")..];
        assert!(main.contains(&english("staff-more")), "{role:?}");

        let rail = hrefs(staff_menu(&page.body), "staff-nav-link");
        let bar: Vec<&str> = hrefs(staff_bar(&page.body), "staff-bar-link")
            .into_iter()
            .filter(|path| *path != "/staff/menu")
            .collect();
        let more: Vec<&str> = hrefs(main, "staff-more-link")
            .into_iter()
            .filter(|path| !["/staff/zoeken", "/staff/name", "/staff/passkeys"].contains(path))
            .collect();
        assert!(bar.iter().all(|path| !more.contains(path)), "{role:?}");
        let mut both = [bar.clone(), more.clone()].concat();
        both.sort_unstable();
        let mut all = rail.clone();
        all.sort_unstable();
        assert_eq!(both, all, "{role:?}");
        for path in rail.iter().chain(&bar).chain(&more) {
            let opened = get_with(&app, path, Some(&cookie)).await;
            assert_eq!(opened.status, StatusCode::OK, "{role:?} {path}");
        }
        if role == Role::Counter {
            assert_eq!(bar, ["/staff", "/staff/orders", "/staff/pickups"]);
            let pickups = get_with(&app, "/staff/pickups", Some(&cookie)).await;
            let active = staff_bar(&pickups.body);
            assert!(active.contains("href=\"/staff/pickups\" aria-current=\"page\""));
            assert!(!active.contains("href=\"/staff/menu\" aria-current"));
        } else {
            assert_eq!(bar.len(), 4, "{role:?}");
        }

        let journal = role.can(Permission::Production);
        assert_eq!(rail.contains(&"/staff/logboek"), journal, "{role:?}");
        assert_eq!(more.contains(&"/staff/logboek"), journal, "{role:?}");
        assert!(!bar.contains(&"/staff/logboek"), "{role:?}");

        assert!(main.contains("<strong>Medewerker Mo</strong>"), "{role:?}");
        assert!(main.contains("<form method=\"post\" action=\"/staff/logout\">"));
        assert!(
            main.contains(&format!("name=\"{}\"", csrf::FIELD)),
            "{main}"
        );
        assert!(main.contains(&english("staff-logout")), "{role:?}");
    }
}

/// Every link and button in the rail and the bar has a name a screen reader can read, and
/// the rail's links, which show only an icon below lg, also show it as a tooltip.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_menu_link_has_an_accessible_name(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);
    let page = get_with(&app, "/staff/orders", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    let rail = staff_menu(&page.body);
    let mut links = 0;
    for (menu, needs_title) in [(rail, true), (staff_bar(&page.body), false)] {
        for (at, _) in menu.match_indices("<a ") {
            let link = &menu[at..at + menu[at..].find("</a>").expect("end of link")];
            let opening = &link[..link.find('>').expect("end of tag")];
            links += 1;
            assert!(
                !text_of(link).is_empty() || opening.contains("aria-label=\""),
                "no name: {link}"
            );
            if needs_title {
                assert!(opening.contains(" title=\""), "no tooltip: {link}");
            }
        }
    }
    assert!(links > 10, "found only {links} links");
    let toggle = &rail[rail.find("<button").expect("toggle")..];
    assert!(toggle.contains(" title=\""), "{toggle}");
    assert!(!text_of(toggle).is_empty(), "{toggle}");
}

/// ADR 0055: the shell carries the colour of the section, every menu entry has an icon,
/// and the rail stays narrow when the toggle in design/app.js left the cookie.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_staff_shell_shows_the_section_colour_and_remembers_a_narrow_rail(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);
    let wide = "<nav class=\"staff-rail\" id=\"staff-rail\"";
    let narrow = "<nav class=\"staff-rail staff-rail-compact\" id=\"staff-rail\"";

    let page = get_with(&app, "/staff/bake-days/new", Some(&cookie)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(
        page.body
            .contains("<div class=\"staff-shell staff-app\" data-accent=\"terracotta\">"),
        "{}",
        page.body
    );
    assert!(page.body.contains("/static/staff.css?v="), "{}", page.body);
    let menu = staff_menu(&page.body);
    assert!(menu.starts_with(wide), "{menu}");
    assert_eq!(
        menu.matches("<a class=\"staff-nav-link\"").count(),
        menu.matches("<svg class=\"icon\"").count() - 3,
        "an icon per entry, one on Zoeken, two on the toggle: {menu}"
    );
    assert!(menu.contains("aria-pressed=\"false\""), "{menu}");
    assert!(
        menu.contains(&format!(
            "<span class=\"staff-rail-label\">{}</span>",
            english("staff-nav-bake-days")
        )),
        "{menu}"
    );

    let reports = get_with(&app, "/staff/reports", Some(&cookie)).await;
    assert!(
        reports.body.contains("data-accent=\"none\""),
        "{}",
        reports.body
    );

    let compact = format!("{cookie}; staff_nav=compact");
    let page = get_with(&app, "/staff/orders", Some(&compact)).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert!(page.body.contains("data-accent=\"blue\""), "{}", page.body);
    let menu = staff_menu(&page.body);
    assert!(menu.starts_with(narrow), "{menu}");
    assert!(menu.contains("aria-pressed=\"true\""), "{menu}");

    let other = format!("{cookie}; staff_nav=wide");
    let page = get_with(&app, "/staff/orders", Some(&other)).await;
    assert!(staff_menu(&page.body).starts_with(wide), "{}", page.body);
}

/// The shop keeps its own look (ADR 0023): no staff stylesheet, shell or rail.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn shop_pages_do_not_load_the_staff_style(pool: PgPool) {
    let app = app(pool, &[]);
    for path in [
        "/",
        "/drops",
        "/contact",
        "/faq",
        "/inloggen",
        "/meldingen",
        "/stemmen",
        "/bestaat-niet",
    ] {
        let page = get_with(&app, path, Some("staff_nav=compact")).await;
        let status = if path == "/bestaat-niet" {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::OK
        };
        assert_eq!(page.status, status, "{path}: {}", page.body);
        for needle in [
            "staff.css",
            "staff-shell",
            "staff-rail",
            "staff-main",
            "data-accent",
        ] {
            assert!(!page.body.contains(needle), "{path}: {needle}");
        }
        assert!(
            page.body
                .contains("<main id=\"inhoud\" class=\"site-main site-main-bands\">"),
            "{path}"
        );
        let tone = match path {
            "/drops" => "peach",
            "/inloggen" => "lilac",
            "/stemmen" => "butter",
            _ => "sky",
        };
        assert!(
            page.body
                .contains(&format!("<div class=\"panel\" data-tone=\"{tone}\">"))
                || page
                    .body
                    .contains(&format!("<section class=\"panel\" data-tone=\"{tone}\"")),
            "{path}: {tone}"
        );
    }
}

fn dutch(id: &str) -> String {
    Translator::dutch()
        .expect("Dutch texts")
        .t(id, None)
        .expect("message")
}

/// ADR 0060: the back office is English, the shop stays Dutch.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_pages_are_english_and_the_shop_stays_dutch(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);
    for (path, heading) in [
        ("/staff", "vandaag-title"),
        ("/staff/bake-days", "staff-nav-bake-days"),
        ("/staff/products", "staff-nav-products"),
        ("/staff/ingredients", "staff-nav-ingredients"),
        ("/staff/recipes", "staff-nav-recipes"),
        ("/staff/costing", "staff-nav-costing"),
        ("/staff/reports", "reports-title"),
        ("/staff/orders", "staff-nav-orders"),
    ] {
        let page = get_with(&app, path, Some(&cookie)).await;
        assert_eq!(page.status, StatusCode::OK, "{path}: {}", page.body);
        assert!(page.body.contains("<html lang=\"en-GB\">"), "{path}");
        assert!(page.body.contains(&english(heading)), "{path}: {heading}");
        assert!(page.body.contains(&english("quick-search-open")), "{path}");
        assert!(!page.body.contains(&dutch("quick-search-open")), "{path}");
    }

    let missing = get_with(&app, "/staff/does-not-exist", Some(&cookie)).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert!(missing.body.contains("<html lang=\"en-GB\">"));
    assert!(missing.body.contains(&english("error-not-found-title")));

    let refused = post_form(&app, "/staff/logout", Some(&cookie), "").await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert!(
        refused.body.contains("<html lang=\"en-GB\">"),
        "{}",
        refused.body
    );
    assert!(refused.body.contains(&english("error-forbidden-title")));

    for path in ["/", "/faq", "/does-not-exist"] {
        let page = get_with(&app, path, None).await;
        assert!(page.body.contains("<html lang=\"nl\">"), "{path}");
        assert!(page.body.contains(&dutch("skip-to-content")), "{path}");
        assert!(!page.body.contains(&english("skip-to-content")), "{path}");
    }
}

/// An unknown back-office address shows the 404 in the staff frame, with a way back to
/// Vandaag; the shop's 404 and the trailing-slash redirect stay as they are.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unknown_staff_paths_get_a_staff_404(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);

    for cookie in [Some(cookie.as_str()), None] {
        let missing = get_with(&app, "/staff/does-not-exist", cookie).await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
        assert!(
            missing.body.contains("class=\"staff-shell"),
            "{}",
            missing.body
        );
        assert!(missing.body.contains(&english("error-not-found-title")));
        assert!(
            missing.body.contains(&format!(
                "<a href=\"/staff\">{}</a>",
                english("error-back-today")
            )),
            "{}",
            missing.body
        );
        assert!(!missing.body.contains(&english("error-back-home")));
    }

    let signed_in = get_with(&app, "/staff/does-not-exist", Some(&cookie)).await;
    assert!(
        staff_menu(&signed_in.body).contains("href=\"/staff/logboek\""),
        "the signed-in menu: {}",
        signed_in.body
    );
    let signed_out = get_with(&app, "/staff/does-not-exist", None).await;
    assert!(!staff_menu(&signed_out.body).contains("href=\"/staff/logboek\""));
    let wrong_method = get_with(&app, "/staff/logout", Some(&cookie)).await;
    assert_eq!(wrong_method.status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(
        staff_menu(&wrong_method.body).contains("href=\"/staff/logboek\""),
        "{}",
        wrong_method.body
    );

    let shop = get_with(&app, "/does-not-exist", None).await;
    assert_eq!(shop.status, StatusCode::NOT_FOUND);
    assert!(!shop.body.contains("staff-shell"));

    let slash = get_with(&app, "/staff/does-not-exist/", None).await;
    assert_eq!(slash.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(
        slash.headers.get(LOCATION).map(HeaderValue::as_bytes),
        Some(&b"/staff/does-not-exist"[..])
    );
}

/// The customer reads the refund description at their bank, so it stays Dutch.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_refund_description_stays_dutch(pool: PgPool) {
    let state = state(pool, &[]);
    let number = orders::order::OrderNumber { year: 2026, seq: 7 };
    assert_eq!(
        server::backoffice::orders::refund_description(&state, number),
        "Terugbetaling bestelling 2026-0007 bij Brood voor Weldadigheid"
    );
}

/// The back office and its sign-in pages keep their own look (ADR 0055, ADR 0064): no shop
/// stylesheet, no shop class on the body, and the sign-in page keeps its old header.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_pages_do_not_load_the_shop_style(pool: PgPool) {
    let owner = add(&pool, "uuid-owner", "Eigenaar Eva", Role::Owner).await;
    let (cookie, _) = signed_in_at(&pool, &owner, Timestamp::now()).await;
    let app = app(pool, &[]);
    for (path, cookie) in [
        ("/staff", Some(cookie.as_str())),
        ("/staff/bake-days/new", Some(cookie.as_str())),
        ("/staff/nope", Some(cookie.as_str())),
        (staff::LOGIN_PATH, None),
    ] {
        let page = get_with(&app, path, cookie).await;
        assert!(page.body.contains("</head>\n<body>\n"), "{path}");
        for needle in [
            "shop.css",
            "shop-page",
            "class=\"shop\"",
            "logo-disc",
            "site-nav",
        ] {
            assert!(!page.body.contains(needle), "{path}: {needle}");
        }
    }
    let login = get_with(&app, staff::LOGIN_PATH, None).await;
    assert_eq!(login.status, StatusCode::OK);
    assert!(
        login
            .body
            .contains("<a class=\"site-brand\" href=\"/\">\n<img class=\"logo logo-header\""),
        "{}",
        login.body
    );
    assert!(login.body.contains("<hr class=\"rule\">"), "{}", login.body);
}
