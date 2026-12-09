use axum::extract::State;
use axum::http::header::{
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderName, HeaderValue, Uri};
use axum::response::{IntoResponse, Response};
use jiff::{SignedDuration, Timestamp};

use crate::AppState;

/// No inline scripts or styles: that also enforces the "no inline styles" rule from
/// "Design system and UX" in the browser. The checkout form redirects to Mollie's hosted
/// checkout, and browsers apply `form-action` to that redirect too. `blob:` images are the
/// thumbnails of photos about to be uploaded (recipe import).
pub const CSP: &str = "default-src 'self'; base-uri 'none'; object-src 'none'; \
    frame-ancestors 'none'; img-src 'self' blob:; form-action 'self' https://www.mollie.com";

/// Passkeys (`publickey-credentials-*`) and the copy button (`clipboard-write`) keep their
/// default. Taking a photo for the recipe import goes through the file picker, which needs
/// no camera permission.
pub const PERMISSIONS_POLICY: &str = "accelerometer=(), autoplay=(), camera=(), \
    display-capture=(), encrypted-media=(), fullscreen=(), geolocation=(), gyroscope=(), \
    hid=(), magnetometer=(), microphone=(), midi=(), payment=(), picture-in-picture=(), \
    screen-wake-lock=(), serial=(), usb=(), xr-spatial-tracking=()";

const PERMISSIONS_POLICY_HEADER: HeaderName = HeaderName::from_static("permissions-policy");
const CROSS_ORIGIN_OPENER_POLICY: HeaderName =
    HeaderName::from_static("cross-origin-opener-policy");
const X_ROBOTS_TAG: HeaderName = HeaderName::from_static("x-robots-tag");

pub async fn headers(uri: Uri, mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(
        REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        PERMISSIONS_POLICY_HEADER,
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    headers.insert(
        CROSS_ORIGIN_OPENER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    let path = uri.path();
    if path == "/staff" || path.starts_with("/staff/") {
        headers.insert(X_ROBOTS_TAG, HeaderValue::from_static("noindex"));
    }
    response
}

const REPO: &str = "https://github.com/rbvermaa/broodvoorweldadigheid";
/// RFC 9116 asks for less than a year.
const SECURITY_TXT_VALID: SignedDuration = SignedDuration::from_hours(365 * 24);

/// `/.well-known/security.txt` (RFC 9116): reports go to GitHub's private vulnerability
/// reporting, so it names no email address.
pub async fn security_txt(State(state): State<AppState>) -> impl IntoResponse {
    let now = state.clock.now();
    let expires = Timestamp::from_second(now.as_second())
        .unwrap_or(now)
        .checked_add(SECURITY_TXT_VALID)
        .unwrap_or(Timestamp::MAX);
    (
        [(CONTENT_TYPE, "text/plain; charset=utf-8")],
        format!(
            "Contact: {REPO}/security/advisories/new\n\
             Expires: {expires}\n\
             Policy: {REPO}/blob/main/SECURITY.md\n\
             Preferred-Languages: nl, en\n"
        ),
    )
}
