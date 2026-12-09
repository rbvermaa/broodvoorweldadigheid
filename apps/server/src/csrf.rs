use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use tower_sessions::Session;

use crate::customer_session::CUSTOMER_KEY;
use crate::pages;
use crate::staff_session::STAFF_KEY;
use crate::state::AppState;

pub const FIELD: &str = "_csrf";
pub const HEADER: &str = "x-csrf-token";
const FETCH_SITE: &str = "sec-fetch-site";
const SESSION_KEY: &str = "csrf_token";
const TOKEN_BYTES: usize = 32;
/// Same as axum's default body limit, so a form that passes here also passes `Form`.
const FORM_LIMIT: usize = 2 * 1024 * 1024;

/// The CSRF token of a session with a login, created on first use. Put it in a hidden
/// `_csrf` field or pass it to `Layout::with_csrf_token`. Empty for a session without a
/// login: nothing is stored for it, so showing a page to a new visitor starts no session,
/// and [`verify`] asks the browser where the request came from instead (ADR 0073).
///
/// # Errors
/// Fails when the session store cannot be read or written.
pub async fn token(session: &Session) -> Result<String, tower_sessions::session::Error> {
    if !has_login(session).await? {
        return Ok(String::new());
    }
    if let Some(token) = session.get::<String>(SESSION_KEY).await? {
        return Ok(token);
    }
    let mut bytes = [0_u8; TOKEN_BYTES];
    rand::rng().fill(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    session.insert(SESSION_KEY, &token).await?;
    Ok(token)
}

async fn has_login(session: &Session) -> Result<bool, tower_sessions::session::Error> {
    for key in [CUSTOMER_KEY, STAFF_KEY] {
        if session.get_value(key).await?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Drops the session's CSRF token; the next page gets a new one.
///
/// # Errors
/// Fails when the session store cannot be read or written.
pub async fn forget(session: &Session) -> Result<(), tower_sessions::session::Error> {
    session.remove::<String>(SESSION_KEY).await.map(|_| ())
}

/// Checks every request that can change state. With a customer or staff login on the
/// session it must carry the session's token, in the `X-CSRF-Token` header (HTMX, through
/// app.js) or a urlencoded `_csrf` field. Without a login the browser must say that the
/// request comes from one of our own pages ([`from_own_page`]).
pub async fn verify(
    State(state): State<AppState>,
    session: Session,
    request: Request,
    next: Next,
) -> Response {
    if is_safe(request.method()) {
        return next.run(request).await;
    }
    match has_login(&session).await {
        Ok(true) => {}
        Ok(false) => {
            let https_only = state.config.cookie_secure;
            return if from_own_page(request.headers(), request.uri(), https_only) {
                next.run(request).await
            } else {
                forbidden(&state, "not sent from one of our own pages")
            };
        }
        Err(error) => {
            tracing::error!(%error, "cannot load the session");
            return pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
        }
    }
    let expected = match session.get::<String>(SESSION_KEY).await {
        Ok(Some(token)) => token,
        Ok(None) => return forbidden(&state, "no CSRF token in the session"),
        Err(error) => {
            tracing::error!(%error, "cannot load the session");
            return pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    if let Some(sent) = request.headers().get(HEADER) {
        return if constant_time_eq(sent.as_bytes(), expected.as_bytes()) {
            next.run(request).await
        } else {
            forbidden(&state, "wrong CSRF header")
        };
    }
    if !is_urlencoded_form(&request) {
        return forbidden(&state, "no CSRF header");
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, FORM_LIMIT).await else {
        return forbidden(&state, "form body unreadable or too large");
    };
    if form_field(&bytes, FIELD).is_some_and(|sent| constant_time_eq(sent, expected.as_bytes())) {
        next.run(Request::from_parts(parts, Body::from(bytes)))
            .await
    } else {
        forbidden(&state, "missing or wrong CSRF form field")
    }
}

fn forbidden(state: &AppState, reason: &'static str) -> Response {
    tracing::warn!(reason, "CSRF check failed");
    pages::error(state, StatusCode::FORBIDDEN)
}

/// Whether the browser says the request comes from a page of this site: same scheme, host
/// and port. Browsers set `Sec-Fetch-Site` and `Origin` themselves; a page cannot change
/// them. Without `Sec-Fetch-Site` (an old browser, or plain http on a LAN address) the
/// `Origin` must name the host the request was sent to, and be https when `https_only`.
/// A request with neither is refused.
fn from_own_page(headers: &HeaderMap, uri: &Uri, https_only: bool) -> bool {
    if let Some(site) = headers.get(FETCH_SITE) {
        return site.as_bytes() == b"same-origin";
    }
    let origin = headers
        .get(ORIGIN)
        .and_then(|value| value.to_str().ok())
        .and_then(|origin| origin.split_once("://"));
    let host = headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| uri.authority().map(axum::http::uri::Authority::as_str));
    match (origin, host) {
        (Some((scheme, origin_host)), Some(host)) => {
            origin_host.eq_ignore_ascii_case(host)
                && (!https_only || scheme.eq_ignore_ascii_case("https"))
        }
        _ => false,
    }
}

fn is_safe(method: &Method) -> bool {
    matches!(
        *method,
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE
    )
}

fn is_urlencoded_form(request: &Request) -> bool {
    request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| {
            mime.trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        })
}

/// The raw value of the first `name=` pair. The token is base64url and the name is plain
/// ASCII, so neither is ever percent-encoded.
fn form_field<'a>(body: &'a [u8], name: &str) -> Option<&'a [u8]> {
    body.split(|&b| b == b'&').find_map(|pair| {
        let mut parts = pair.splitn(2, |&b| b == b'=');
        (parts.next()? == name.as_bytes()).then(|| parts.next().unwrap_or_default())
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_field_finds_the_first_matching_pair() {
        assert_eq!(form_field(b"a=1&_csrf=abc&b=2", FIELD), Some(&b"abc"[..]));
        assert_eq!(form_field(b"_csrf=one&_csrf=two", FIELD), Some(&b"one"[..]));
        assert_eq!(form_field(b"_csrf", FIELD), Some(&b""[..]));
        assert_eq!(form_field(b"x_csrf=abc", FIELD), None);
        assert_eq!(form_field(b"", FIELD), None);
    }

    #[test]
    fn constant_time_eq_compares_length_and_bytes() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(constant_time_eq(b"", b""));
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
                value.parse().expect("value"),
            );
        }
        headers
    }

    #[test]
    fn fetch_site_must_be_same_origin() {
        let uri = Uri::from_static("/contact");
        assert!(from_own_page(
            &headers(&[("sec-fetch-site", "same-origin")]),
            &uri,
            false
        ));
        for other in ["same-site", "cross-site", "none", ""] {
            let sent = headers(&[
                ("sec-fetch-site", other),
                ("origin", "https://bvw.test"),
                ("host", "bvw.test"),
            ]);
            assert!(!from_own_page(&sent, &uri, false), "{other}");
        }
    }

    #[test]
    fn without_fetch_site_the_origin_must_name_the_host() {
        let uri = Uri::from_static("/contact");
        let own = [
            ("https://bvw.test", "bvw.test"),
            ("http://192.168.1.20:8080", "192.168.1.20:8080"),
            ("https://BVW.test", "bvw.test"),
        ];
        for (origin, host) in own {
            let sent = headers(&[("origin", origin), ("host", host)]);
            assert!(from_own_page(&sent, &uri, false), "{origin}");
        }
        let other = [
            ("https://evil.test", "bvw.test"),
            ("https://sub.bvw.test", "bvw.test"),
            ("https://bvw.test:8443", "bvw.test"),
            ("https://bvw.test.evil.test", "bvw.test"),
            ("null", "bvw.test"),
            ("bvw.test", "bvw.test"),
        ];
        for (origin, host) in other {
            let sent = headers(&[("origin", origin), ("host", host)]);
            assert!(!from_own_page(&sent, &uri, false), "{origin}");
        }
        assert!(!from_own_page(
            &headers(&[("host", "bvw.test")]),
            &uri,
            false
        ));
        assert!(!from_own_page(
            &headers(&[("origin", "https://bvw.test")]),
            &uri,
            false
        ));
        assert!(!from_own_page(&HeaderMap::new(), &uri, false));
    }

    #[test]
    fn where_cookies_are_https_only_so_is_the_origin() {
        let uri = Uri::from_static("/contact");
        let http = headers(&[("origin", "http://bvw.test"), ("host", "bvw.test")]);
        assert!(from_own_page(&http, &uri, false));
        assert!(!from_own_page(&http, &uri, true));
        let https = headers(&[("origin", "HTTPS://bvw.test"), ("host", "bvw.test")]);
        assert!(from_own_page(&https, &uri, true));
        let fetch_site = headers(&[("sec-fetch-site", "same-origin")]);
        assert!(from_own_page(&fetch_site, &uri, true));
    }
    #[test]
    fn the_request_target_counts_as_the_host_when_there_is_no_host_header() {
        let uri = Uri::from_static("https://bvw.test/contact");
        assert!(from_own_page(
            &headers(&[("origin", "https://bvw.test")]),
            &uri,
            false
        ));
        assert!(!from_own_page(
            &headers(&[("origin", "https://evil.test")]),
            &uri,
            false
        ));
    }

    #[test]
    fn only_read_only_methods_skip_the_check() {
        for method in [Method::GET, Method::HEAD, Method::OPTIONS, Method::TRACE] {
            assert!(is_safe(&method), "{method}");
        }
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(!is_safe(&method), "{method}");
        }
    }
}
