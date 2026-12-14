//! Drop alerts (F9a, ADR 0021): sign-up with double opt-in, the confirmation link and
//! the unsubscribe link, which also takes the RFC 8058 one-click POST.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Form, Router};
use db::PgPool;
use notify::Composer;
use notify::subscribers::{self, Links, Subscribed, SubscriberError};
use serde::Deserialize;
use sqlx::PgConnection;
use tokio::time::Instant;
use tower_sessions::Session;

use crate::bot_trap::{Traps, Verdict};
use crate::pages::{self, Layout};
use crate::state::AppState;
use crate::{csrf, rate_limit};

mod waitlist;

/// Sign-ups: a burst of 5, then one every 12 seconds per client (spec, Security).
pub const SUBSCRIBE_PERIOD: Duration = Duration::from_secs(12);
pub const SUBSCRIBE_BURST: u32 = 5;
/// On top of that, for sign-ups and for votes: ten at once, then one more every six
/// minutes per client and form, so one client stays below
/// [`notify::outbox::CONFIRMATIONS_PER_WINDOW`] and cannot use it up for everyone.
pub const CONFIRMATION_PERIOD: Duration = Duration::from_secs(6 * 60);
pub const CONFIRMATION_BURST: u32 = 10;

/// What the owner set for drop alerts (ADR 0065): whether the shop sends its own and takes
/// sign-ups, and the link to the newsletter the owner runs elsewhere (empty: none).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub on: bool,
    pub newsletter: String,
}

impl Shown {
    /// # Errors
    /// When the database cannot be read.
    pub async fn stored(conn: &mut PgConnection) -> Result<Self, catalog::Error> {
        Ok(Self {
            on: catalog::company::drop_alerts(conn).await?,
            newsletter: catalog::company::newsletter_url(conn)
                .await?
                .unwrap_or_default(),
        })
    }

    /// The newsletter link for where the sign-up link would be: only when alerts are off.
    fn instead(&self) -> String {
        if self.on {
            String::new()
        } else {
            self.newsletter.clone()
        }
    }
}

/// [`Shown`] for the links on every shop page, cached for
/// [`crate::public_donations::FRESH`].
#[derive(Default)]
pub struct Settings {
    cached: Mutex<Option<(Instant, Shown)>>,
}

impl Settings {
    /// # Errors
    /// When the database cannot be read.
    pub async fn shown(&self, pool: &PgPool) -> Result<Shown, catalog::Error> {
        let cached = self
            .cached
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some((at, shown)) = cached
            && at.elapsed() < crate::public_donations::FRESH
        {
            return Ok(shown);
        }
        let mut conn = pool.acquire().await?;
        let shown = Shown::stored(&mut conn).await?;
        self.remember(shown.clone());
        Ok(shown)
    }

    /// After the owner changed it on this server.
    pub fn remember(&self, shown: Shown) {
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), shown));
    }
}

/// The pages, behind the session and CSRF layers; the sign-up POST is rate limited.
pub fn routes(state: &AppState) -> Router<AppState> {
    let subscribe = rate_limit::apply(
        Router::new().route("/meldingen", post(subscribe)),
        state,
        SUBSCRIBE_PERIOD,
        SUBSCRIBE_BURST,
    );
    let subscribe = rate_limit::apply(subscribe, state, CONFIRMATION_PERIOD, CONFIRMATION_BURST);
    Router::new()
        .route("/meldingen", get(form))
        .route("/meldingen/bevestig/{token}", get(confirm))
        .route("/meldingen/afmelden/{token}", get(unsubscribe_page))
        .merge(waitlist::routes(state))
        .merge(subscribe)
}

/// The unsubscribe POST, without session or CSRF check: mail clients send the RFC 8058
/// one-click POST with neither. The token in the path is the only authority it needs.
pub fn one_click_routes() -> Router<AppState> {
    Router::new().route("/meldingen/afmelden/{token}", post(unsubscribe))
}

#[derive(Template)]
#[template(path = "alerts/subscribe.html")]
struct SubscribePage<'a> {
    layout: Layout<'a>,
    email: String,
    error: String,
}

#[derive(Template)]
#[template(path = "alerts/message.html")]
struct Message<'a> {
    layout: Layout<'a>,
    title: &'static str,
    text: &'static str,
    kind: &'static str,
    subscribe_link: bool,
    newsletter: String,
}

#[derive(Template)]
#[template(path = "alerts/unsubscribe.html")]
struct UnsubscribePage<'a> {
    layout: Layout<'a>,
    action: String,
}

#[derive(Deserialize)]
pub struct SubscribeForm {
    #[serde(default)]
    email: String,
    #[serde(flatten)]
    traps: Traps,
}

const CHECK_MAIL: (&str, &str) = ("alerts-check-title", "alerts-check-text");
const CONFIRMED: (&str, &str) = ("alerts-confirmed-title", "alerts-confirmed-text");
const CONFIRM_FAILED: (&str, &str) = ("alerts-confirm-failed-title", "alerts-confirm-failed-text");
const UNSUBSCRIBED: (&str, &str) = ("alerts-unsubscribed-title", "alerts-unsubscribed-text");
const UNKNOWN_LINK: (&str, &str) = ("alerts-unknown-link-title", "alerts-unknown-link-text");
const SWITCHED_OFF: (&str, &str) = ("alerts-off-title", "alerts-off-text");
const CONFIRMED_OFF: (&str, &str) = ("alerts-confirmed-title", "alerts-confirmed-off-text");
const UNSUBSCRIBED_OFF: (&str, &str) =
    ("alerts-unsubscribed-title", "alerts-unsubscribed-off-text");

fn message(
    state: &AppState,
    status: StatusCode,
    (title, text): (&'static str, &'static str),
    kind: &'static str,
    subscribe_link: bool,
    shown: &Shown,
) -> Response {
    pages::render(
        state,
        status,
        &Message {
            layout: Layout::new(state).with_drop_alerts(shown),
            title,
            text,
            kind,
            subscribe_link: subscribe_link && shown.on,
            newsletter: if subscribe_link {
                shown.instead()
            } else {
                String::new()
            },
        },
    )
}

fn server_error(state: &AppState, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "drop alerts");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

async fn subscribe_form(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    email: String,
    error: String,
) -> Response {
    let token = match csrf::token(session).await {
        Ok(token) => token,
        Err(error) => return server_error(state, &error),
    };
    pages::render(
        state,
        status,
        &SubscribePage {
            layout: Layout::new(state).with_csrf_token(token),
            email,
            error,
        },
    )
}

/// What the owner set, read now: the pages here follow the switch at once.
async fn stored(state: &AppState) -> Result<Shown, catalog::Error> {
    let mut conn = state.pool.acquire().await?;
    Shown::stored(&mut conn).await
}

/// In place of the sign-up form while the shop sends no alerts of its own.
fn switched_off(state: &AppState, shown: &Shown) -> Response {
    message(state, StatusCode::OK, SWITCHED_OFF, "info", true, shown)
}

async fn form(State(state): State<AppState>, session: Session) -> Response {
    let shown = match stored(&state).await {
        Ok(shown) => shown,
        Err(error) => return server_error(&state, &error),
    };
    if !shown.on {
        return switched_off(&state, &shown);
    }
    subscribe_form(
        &state,
        &session,
        StatusCode::OK,
        String::new(),
        String::new(),
    )
    .await
}

/// Every valid address gets the same answer, whether it was new, waiting for
/// confirmation or already on the list.
async fn subscribe(
    State(state): State<AppState>,
    session: Session,
    Form(input): Form<SubscribeForm>,
) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    let shown = match Shown::stored(&mut conn).await {
        Ok(shown) => shown,
        Err(error) => return server_error(&state, &error),
    };
    if !shown.on {
        return switched_off(&state, &shown);
    }
    match input.traps.check(state.clock.now()) {
        Verdict::Person => {}
        Verdict::Bot => {
            tracing::info!("drop alerts: spam trap filled in, nothing sent");
            return message(&state, StatusCode::OK, CHECK_MAIL, "info", false, &shown);
        }
        Verdict::TooFast => {
            drop(conn);
            let error = match state.i18n.t("contact-error-too-fast", None) {
                Ok(text) => text,
                Err(error) => return server_error(&state, &error),
            };
            return subscribe_form(
                &state,
                &session,
                StatusCode::UNPROCESSABLE_ENTITY,
                input.email,
                error,
            )
            .await;
        }
    }
    let company = match notify::Company::load(&mut conn).await {
        Ok(company) => company,
        Err(error) => return server_error(&state, &error),
    };
    let composer = Composer::new(&state.i18n, &company);
    let links = Links::new(&state.config.public_url);
    let result = subscribers::subscribe(
        &mut conn,
        state.clock.as_ref(),
        &composer,
        &links,
        &input.email,
    )
    .await;
    match result {
        Ok(Subscribed::CapReached) => {
            tracing::warn!("drop alerts: confirmation email cap reached, nothing sent");
            message(&state, StatusCode::OK, CHECK_MAIL, "info", false, &shown)
        }
        Ok(_) => message(&state, StatusCode::OK, CHECK_MAIL, "info", false, &shown),
        Err(SubscriberError::Address) => {
            let error = match state.i18n.t("alerts-email-error", None) {
                Ok(text) => text,
                Err(error) => return server_error(&state, &error),
            };
            subscribe_form(
                &state,
                &session,
                StatusCode::UNPROCESSABLE_ENTITY,
                input.email,
                error,
            )
            .await
        }
        Err(error) => server_error(&state, &error),
    }
}

async fn confirm(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    let shown = match Shown::stored(&mut conn).await {
        Ok(shown) => shown,
        Err(error) => return server_error(&state, &error),
    };
    match subscribers::confirm(&mut conn, state.clock.as_ref(), &token).await {
        Ok(true) if shown.on => {
            message(&state, StatusCode::OK, CONFIRMED, "success", false, &shown)
        }
        Ok(true) => message(
            &state,
            StatusCode::OK,
            CONFIRMED_OFF,
            "success",
            true,
            &shown,
        ),
        Ok(false) => message(
            &state,
            StatusCode::NOT_FOUND,
            CONFIRM_FAILED,
            "warning",
            true,
            &shown,
        ),
        Err(error) => server_error(&state, &error),
    }
}

async fn unsubscribe_page(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    match subscribers::unsubscribe_link_known(&mut conn, &token).await {
        Ok(true) => pages::render(
            &state,
            StatusCode::OK,
            &UnsubscribePage {
                layout: Layout::new(&state),
                action: format!("/meldingen/afmelden/{token}"),
            },
        ),
        Ok(false) => message(
            &state,
            StatusCode::NOT_FOUND,
            UNKNOWN_LINK,
            "warning",
            false,
            &Shown::default(),
        ),
        Err(error) => server_error(&state, &error),
    }
}

/// The body is not read: the RFC 8058 `List-Unsubscribe=One-Click` and the page's own
/// button do the same thing.
async fn unsubscribe(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    let shown = match Shown::stored(&mut conn).await {
        Ok(shown) => shown,
        Err(error) => return server_error(&state, &error),
    };
    match subscribers::unsubscribe(&mut conn, state.clock.as_ref(), &token).await {
        Ok(true) if shown.on => message(
            &state,
            StatusCode::OK,
            UNSUBSCRIBED,
            "success",
            true,
            &shown,
        ),
        Ok(true) => message(
            &state,
            StatusCode::OK,
            UNSUBSCRIBED_OFF,
            "success",
            true,
            &shown,
        ),
        Ok(false) => message(
            &state,
            StatusCode::NOT_FOUND,
            UNKNOWN_LINK,
            "warning",
            false,
            &Shown::default(),
        ),
        Err(error) => server_error(&state, &error),
    }
}

#[cfg(test)]
mod tests {
    use i18n::Translator;

    use super::*;

    #[test]
    fn every_message_page_text_exists() {
        let i18n = Translator::dutch().expect("Dutch texts");
        for (title, text) in [
            CHECK_MAIL,
            CONFIRMED,
            CONFIRM_FAILED,
            UNSUBSCRIBED,
            UNKNOWN_LINK,
            SWITCHED_OFF,
            CONFIRMED_OFF,
            UNSUBSCRIBED_OFF,
        ] {
            i18n.t(title, None).expect(title);
            i18n.t(text, None).expect(text);
        }
    }
}
