//! Staff sign-in by emailed one-time link (F13, ADR 0062). Same shape as the customer
//! links of ADR 0029: the same answer for every address, and the link opens a page whose
//! button signs in.

use std::net::SocketAddr;

use askama::Template;
use auth::staff_link::{self, LINK_VALID, LinkRequest};
use axum::Extension;
use axum::extract::{ConnectInfo, Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use i18n::FluentArgs;
use notify::{Composer, LoginLink};
use serde::Deserialize;
use tower_sessions::Session;

use crate::account::{looks_like_email, no_store};
use crate::csrf;
use crate::pages::{self, Layout};
use crate::staff::{self, LOGIN_PATH};
use crate::staff_session;
use crate::state::AppState;

/// `/staff/login/link/{token}`: the confirm page and its POST.
pub const LINK_PATH: &str = "/staff/login/link";

#[derive(Deserialize)]
pub struct EmailForm {
    #[serde(default)]
    email: String,
}

#[derive(Template)]
#[template(path = "staff/login_message.html")]
struct MessagePage<'a> {
    layout: Layout<'a>,
    title: String,
    text: String,
    kind: &'static str,
    again: bool,
    login: &'static str,
}

#[derive(Template)]
#[template(path = "staff/login_link.html")]
struct LinkPage<'a> {
    layout: Layout<'a>,
    action: String,
}

fn server_error(state: &AppState, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "staff sign-in link");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

fn message(
    state: &AppState,
    status: StatusCode,
    (title, text): (&str, &str),
    args: Option<&FluentArgs<'_>>,
    again: bool,
) -> Response {
    let i18n = pages::ui(state);
    let (title, text) = match (i18n.t(title, None), i18n.t(text, args)) {
        (Ok(title), Ok(text)) => (title, text),
        (Err(error), _) | (_, Err(error)) => return server_error(state, &error),
    };
    no_store(pages::render(
        state,
        status,
        &MessagePage {
            layout: Layout::new(state),
            title,
            text,
            kind: if again { "warning" } else { "info" },
            again,
            login: LOGIN_PATH,
        },
    ))
}

fn link_failed(state: &AppState) -> Response {
    message(
        state,
        StatusCode::NOT_FOUND,
        (
            "staff-login-link-failed-title",
            "staff-login-link-failed-text",
        ),
        None,
        true,
    )
}

/// Every well-formed address gets the same page, whether a staff member has it, it asked
/// too often, or the email could not be sent: nobody learns who works here.
pub async fn request_link(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    session: Session,
    Form(input): Form<EmailForm>,
) -> Response {
    let email = input.email.trim();
    if !looks_like_email(email) {
        let error = match pages::ui(&state).t("staff-login-email-error", None) {
            Ok(text) => text,
            Err(error) => return server_error(&state, &error),
        };
        return staff::login_page(
            &state,
            peer,
            &headers,
            &session,
            StatusCode::UNPROCESSABLE_ENTITY,
            input.email,
            error,
        )
        .await;
    }
    if let Err(error) = queue_link(&state, email).await {
        tracing::error!(%error, "cannot send a staff sign-in link");
    }
    let mut args = FluentArgs::new();
    args.set("minutes", LINK_VALID.as_mins());
    message(
        &state,
        StatusCode::OK,
        ("staff-login-sent-title", "staff-login-sent-text"),
        Some(&args),
        false,
    )
}

#[derive(Debug, thiserror::Error)]
enum QueueError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Staff(#[from] auth::staff::Error),
    #[error(transparent)]
    Compose(#[from] notify::ComposeError),
    #[error(transparent)]
    Outbox(#[from] notify::OutboxError),
}

/// Issues the link and queues its email in one transaction, so a link that cannot be
/// mailed is never stored. The email is English, like the rest of the back office.
async fn queue_link(state: &AppState, email: &str) -> Result<(), QueueError> {
    let mut tx = state.pool.begin().await?;
    let now = state.clock.now();
    let link =
        match staff_link::request_link(&mut tx, email, &state.config.bootstrap_owner, now).await? {
            LinkRequest::Issued(link) => link,
            LinkRequest::Unknown => return Ok(()),
            LinkRequest::Ambiguous => {
                tracing::warn!("several active staff members share one address; no link sent");
                return Ok(());
            }
            LinkRequest::Throttled => {
                tracing::warn!("too many staff sign-in links for one address; no link sent");
                return Ok(());
            }
        };
    if link.staff.is_none() {
        tracing::warn!("sending a sign-in link to BVW_BOOTSTRAP_OWNER_EMAIL");
    }
    let company = notify::Company::load(&mut tx).await?;
    let composer = Composer::new(&state.staff_i18n, &company);
    let mail = composer.staff_login_link(&LoginLink {
        to: link.email,
        login_url: format!(
            "{}{LINK_PATH}/{}",
            state.config.public_url.trim_end_matches('/'),
            link.token.as_str()
        ),
        valid_minutes: LINK_VALID.as_mins(),
    })?;
    notify::enqueue_expiring(&mut tx, state.clock.as_ref(), &mail, None, link.expires_at).await?;
    tx.commit().await?;
    Ok(())
}

/// The page behind the link in the email. Signing in takes a press on its button, so a
/// mail scanner that opens the link does not use it up.
pub async fn link_page(
    State(state): State<AppState>,
    session: Session,
    Path(token): Path<String>,
) -> Response {
    let csrf = match csrf::token(&session).await {
        Ok(csrf) => csrf,
        Err(error) => return server_error(&state, &error),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    let valid = staff_link::link_is_valid(
        &mut conn,
        &token,
        &state.config.bootstrap_owner,
        state.clock.now(),
    )
    .await;
    match valid {
        Ok(true) => no_store(pages::render(
            &state,
            StatusCode::OK,
            &LinkPage {
                layout: Layout::new(&state).with_csrf_token(csrf),
                action: format!("{LINK_PATH}/{token}"),
            },
        )),
        Ok(false) => link_failed(&state),
        Err(error) => server_error(&state, &error),
    }
}

pub async fn use_link(
    State(state): State<AppState>,
    session: Session,
    Path(token): Path<String>,
) -> Response {
    let redeemed = staff_link::redeem_link(
        &state.pool,
        &token,
        &state.config.bootstrap_owner,
        state.clock.now(),
    )
    .await;
    let user = match redeemed {
        Ok(Some(user)) => user,
        Ok(None) => return link_failed(&state),
        Err(error) => return server_error(&state, &error),
    };
    if let Err(error) = staff_session::sign_in(&state, &session, &user).await {
        return server_error(&state, &error);
    }
    tracing::info!(staff = user.id.get(), role = %user.role, "staff signed in with an email link");
    Redirect::to(&crate::staff_passkey::after_link_sign_in(&state, user.id).await).into_response()
}
