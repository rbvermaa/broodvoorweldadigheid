use std::cell::{Cell, OnceCell};

use askama::Template;
use auth::Role;
use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use i18n::{FluentArgs, Translator};
use tower_sessions::Session;

use crate::alerts::Shown;
use crate::assets;
use crate::customer_session::CUSTOMER_KEY;
use crate::icons::Icon;
use crate::state::AppState;

/// An `i64`, however many references deep askama passes it.
pub trait Whole {
    fn whole(&self) -> i64;
}

impl Whole for i64 {
    fn whole(&self) -> i64 {
        *self
    }
}

impl<T: Whole + ?Sized> Whole for &T {
    fn whole(&self) -> i64 {
        (**self).whole()
    }
}

tokio::task_local! {
    static SIGNED_IN: bool;
    static BASKET: Option<BasketLink>;
    static DONATIONS_LINK: bool;
    static DROP_ALERTS: Shown;
    static REQUEST_PATH: String;
    static STAFF_NAV_COMPACT: bool;
    static STAFF_ROLE: Cell<Option<Role>>;
    static STAFF_CSRF: OnceCell<String>;
}

/// The cookie design/app.js sets when staff narrow the side rail to icons (ADR 0055).
pub const STAFF_NAV_COOKIE: &str = "staff_nav";

/// Tells the pages of this request their own path and whether the staff menu is narrowed.
pub async fn request_path(request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let compact = request
        .headers()
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .any(|(name, value)| name == STAFF_NAV_COOKIE && value == "compact");
    let run = REQUEST_PATH.scope(path, next.run(request));
    let run = STAFF_ROLE.scope(Cell::new(None), run);
    let run = STAFF_CSRF.scope(OnceCell::new(), run);
    STAFF_NAV_COMPACT.scope(compact, run).await
}

/// Tells the pages of this request the role of the signed-in staff member, for the menu.
pub fn note_staff_role(role: Role) {
    STAFF_ROLE.try_with(|cell| cell.set(Some(role))).ok();
}

pub fn staff_token(token: String) {
    if !token.is_empty() {
        let _ = STAFF_CSRF.try_with(|cell| cell.set(token));
    }
}

/// Tells the pages of this request whether a customer is signed in and what the basket
/// holds, for the site header. Only the session is read, not the login row: a login that
/// ended shows "Mijn bestellingen", which then sends to the login page. A visitor without
/// a session cookie costs no database read.
pub async fn header_session(session: Session, request: Request, next: Next) -> Response {
    let signed_in = session
        .get::<String>(CUSTOMER_KEY)
        .await
        .is_ok_and(|login| login.is_some());
    let basket = crate::shop::session_basket(&session)
        .await
        .map(|(day, pieces)| BasketLink {
            href: format!("{}#mandje", crate::shop::drop_path(day)),
            pieces,
        });
    SIGNED_IN
        .scope(signed_in, BASKET.scope(basket, next.run(request)))
        .await
}

/// The shop menu's link to the basket: the pieces in it, and where it is.
#[derive(Clone)]
pub struct BasketLink {
    pub href: String,
    pub pieces: i64,
}

/// Tells the pages of this request whether the footer links to the public donation page
/// (F11d), and what the owner set for drop alerts and the newsletter link (ADR 0065). Reads
/// the cached settings, so another server sees a change within
/// [`crate::public_donations::FRESH`].
pub async fn footer_links(
    axum::extract::State(state): axum::extract::State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let on = state
        .public_donations
        .is_on(&state.pool)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "cannot read the donation page switch");
            false
        });
    let alerts = state
        .drop_alerts
        .shown(&state.pool)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "cannot read the drop alert settings");
            Shown::default()
        });
    DONATIONS_LINK
        .scope(on, DROP_ALERTS.scope(alerts, next.run(request)))
        .await
}

/// Whether `path` is in the back office, which is English (ADR 0060).
pub fn is_staff_path(path: &str) -> bool {
    path == "/staff" || path.starts_with("/staff/")
}

/// The texts for this request: English under `/staff`, Dutch elsewhere.
pub fn ui(state: &AppState) -> &Translator {
    let staff = REQUEST_PATH
        .try_with(|path| is_staff_path(path))
        .unwrap_or(false);
    if staff {
        &state.staff_i18n
    } else {
        &state.i18n
    }
}

/// What every page passes to `base.html`.
pub struct Layout<'a> {
    i18n: &'a Translator,
    csrf_token: Option<String>,
    signed_in: bool,
    donations_link: bool,
    drop_alerts: Shown,
    path: String,
    staff_nav_compact: bool,
    staff_role: Option<Role>,
    basket: Option<BasketLink>,
    shown_at: i64,
}

impl<'a> Layout<'a> {
    pub fn new(state: &'a AppState) -> Self {
        Self {
            i18n: ui(state),
            csrf_token: STAFF_CSRF
                .try_with(|token| token.get().cloned())
                .ok()
                .flatten(),
            signed_in: SIGNED_IN.try_with(|signed_in| *signed_in).unwrap_or(false),
            donations_link: DONATIONS_LINK.try_with(|on| *on).unwrap_or(false),
            drop_alerts: DROP_ALERTS.try_with(Clone::clone).unwrap_or_default(),
            path: REQUEST_PATH.try_with(Clone::clone).unwrap_or_default(),
            staff_nav_compact: STAFF_NAV_COMPACT
                .try_with(|compact| *compact)
                .unwrap_or(false),
            staff_role: STAFF_ROLE.try_with(Cell::get).ok().flatten(),
            basket: BASKET.try_with(Clone::clone).ok().flatten(),
            shown_at: state.clock.now().as_microsecond(),
        }
    }

    /// For pages with a form: the token goes into `<meta name="csrf-token">`, which
    /// app.js sends with every HTMX request.
    #[must_use]
    pub fn with_csrf_token(mut self, token: String) -> Self {
        self.csrf_token = (!token.is_empty()).then_some(token);
        self
    }

    /// For a page whose handler read the drop alert settings itself: the footer then agrees
    /// with the page instead of with the cached settings.
    #[must_use]
    pub fn with_drop_alerts(mut self, shown: &Shown) -> Self {
        self.drop_alerts = shown.clone();
        self
    }

    /// For a page with the cart on it: the shop menu then links to it and counts its
    /// `pieces`.
    #[must_use]
    pub fn with_basket(mut self, pieces: i64) -> Self {
        self.basket = Some(BasketLink {
            href: "#mandje".to_string(),
            pieces,
        });
        self
    }

    /// For a page that knows the basket better than the session did when the request came
    /// in: `None` leaves the link out.
    #[must_use]
    pub fn with_basket_link(mut self, link: Option<BasketLink>) -> Self {
        self.basket = link;
        self
    }

    pub fn t(&self, id: &str) -> askama::Result<String> {
        self.i18n.t(id, None).map_err(askama::Error::custom)
    }

    /// For messages that select on a count, such as plurals.
    pub fn t_count(&self, id: &str, n: impl Whole) -> askama::Result<String> {
        let mut args = FluentArgs::new();
        args.set("n", n.whole());
        self.i18n.t(id, Some(&args)).map_err(askama::Error::custom)
    }

    pub fn money(&self, cents: impl Whole) -> String {
        self.i18n.money(cents.whole())
    }

    /// `<html lang>`: `en-GB` in the back office, `nl` elsewhere.
    pub fn lang(&self) -> &'static str {
        self.i18n.locale().html_lang()
    }

    /// The name of a domain allergen code.
    pub fn allergen(&self, code: &str) -> askama::Result<String> {
        self.t(&format!("allergen-{code}"))
    }

    pub fn allergen_icon(&self, code: &str) -> askama::Result<Icon> {
        Icon::allergen(code).map_err(askama::Error::custom)
    }

    /// A decorative icon, hidden from screen readers.
    pub fn icon(&self, name: &str) -> askama::Result<Icon> {
        Icon::named(name).map_err(askama::Error::custom)
    }

    /// An icon that stands alone, read out as `label`.
    pub fn icon_labelled(&self, name: &str, label: &str) -> askama::Result<Icon> {
        Ok(self.icon(name)?.labelled(label))
    }

    pub fn asset(&self, name: &str) -> String {
        assets::find(name).map_or_else(
            || {
                tracing::error!(name, "template links an unknown asset");
                String::new()
            },
            assets::Asset::url,
        )
    }

    /// When this page was made, in microseconds since the epoch: the value of the hidden
    /// time field of [`crate::bot_trap::Traps`].
    pub fn shown_at(&self) -> i64 {
        self.shown_at
    }

    pub fn csrf_token(&self) -> Option<&str> {
        self.csrf_token.as_deref()
    }

    /// The `aria-current` value of the staff menu entry at `entry`: `page` on that page,
    /// `true` on a page in its section, empty elsewhere.
    pub fn nav_current(&self, entry: &str) -> &'static str {
        if crate::backoffice::nav::current(&self.path) != Some(entry) {
            ""
        } else if self.path == entry {
            "page"
        } else {
            "true"
        }
    }

    /// The `aria-current` value of the shop menu link to `entry`: `page` on that page,
    /// `true` on a page below it, empty elsewhere.
    pub fn site_current(&self, entry: &str) -> &'static str {
        match self.path.strip_prefix(entry) {
            Some("") => "page",
            Some(rest) if rest.starts_with('/') => "true",
            _ => "",
        }
    }

    /// The `data-accent` of the staff shell: the colour of the current section.
    pub fn staff_accent(&self) -> &'static str {
        crate::backoffice::nav::accent(&self.path).name()
    }

    /// The staff menu entries this staff member may open, in menu order.
    pub fn staff_nav(&self) -> Vec<crate::backoffice::nav::Entry> {
        crate::backoffice::nav::grouped(crate::backoffice::nav::entries_for(self.staff_role))
    }

    /// The bottom bar entries this staff member may open, for a phone.
    pub fn staff_bar(&self) -> Vec<crate::backoffice::nav::Entry> {
        crate::backoffice::nav::bar_for(self.staff_role)
    }

    /// The menu entries this staff member may open that the bottom bar leaves to "More".
    pub fn staff_more(&self) -> Vec<crate::backoffice::nav::Entry> {
        crate::backoffice::nav::grouped(crate::backoffice::nav::more_for(self.staff_role))
    }

    /// The `aria-current` value of the bottom bar's "More": `page` on the More page, `true`
    /// in a section it lists, empty elsewhere.
    pub fn more_current(&self) -> &'static str {
        if self.path == crate::backoffice::nav::MORE_PATH {
            "page"
        } else if crate::backoffice::nav::under_more_for(self.staff_role, &self.path) {
            "true"
        } else {
            ""
        }
    }

    /// Whether the staff side rail shows icons only, as its toggle last left it.
    pub fn staff_nav_compact(&self) -> bool {
        self.staff_nav_compact
    }

    /// Whether the site header links to "Mijn bestellingen" instead of the login page.
    pub fn signed_in(&self) -> bool {
        self.signed_in
    }

    /// The shop menu's basket link; `None` while there is no basket to go to.
    pub fn basket(&self) -> Option<&BasketLink> {
        self.basket.as_ref()
    }

    /// Whether the footer links to the public donation page.
    pub fn donations_link(&self) -> bool {
        self.donations_link
    }

    /// Whether the shop takes sign-ups for its own drop alerts (ADR 0065).
    pub fn drop_alerts(&self) -> bool {
        self.drop_alerts.on
    }

    /// The link to the owner's newsletter; empty when none is set.
    pub fn newsletter_url(&self) -> &str {
        &self.drop_alerts.newsletter
    }
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home<'a> {
    layout: Layout<'a>,
    featured: Option<crate::shop::Featured>,
    drops: Vec<crate::components::Drop>,
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage<'a> {
    layout: Layout<'a>,
    title: &'static str,
    text: &'static str,
}

/// The error page under `/staff`: the back-office frame and a link back to Vandaag.
#[derive(Template)]
#[template(path = "staff/error.html")]
struct StaffErrorPage<'a> {
    layout: Layout<'a>,
    title: &'static str,
    text: &'static str,
}

pub fn render(state: &AppState, status: StatusCode, template: &impl Template) -> Response {
    match template.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(error) => {
            tracing::error!(%error, "cannot render page");
            if status == StatusCode::INTERNAL_SERVER_ERROR {
                bare_server_error(state)
            } else {
                self::error(state, StatusCode::INTERNAL_SERVER_ERROR)
            }
        }
    }
}

/// Fluent message ids for the title and text of an error page.
pub fn error_messages(status: StatusCode) -> (&'static str, &'static str) {
    match status {
        StatusCode::FORBIDDEN => ("error-forbidden-title", "error-forbidden-text"),
        StatusCode::NOT_FOUND => ("error-not-found-title", "error-not-found-text"),
        StatusCode::METHOD_NOT_ALLOWED => ("error-method-title", "error-method-text"),
        StatusCode::TOO_MANY_REQUESTS => ("error-too-many-title", "error-too-many-text"),
        _ => ("error-server-title", "error-server-text"),
    }
}

pub fn error(state: &AppState, status: StatusCode) -> Response {
    let (title, text) = error_messages(status);
    error_with(state, status, title, text)
}

/// The error page with its own Fluent title and text, for when the generic text per status
/// does not fit.
pub fn error_with(
    state: &AppState,
    status: StatusCode,
    title: &'static str,
    text: &'static str,
) -> Response {
    let layout = Layout::new(state);
    if is_staff_path(&layout.path) {
        let page = StaffErrorPage {
            layout,
            title,
            text,
        };
        return render(state, status, &page);
    }
    render(
        state,
        status,
        &ErrorPage {
            layout,
            title,
            text,
        },
    )
}

fn bare_server_error(state: &AppState) -> Response {
    let text = ui(state)
        .t("error-server-title", None)
        .unwrap_or_else(|_| "500".to_string());
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(
            CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        )],
        text,
    )
        .into_response()
}

/// Without its drops the home page still shows, so a database hiccup does not take it down.
pub async fn home(
    axum::extract::State(state): axum::extract::State<AppState>,
    session: tower_sessions::Session,
) -> Response {
    let token = match crate::csrf::token(&session).await {
        Ok(token) => token,
        Err(error) => {
            tracing::error!(%error, "cannot load the session");
            return self::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let (featured, drops) = crate::shop::for_home(&state).await.unwrap_or_else(|error| {
        tracing::error!(%error, "home page without drops");
        (None, Vec::new())
    });
    render(
        &state,
        StatusCode::OK,
        &Home {
            layout: Layout::new(&state).with_csrf_token(token),
            featured,
            drops,
        },
    )
}

/// An unmatched GET or HEAD with a trailing slash redirects to the path without it.
pub async fn not_found(
    axum::extract::State(state): axum::extract::State<AppState>,
    session: Session,
    method: Method,
    uri: Uri,
) -> Response {
    if (method == Method::GET || method == Method::HEAD)
        && let Some(target) = without_trailing_slash(&uri)
    {
        return Redirect::permanent(&target).into_response();
    }
    note_signed_in_staff(&state, &session, &uri).await;
    error(&state, StatusCode::NOT_FOUND)
}

/// No handler ran the `Staff` extractor, so the staff menu would show only the entries
/// open to everyone.
async fn note_signed_in_staff(state: &AppState, session: &Session, uri: &Uri) {
    if !is_staff_path(uri.path()) {
        return;
    }
    match crate::staff_session::current(state, session).await {
        Ok(Some(staff)) => note_staff_role(staff.role),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "error page without the staff menu"),
    }
}

/// `None` unless the path ends in a slash and the trimmed path stays on this site:
/// browsers read `//host` and `/\host` as another host.
fn without_trailing_slash(uri: &Uri) -> Option<String> {
    let path = uri.path();
    if path.len() <= 1 || !path.ends_with('/') {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("/\\") {
        return None;
    }
    Some(match uri.query() {
        Some(query) => format!("{trimmed}?{query}"),
        None => trimmed.to_owned(),
    })
}

pub async fn method_not_allowed(
    axum::extract::State(state): axum::extract::State<AppState>,
    session: Session,
    uri: Uri,
) -> Response {
    note_signed_in_staff(&state, &session, &uri).await;
    error(&state, StatusCode::METHOD_NOT_ALLOWED)
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;
    use crate::config::Config;

    fn state() -> AppState {
        let pool = db::connect_lazy(
            "postgres://unused@127.0.0.1:1/db",
            std::time::Duration::ZERO,
        )
        .expect("lazy pool");
        let config = Config::from_lookup(|key| {
            (key == "DATABASE_URL").then(|| "postgres://unused/db".to_string())
        })
        .expect("config");
        AppState::new(pool, Translator::dutch().expect("Dutch texts"), config)
    }

    async fn body(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("body");
        String::from_utf8(bytes.to_vec()).expect("utf-8")
    }

    #[derive(Template)]
    #[template(source = "{{ layout.t(\"no-such-message\")? }}", ext = "html")]
    struct Broken<'a> {
        layout: Layout<'a>,
    }

    #[test]
    fn only_trailing_slashes_on_local_paths_are_trimmed() {
        for (uri, trimmed) in [
            ("/", None),
            ("/staff", None),
            ("/staff/", Some("/staff")),
            ("/staff///?a=1&b=2", Some("/staff?a=1&b=2")),
            ("//", None),
            ("//evil.example/", None),
            ("/\\evil.example/", None),
        ] {
            let uri: Uri = uri.parse().expect("uri");
            assert_eq!(without_trailing_slash(&uri).as_deref(), trimmed, "{uri}");
        }
    }

    #[tokio::test]
    async fn a_page_that_cannot_render_becomes_the_dutch_500_page() {
        let state = state();
        let response = render(
            &state,
            StatusCode::OK,
            &Broken {
                layout: Layout::new(&state),
            },
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let html = body(response).await;
        assert!(html.contains(&state.i18n.t("error-server-text", None).expect("text")));
    }

    #[tokio::test]
    async fn a_broken_500_page_falls_back_to_plain_dutch_text() {
        let state = state();
        let response = render(
            &state,
            StatusCode::INTERNAL_SERVER_ERROR,
            &Broken {
                layout: Layout::new(&state),
            },
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            response.headers()[CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            body(response).await,
            state.i18n.t("error-server-title", None).expect("title")
        );
    }

    #[tokio::test]
    async fn csrf_token_goes_into_a_meta_tag() {
        let state = state();
        let page = ErrorPage {
            layout: Layout::new(&state).with_csrf_token("abc_-123".to_string()),
            title: "error-not-found-title",
            text: "error-not-found-text",
        };
        let html = page.render().expect("render");
        assert!(
            html.contains("<meta name=\"csrf-token\" content=\"abc_-123\">"),
            "{html}"
        );
    }

    #[tokio::test]
    async fn unknown_asset_links_nothing() {
        let state = state();
        assert_eq!(Layout::new(&state).asset("nope.css"), "");
        assert!(
            Layout::new(&state)
                .asset("app.css")
                .starts_with("/static/app.css?v=")
        );
    }
}
