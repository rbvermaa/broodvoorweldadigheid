#![forbid(unsafe_code)]

use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, ETAG, HOST, IF_NONE_MATCH,
    LOCATION, ORIGIN, REFERRER_POLICY, RETRY_AFTER, SET_COOKIE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use db::PgPool;
use i18n::Translator;
use server::config::Config;
use server::{AppState, assets, csrf, customer_session, rate_limit};
use tower::ServiceExt;
use tower_sessions::Session;

fn closed_port() -> u16 {
    let listener = StdTcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    port
}

/// For routes that never touch the database: the pool connects on first use only.
fn unused_pool() -> PgPool {
    let url = format!("postgres://postgres@127.0.0.1:{}/postgres", closed_port());
    db::connect_lazy(&url, Duration::from_millis(300)).expect("lazy pool")
}

fn state_with(pool: PgPool, vars: &[(&str, &str)]) -> AppState {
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

fn state(pool: PgPool) -> AppState {
    state_with(pool, &[])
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
    bytes: Vec<u8>,
    /// `bytes` as text; fonts are not UTF-8.
    body: String,
}

/// Sends from 192.0.2.7 unless the request names another peer.
async fn send(app: &Router, mut request: Request<Body>) -> Reply {
    if request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_none()
    {
        request.extensions_mut().insert(ConnectInfo(
            "192.0.2.7:5000".parse::<SocketAddr>().expect("addr"),
        ));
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
        body: String::from_utf8_lossy(&bytes).into_owned(),
        bytes: bytes.to_vec(),
    }
}

async fn get_path(app: &Router, path: &str) -> Reply {
    send(
        app,
        Request::get(path).body(Body::empty()).expect("request"),
    )
    .await
}

fn header(reply: &Reply, name: impl axum::http::header::AsHeaderName) -> &str {
    reply
        .headers
        .get(name)
        .map(|value| value.to_str().expect("ascii header"))
        .unwrap_or_default()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn home_renders_dutch_text_through_the_layout(pool: PgPool) {
    let app = server::router(state(pool));
    let reply = get_path(&app, "/").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(header(&reply, CONTENT_TYPE), "text/html; charset=utf-8");
    assert!(
        reply
            .body
            .starts_with("<!doctype html>\n<html lang=\"nl\">")
    );
    for id in [
        "app-name",
        "home-title",
        "home-intro",
        "skip-to-content",
        "tagline",
    ] {
        assert!(
            reply.body.contains(&dutch(id)),
            "{id} missing:\n{}",
            reply.body
        );
    }
    assert!(reply.body.contains("name=\"viewport\""));
    for name in assets::LINKED {
        let asset = assets::find(name).expect(name);
        assert!(reply.body.contains(&asset.url()), "{name} not linked");
    }
    assert!(reply.headers.get(SET_COOKIE).is_none());
    assert!(!reply.body.contains("name=\"csrf-token\""));
}

async fn sessions(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM http_session")
        .fetch_one(pool)
        .await
        .expect("count sessions")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_first_visit_sets_no_cookie_and_stores_no_session(pool: PgPool) {
    sqlx::query("UPDATE company SET drop_alerts = true")
        .execute(&pool)
        .await
        .expect("switch drop alerts on");
    let app = server::router(state(pool.clone()));
    for path in [
        "/",
        "/contact",
        "/staff/login",
        "/faq",
        "/drops",
        "/meldingen",
        "/stemmen",
        "/inloggen",
        "/inloggen/no-such-link",
        "/staff/login/link/no-such-link",
        "/bestelling/no-such-order",
        "/nope",
    ] {
        let reply = get_path(&app, path).await;
        assert!(reply.status != StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert!(reply.headers.get(SET_COOKIE).is_none(), "{path}");
        assert!(!reply.body.contains(csrf::FIELD), "{path}");
    }
    let login = get_path(&app, "/staff/login").await;
    assert!(
        login.body.contains("data-passkey=\"sign-in\""),
        "with the passkey button: {}",
        login.body
    );
    let meldingen = get_path(&app, "/meldingen").await;
    assert!(meldingen.body.contains("action=\"/meldingen\""));
    assert_eq!(sessions(&pool).await, 0);

    let stale = Request::get("/")
        .header(COOKIE, "bvw_session=AAAAAAAAAAAAAAAAAAAAAA")
        .body(Body::empty())
        .expect("request");
    send(&app, stale).await;
    assert_eq!(
        sessions(&pool).await,
        0,
        "an unknown cookie starts none either"
    );
}
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_footer_links_to_instagram_without_loading_anything_from_it(pool: PgPool) {
    let app = server::router(state(pool));
    let reply = get_path(&app, "/").await;
    let footer = &reply.body[reply.body.find("<footer").expect("footer")..];
    let start = footer
        .find("<a class=\"site-footer-social\" href=\"https://www.instagram.com/brood.voor.weldadigheid/\" rel=\"me noopener\"")
        .unwrap_or_else(|| panic!("{footer}"));
    let link = &footer[start..start + footer[start..].find("</a>").expect("closed link")];
    assert!(link.contains(&dutch("footer-instagram")), "{link}");
    assert!(link.contains("<svg"), "{link}");
    assert!(link.contains("aria-hidden=\"true\""), "{link}");
    assert_eq!(
        reply.body.matches("instagram.com").count(),
        1,
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn assets_and_unknown_pages_set_no_cookie() {
    let app = server::router(state(unused_pool()));
    for path in ["/static/app.css", "/nope", "/health"] {
        let reply = get_path(&app, path).await;
        assert!(reply.headers.get(SET_COOKIE).is_none(), "{path}");
    }
}

#[tokio::test]
async fn static_assets_have_type_etag_and_cache_headers() {
    let app = server::router(state(unused_pool()));
    for asset in assets::ASSETS.iter() {
        let versioned = get_path(&app, &asset.url()).await;
        assert_eq!(versioned.status, StatusCode::OK, "{}", asset.name);
        assert_eq!(header(&versioned, CONTENT_TYPE), asset.content_type);
        assert_eq!(header(&versioned, CACHE_CONTROL), assets::IMMUTABLE);
        assert_eq!(header(&versioned, ETAG), format!("\"{}\"", asset.hash));
        assert_eq!(versioned.bytes, asset.body.as_ref());

        let bare = get_path(&app, &format!("/static/{}", asset.name)).await;
        assert_eq!(bare.status, StatusCode::OK);
        assert_eq!(header(&bare, CACHE_CONTROL), assets::REVALIDATE);

        let stale = get_path(&app, &format!("/static/{}?v=0000", asset.name)).await;
        assert_eq!(header(&stale, CACHE_CONTROL), assets::REVALIDATE);

        let cached = send(
            &app,
            Request::get(asset.url())
                .header(IF_NONE_MATCH, format!("\"{}\"", asset.hash))
                .body(Body::empty())
                .expect("request"),
        )
        .await;
        assert_eq!(cached.status, StatusCode::NOT_MODIFIED);
        assert!(cached.body.is_empty());
        assert_eq!(header(&cached, CACHE_CONTROL), assets::IMMUTABLE);
    }
    let css = get_path(&app, "/static/app.css").await;
    assert_eq!(css.headers[CONTENT_TYPE], "text/css; charset=utf-8");
    let js = get_path(&app, "/static/htmx.min.js").await;
    assert_eq!(js.headers[CONTENT_TYPE], "text/javascript; charset=utf-8");
}

#[tokio::test]
async fn unknown_pages_and_assets_get_the_dutch_404_page() {
    let app = server::router(state(unused_pool()));
    for path in ["/bestaat-niet", "/static/evil.js", "/static/..%2Fapp.css"] {
        let reply = get_path(&app, path).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(header(&reply, CONTENT_TYPE), "text/html; charset=utf-8");
        assert!(
            reply.body.contains(&dutch("error-not-found-title")),
            "{path}"
        );
        assert!(
            reply.body.contains(&dutch("error-not-found-text")),
            "{path}"
        );
        assert!(reply.body.contains(&dutch("error-back-home")), "{path}");
    }
}

#[tokio::test]
async fn unmatched_paths_with_a_trailing_slash_redirect_without_it() {
    let app = server::router(state(unused_pool()));
    for (path, target) in [
        ("/staff/", "/staff"),
        ("/drops/?x=1", "/drops?x=1"),
        ("/staff//", "/staff"),
        ("/nope/", "/nope"),
        ("/health/", "/health"),
    ] {
        let reply = get_path(&app, path).await;
        assert_eq!(reply.status, StatusCode::PERMANENT_REDIRECT, "{path}");
        assert_eq!(header(&reply, LOCATION), target, "{path}");
    }
    let head = send(
        &app,
        Request::head("/staff/")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(head.status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(header(&head, LOCATION), "/staff");
}

#[tokio::test]
async fn trailing_slash_redirects_stay_on_this_site_and_skip_other_methods() {
    let app = server::router(state(unused_pool()));
    for path in ["//evil.example/", "///evil.example/", "/\\evil.example/"] {
        let reply = get_path(&app, path).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
        assert!(reply.headers.get(LOCATION).is_none(), "{path}");
    }
    let post = send(
        &app,
        Request::post("/staff/")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_ne!(post.status, StatusCode::PERMANENT_REDIRECT);
    assert!(post.headers.get(LOCATION).is_none());
    let options = send(
        &app,
        Request::options("/staff/")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(options.status, StatusCode::NOT_FOUND);
    assert!(options.headers.get(LOCATION).is_none());
    let unknown = get_path(&app, "/nope").await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_response_has_the_security_headers() {
    let app = server::router(state(unused_pool()));
    for path in ["/", "/static/app.css", "/nope"] {
        let reply = get_path(&app, path).await;
        let csp = header(&reply, CONTENT_SECURITY_POLICY);
        assert!(csp.contains("default-src 'self'"), "{path}: {csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{path}: {csp}");
        assert!(!csp.contains("unsafe-inline"), "{path}: {csp}");
        assert!(!csp.contains("unsafe-eval"), "{path}: {csp}");
        assert_eq!(header(&reply, X_CONTENT_TYPE_OPTIONS), "nosniff", "{path}");
        assert_eq!(
            header(&reply, REFERRER_POLICY),
            "strict-origin-when-cross-origin",
            "{path}"
        );
        let permissions = header(&reply, "permissions-policy");
        for feature in ["camera=()", "microphone=()", "geolocation=()", "payment=()"] {
            assert!(permissions.contains(feature), "{path}: {permissions}");
        }
        for allowed in ["publickey-credentials", "clipboard"] {
            assert!(!permissions.contains(allowed), "{path}: {permissions}");
        }
        assert_eq!(
            header(&reply, "cross-origin-opener-policy"),
            "same-origin",
            "{path}"
        );
        assert!(reply.headers.get("x-robots-tag").is_none(), "{path}");
    }
}

#[tokio::test]
async fn staff_pages_are_not_indexed() {
    let app = server::router(state(unused_pool()));
    for path in ["/staff", "/staff/", "/staff/login", "/staff/nope"] {
        let reply = get_path(&app, path).await;
        assert_eq!(header(&reply, "x-robots-tag"), "noindex", "{path}");
    }
    for path in ["/staffing", "/static/app.css"] {
        let reply = get_path(&app, path).await;
        assert!(reply.headers.get("x-robots-tag").is_none(), "{path}");
    }
}

/// Signs a made-up customer in on the session and gives its CSRF token.
async fn issue_token(session: Session) -> String {
    session
        .insert(customer_session::CUSTOMER_KEY, "a-login")
        .await
        .expect("sign in");
    csrf::token(&session).await.expect("token")
}

/// Puts something in the session, as the cart does, and gives the token for its forms.
async fn fill_cart(session: Session) -> String {
    session.insert("cart", 1).await.expect("cart");
    csrf::token(&session).await.expect("token")
}

async fn submitted(body: String) -> String {
    format!("ontvangen: {body}")
}

fn form_app(state: AppState) -> Router {
    let routes = Router::new()
        .route("/form", get(issue_token))
        .route("/cart", post(fill_cart))
        .route("/submit", post(submitted))
        .route("/htmx", post(|| async { "ok".into_response() }));
    server::with_shell(routes, state)
}

/// A fresh session with a login: its cookie (`name=value`) and its CSRF token.
async fn new_session(app: &Router) -> (String, String) {
    let reply = get_path(app, "/form").await;
    assert_eq!(reply.status, StatusCode::OK);
    let cookie = header(&reply, SET_COOKIE)
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string();
    (cookie, reply.body)
}

fn htmx_post(cookie: Option<&str>, token: Option<&str>) -> Request<Body> {
    let mut builder = Request::post("/htmx");
    if let Some(cookie) = cookie {
        builder = builder.header(COOKIE, cookie);
    }
    if let Some(token) = token {
        builder = builder.header(csrf::HEADER, token);
    }
    builder.body(Body::empty()).expect("request")
}

fn form_post(cookie: &str, body: String) -> Request<Body> {
    Request::post("/submit")
        .header(COOKIE, cookie)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(body))
        .expect("request")
}

fn assert_forbidden(reply: &Reply, case: &str) {
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{case}");
    assert!(
        reply.body.contains(&dutch("error-forbidden-title")),
        "{case}: {}",
        reply.body
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn csrf_accepts_the_session_token_in_header_or_form(pool: PgPool) {
    let app = form_app(state(pool));
    let (cookie, token) = new_session(&app).await;
    assert_eq!(token.len(), 43, "32 random bytes in base64url: {token}");

    let reply = send(&app, htmx_post(Some(&cookie), Some(&token))).await;
    assert_eq!(reply.status, StatusCode::OK);

    let body = format!("naam=Brood&{}={token}", csrf::FIELD);
    let reply = send(&app, form_post(&cookie, body.clone())).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.body,
        format!("ontvangen: {body}"),
        "body reaches the handler"
    );

    let again = send(
        &app,
        Request::get("/form")
            .header(COOKIE, &cookie)
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(
        again.body, token,
        "the token stays the same within a session"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn csrf_rejects_missing_wrong_and_foreign_tokens(pool: PgPool) {
    let app = form_app(state(pool));
    let (cookie, token) = new_session(&app).await;
    let (other_cookie, other_token) = new_session(&app).await;
    assert_ne!(cookie, other_cookie);
    assert_ne!(token, other_token);

    let cases = [
        ("no session, no token", htmx_post(None, None)),
        ("no session, a real token", htmx_post(None, Some(&token))),
        ("session, no token", htmx_post(Some(&cookie), None)),
        (
            "session, wrong token",
            htmx_post(Some(&cookie), Some("bogus")),
        ),
        ("session, empty token", htmx_post(Some(&cookie), Some(""))),
        (
            "token from another session",
            htmx_post(Some(&cookie), Some(&other_token)),
        ),
        (
            "form without the field",
            form_post(&cookie, "naam=Brood".to_string()),
        ),
        (
            "form with a wrong field",
            form_post(&cookie, format!("{}=bogus", csrf::FIELD)),
        ),
        (
            "form with another session's token",
            form_post(&cookie, format!("{}={other_token}", csrf::FIELD)),
        ),
        (
            "token as a prefix",
            htmx_post(Some(&cookie), Some(&token[..42])),
        ),
    ];
    for (case, request) in cases {
        let reply = send(&app, request).await;
        assert_forbidden(&reply, case);
    }

    let multipart = Request::post("/submit")
        .header(COOKIE, &cookie)
        .header(CONTENT_TYPE, "multipart/form-data; boundary=x")
        .body(Body::from(format!(
            "--x\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{token}\r\n--x--\r\n",
            csrf::FIELD
        )))
        .expect("request");
    assert_forbidden(&send(&app, multipart).await, "multipart needs the header");
}

/// `request` with the browser's `Sec-Fetch-Site`: where the page that sent it lives.
fn fetch_site(mut request: Request<Body>, site: &str) -> Request<Body> {
    request
        .headers_mut()
        .insert("sec-fetch-site", site.parse().expect("header"));
    request
}

/// `request` from a browser that sends no `Sec-Fetch-Site`, only where the page lives and
/// which host it asked for.
fn with_origin(mut request: Request<Body>, origin: &str, host: &str) -> Request<Body> {
    let headers = request.headers_mut();
    headers.insert(ORIGIN, origin.parse().expect("origin"));
    headers.insert(HOST, host.parse().expect("host"));
    request
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn with_a_login_a_post_from_our_own_page_still_needs_the_token(pool: PgPool) {
    let app = form_app(state(pool));
    let (cookie, token) = new_session(&app).await;
    let cases = [
        ("htmx", htmx_post(Some(&cookie), None)),
        ("form", form_post(&cookie, "naam=Brood".to_string())),
        ("wrong token", htmx_post(Some(&cookie), Some("bogus"))),
    ];
    for (case, request) in cases {
        let reply = send(&app, fetch_site(request, "same-origin")).await;
        assert_forbidden(&reply, case);
    }
    let reply = send(
        &app,
        fetch_site(htmx_post(Some(&cookie), Some(&token)), "same-origin"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_a_login_a_post_must_come_from_one_of_our_own_pages(pool: PgPool) {
    let app = form_app(state(pool.clone()));
    let (_, token) = new_session(&app).await;
    let post = || htmx_post(None, None);
    let cases = [
        ("no word from the browser", post()),
        ("another site", fetch_site(post(), "cross-site")),
        ("a sibling site", fetch_site(post(), "same-site")),
        ("not from a page", fetch_site(post(), "none")),
        (
            "another origin",
            with_origin(post(), "https://evil.example", "bvw.example"),
        ),
        (
            "another port",
            with_origin(post(), "https://bvw.example:8443", "bvw.example"),
        ),
        (
            "fetch metadata wins over the origin",
            fetch_site(
                with_origin(post(), "https://bvw.example", "bvw.example"),
                "cross-site",
            ),
        ),
        (
            "someone else's token",
            fetch_site(htmx_post(None, Some(&token)), "cross-site"),
        ),
    ];
    for (case, request) in cases {
        let reply = send(&app, request).await;
        assert_forbidden(&reply, case);
    }

    let reply = send(&app, fetch_site(post(), "same-origin")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.headers.get(SET_COOKIE).is_none());
    let reply = send(
        &app,
        with_origin(post(), "https://bvw.example", "bvw.example"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "an older browser");
    let form = Request::post("/submit")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("naam=Brood"))
        .expect("request");
    let reply = send(&app, fetch_site(form, "same-origin")).await;
    assert_eq!(reply.body, "ontvangen: naam=Brood", "without JavaScript");
    assert_eq!(sessions(&pool).await, 1, "only the signed-in one");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_session_without_a_login_has_no_token_and_the_same_rule(pool: PgPool) {
    let app = form_app(state(pool.clone()));
    let cart = Request::post("/cart").body(Body::empty()).expect("request");
    let reply = send(&app, fetch_site(cart, "same-origin")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.body, "",
        "no token for a visitor who is not signed in"
    );
    let cookie = header(&reply, SET_COOKIE)
        .split(';')
        .next()
        .expect("cookie pair")
        .to_string();
    assert!(cookie.starts_with("bvw_session="), "{cookie}");
    assert_eq!(sessions(&pool).await, 1);

    let reply = send(
        &app,
        fetch_site(htmx_post(Some(&cookie), None), "same-origin"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let reply = send(
        &app,
        fetch_site(htmx_post(Some(&cookie), None), "cross-site"),
    )
    .await;
    assert_forbidden(&reply, "another site, with the visitor's cookie");
    assert_forbidden(
        &send(&app, htmx_post(Some(&cookie), None)).await,
        "no word from the browser",
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn session_cookie_is_http_only_lax_and_secure(pool: PgPool) {
    let app = form_app(state(pool.clone()));
    let reply = get_path(&app, "/form").await;
    let cookie = header(&reply, SET_COOKIE);
    assert!(cookie.starts_with("bvw_session="), "{cookie}");
    for flag in ["HttpOnly", "SameSite=Lax", "Secure", "Path=/"] {
        assert!(
            cookie.split("; ").any(|part| part == flag),
            "{flag}: {cookie}"
        );
    }

    let local = form_app(state_with(pool, &[("COOKIE_SECURE", "false")]));
    let reply = get_path(&local, "/form").await;
    let cookie = header(&reply, SET_COOKIE);
    assert!(!cookie.split("; ").any(|part| part == "Secure"), "{cookie}");
    assert!(
        cookie.split("; ").any(|part| part == "HttpOnly"),
        "{cookie}"
    );
}

fn from_peer(path: &str, peer: &str) -> Request<Body> {
    let mut request = Request::get(path).body(Body::empty()).expect("request");
    request.extensions_mut().insert(ConnectInfo(
        format!("{peer}:5000").parse::<SocketAddr>().expect("addr"),
    ));
    request
}

#[tokio::test]
async fn over_the_rate_limit_gives_the_dutch_429_page() {
    let state = state(unused_pool());
    let limited = rate_limit::apply(
        Router::new().route("/probe", get(|| async { "ok" })),
        &state,
        Duration::from_secs(3600),
        2,
    );
    let app = server::with_shell(limited, state);

    for _ in 0..2 {
        let reply = send(&app, from_peer("/probe", "192.0.2.1")).await;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let reply = send(&app, from_peer("/probe", "192.0.2.1")).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(header(&reply, CONTENT_TYPE), "text/html; charset=utf-8");
    assert!(
        reply.body.contains(&dutch("error-too-many-title")),
        "{}",
        reply.body
    );
    assert!(reply.body.contains(&dutch("error-too-many-text")));
    let wait: u64 = header(&reply, RETRY_AFTER)
        .parse()
        .expect("Retry-After seconds");
    assert!(wait > 0);
    assert!(header(&reply, CONTENT_SECURITY_POLICY).contains("default-src 'self'"));

    let other = send(&app, from_peer("/probe", "192.0.2.2")).await;
    assert_eq!(other.status, StatusCode::OK, "limits are per client");
}

#[tokio::test]
async fn rate_limit_trusts_forwarded_for_only_from_the_proxy() {
    let state = state_with(unused_pool(), &[("TRUSTED_PROXY", "10.89.0.10")]);
    let limited = rate_limit::apply(
        Router::new().route("/probe", get(|| async { "ok" })),
        &state,
        Duration::from_secs(3600),
        1,
    );
    let app = server::with_shell(limited, state);
    let via_proxy = |client: &str| {
        let mut request = from_peer("/probe", "10.89.0.10");
        request
            .headers_mut()
            .insert("x-forwarded-for", client.parse().expect("header"));
        request
    };

    assert_eq!(
        send(&app, via_proxy("198.51.100.1")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, via_proxy("198.51.100.2")).await.status,
        StatusCode::OK,
        "another client behind the proxy has its own quota"
    );
    assert_eq!(
        send(&app, via_proxy("198.51.100.1")).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        send(&app, via_proxy("6.6.6.6, 198.51.100.1")).await.status,
        StatusCode::TOO_MANY_REQUESTS,
        "a spoofed first entry does not reset the quota"
    );
}

#[tokio::test]
async fn every_route_but_health_shares_a_generous_limit_per_client() {
    let app = server::router(state(unused_pool()));
    for n in 0..240 {
        let reply = send(&app, from_peer("/static/app.css", "192.0.2.1")).await;
        assert_eq!(reply.status, StatusCode::OK, "request {n}");
    }
    let mut limited = None;
    for _ in 0..100 {
        let reply = send(&app, from_peer("/nope", "192.0.2.1")).await;
        if reply.status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(reply);
            break;
        }
    }
    let limited = limited.expect("over the limit within 100 more requests");
    assert!(limited.body.contains(&dutch("error-too-many-title")));
    assert!(header(&limited, CONTENT_SECURITY_POLICY).contains("default-src 'self'"));

    let other = send(&app, from_peer("/static/app.css", "192.0.2.2")).await;
    assert_eq!(other.status, StatusCode::OK, "limits are per client");
    for _ in 0..3 {
        let reply = send(&app, from_peer("/health", "192.0.2.1")).await;
        assert_ne!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn using_a_session_moves_its_expiry_forward(pool: PgPool) {
    let app = form_app(state(pool.clone()));
    let (cookie, token) = new_session(&app).await;
    sqlx::query("UPDATE http_session SET expiry_date = now() + interval '1 day'")
        .execute(&pool)
        .await
        .expect("age the session");

    let reply = send(&app, htmx_post(Some(&cookie), Some(&token))).await;
    assert_eq!(reply.status, StatusCode::OK);
    let refreshed = header(&reply, SET_COOKIE);
    assert!(
        refreshed.starts_with(&cookie),
        "same session, new cookie: {refreshed}"
    );
    let days_left: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expiry_date - now())::float8 / 86400 FROM http_session",
    )
    .fetch_one(&pool)
    .await
    .expect("expiry");
    assert!(days_left > 13.0, "{days_left}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn health_and_assets_never_touch_the_session(pool: PgPool) {
    let app = form_app(state(pool.clone()));
    let (cookie, _) = new_session(&app).await;
    for path in ["/health", "/static/app.css"] {
        let reply = send(
            &app,
            Request::get(path)
                .header(COOKIE, &cookie)
                .body(Body::empty())
                .expect("request"),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert!(reply.headers.get(SET_COOKIE).is_none(), "{path}");
    }
}

#[tokio::test]
async fn wrong_method_and_odd_queries_get_dutch_pages_or_work() {
    let app = server::router(state(unused_pool()));
    let reply = send(
        &app,
        Request::delete("/").body(Body::empty()).expect("request"),
    )
    .await;
    // CSRF runs first: without a session even a DELETE is refused before routing.
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    let asset = &assets::ASSETS[1];
    let reply = get_path(&app, &format!("{}&v=other&v=", asset.url())).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(header(&reply, CACHE_CONTROL), assets::IMMUTABLE);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn wrong_method_gets_the_dutch_405_page(pool: PgPool) {
    let routes = Router::new()
        .route("/form", get(issue_token))
        .route("/alleen-lezen", get(|| async { "ok" }));
    let app = server::with_shell(routes, state(pool));
    let (cookie, token) = new_session(&app).await;
    let reply = send(
        &app,
        Request::post("/alleen-lezen")
            .header(COOKIE, &cookie)
            .header(csrf::HEADER, &token)
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(
        reply.body.contains(&dutch("error-method-title")),
        "{}",
        reply.body
    );
}

#[tokio::test]
async fn fonts_are_served_from_static_fonts() {
    let app = server::router(state(unused_pool()));
    for name in [
        "fonts/oswald.woff2",
        "fonts/inter.woff2",
        "fonts/baloo2.woff2",
        "fonts/figtree.woff2",
    ] {
        let asset = assets::find(name).expect(name);
        let reply = get_path(&app, &asset.url()).await;
        assert_eq!(reply.status, StatusCode::OK, "{name}");
        assert_eq!(header(&reply, CONTENT_TYPE), "font/woff2");
        assert!(reply.bytes.starts_with(b"wOF2"), "{name}");
    }
    let css = get_path(&app, &assets::find("fonts.css").expect("fonts.css").url()).await;
    assert!(
        css.body.contains("/static/fonts/inter.woff2?v="),
        "{}",
        css.body
    );
    let reply = get_path(&app, "/static/fonts/nope.woff2").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn gallery_is_off_unless_turned_on() {
    let app = server::router(state(unused_pool()));
    let reply = get_path(&app, "/gallery").await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn gallery_renders_and_its_dialog_posts_back_opgeslagen(pool: PgPool) {
    let app = server::router(state_with(pool, &[("GALLERY", "true")]));
    let reply = get_path(&app, "/gallery").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(&dutch("gallery-long-word")));
    assert!(reply.headers.get(SET_COOKIE).is_none());
    let saved = send(
        &app,
        Request::post("/gallery")
            .header("sec-fetch-site", "same-origin")
            .header("HX-Request", "true")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK);
    assert!(saved.body.contains(&dutch("saved")), "{}", saved.body);
    assert!(saved.body.contains("class=\"saved\""), "{}", saved.body);

    let plain = send(
        &app,
        Request::post("/gallery")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("request"),
    )
    .await;
    assert_eq!(
        plain.status,
        StatusCode::SEE_OTHER,
        "no htmx: back to the page"
    );
    assert_eq!(header(&plain, axum::http::header::LOCATION), "/gallery");
}

/// Every `href="…"` and `src="…"` of the `<link>` and `<script>` tags in `html`.
fn linked_urls(html: &str) -> Vec<&str> {
    html.split('<')
        .filter(|tag| tag.starts_with("link ") || tag.starts_with("script "))
        .filter_map(|tag| {
            let at = tag.find(" href=\"").or_else(|| tag.find(" src=\""))?;
            let rest = &tag[at..];
            let rest = &rest[rest.find('"')? + 1..];
            rest.split('"').next()
        })
        .collect()
}

/// The shop look (ADR 0064) is self-hosted: a shop page links its styles, scripts and
/// icons only from /static/, and the stylesheets load fonts only from /static/fonts/.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn shop_pages_load_styles_and_fonts_only_from_this_server(pool: PgPool) {
    let app = server::router(state(pool));
    for path in ["/", "/drops", "/faq", "/contact", "/inloggen"] {
        let reply = get_path(&app, path).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert!(
            reply.body.contains("<body class=\"shop-page shop\">"),
            "{path}"
        );
        let urls = linked_urls(&reply.body);
        assert!(urls.len() >= assets::LINKED.len(), "{path}: {urls:?}");
        for url in &urls {
            assert!(url.starts_with("/static/"), "{path} links {url}");
        }
        let shop_css = assets::find("shop.css").expect("shop.css").url();
        assert!(urls.contains(&shop_css.as_str()), "{path}: {urls:?}");
        for needle in ["fonts.googleapis.com", "fonts.gstatic.com", "@import"] {
            assert!(!reply.body.contains(needle), "{path}: {needle}");
        }
    }
    let mut fonts = 0;
    for name in [
        "fonts.css",
        "tokens.css",
        "app.css",
        "components.css",
        "shop.css",
    ] {
        let css = get_path(&app, &assets::find(name).expect(name).url()).await;
        assert_eq!(css.status, StatusCode::OK, "{name}");
        assert!(!css.body.contains("@import"), "{name}");
        assert!(!css.body.contains("//"), "{name} names another host");
        for (at, _) in css.body.match_indices("url(") {
            let url = &css.body[at..];
            assert!(url.starts_with("url(\"/static/fonts/"), "{name}: {url:.60}");
            fonts += 1;
        }
    }
    assert_eq!(fonts, 4, "Oswald, Inter, Baloo 2 and Figtree");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_shop_menu_marks_the_current_page(pool: PgPool) {
    let app = server::router(state(pool));
    let reply = get_path(&app, "/faq").await;
    let menu = &reply.body[reply.body.find("<nav class=\"site-nav\"").expect("menu")..];
    let menu = &menu[..menu.find("</nav>").expect("closed menu")];
    assert!(
        menu.contains(&format!("aria-label=\"{}\"", dutch("site-nav-label"))),
        "{menu}"
    );
    assert!(
        menu.contains(&format!(
            "<a href=\"/faq\" aria-current=\"page\">{}</a>",
            dutch("site-nav-faq")
        )),
        "{menu}"
    );
    assert_eq!(menu.matches("aria-current").count(), 1, "{menu}");
    for (path, id) in [
        ("/drops", "site-nav-drops"),
        ("/contact", "site-nav-contact"),
        ("/inloggen", "site-nav-login"),
    ] {
        assert!(
            menu.contains(&format!("<a href=\"{path}\">{}</a>", dutch(id))),
            "{menu}"
        );
    }
}

#[tokio::test]
async fn security_txt_points_at_private_reporting_without_an_email_address() {
    let now: jiff::Timestamp = "2026-12-09T10:00:00.75Z".parse().expect("timestamp");
    let app = server::router(
        state(unused_pool()).with_clock(std::sync::Arc::new(testkit::FakeClock::new(now))),
    );
    let reply = get_path(&app, "/.well-known/security.txt").await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(header(&reply, CONTENT_TYPE), "text/plain; charset=utf-8");
    assert_eq!(
        reply.body,
        "Contact: https://github.com/rbvermaa/broodvoorweldadigheid/security/advisories/new\n\
         Expires: 2027-12-09T10:00:00Z\n\
         Policy: https://github.com/rbvermaa/broodvoorweldadigheid/blob/main/SECURITY.md\n\
         Preferred-Languages: nl, en\n"
    );
    assert!(!reply.body.contains('@'));
    assert_eq!(header(&reply, X_CONTENT_TYPE_OPTIONS), "nosniff");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_one_click_unsubscribe_is_limited_with_the_security_headers(pool: PgPool) {
    let app = server::router(state(pool));
    let mut limited = None;
    for _ in 0..340 {
        let mut request = from_peer("/meldingen/afmelden/no-such-link", "192.0.2.1");
        *request.method_mut() = axum::http::Method::POST;
        let reply = send(&app, request).await;
        if reply.status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(reply);
            break;
        }
        assert_ne!(reply.status, StatusCode::FORBIDDEN, "no CSRF check here");
    }
    let limited = limited.expect("over the limit within 340 requests");
    assert!(header(&limited, CONTENT_SECURITY_POLICY).contains("default-src 'self'"));
}
