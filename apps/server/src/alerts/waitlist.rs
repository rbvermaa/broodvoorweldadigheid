use askama::Template;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Form, Router};
use domain::{BakeDayId, ProductId};
use notify::subscribers::{Links, SubscriberError};
use notify::{Composer, waitlist};
use serde::Deserialize;
use tower_sessions::Session;

use super::{Shown, message, server_error};
use crate::bot_trap::{Traps, Verdict};
use crate::pages::{self, Layout};
use crate::{AppState, csrf, rate_limit};

const JOIN: &str = "/drops/{id}/wachtlijst/{product}";
const LEAVE: &str = "/wachtlijst/afmelden/{token}";

pub(super) fn routes(state: &AppState) -> Router<AppState> {
    let subscribe = rate_limit::apply(
        Router::new().route(JOIN, post(subscribe)),
        state,
        super::SUBSCRIBE_PERIOD,
        super::SUBSCRIBE_BURST,
    );
    Router::new()
        .route(JOIN, get(form))
        .route(
            "/wachtlijst/bevestig/{token}",
            get(confirm_form).post(confirm),
        )
        .route(LEAVE, get(leave_form).post(leave))
        .merge(rate_limit::apply(
            subscribe,
            state,
            super::CONFIRMATION_PERIOD,
            super::CONFIRMATION_BURST,
        ))
}

#[derive(Template)]
#[template(path = "alerts/waitlist.html")]
struct Page<'a> {
    layout: Layout<'a>,
    product: String,
    date: String,
    input: Signup,
    error: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "alerts/waitlist_action.html")]
struct Action<'a> {
    layout: Layout<'a>,
    title: &'static str,
    text: &'static str,
    submit: &'static str,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Signup {
    email: String,
    consent: String,
    #[serde(flatten)]
    traps: Traps,
}

async fn form(
    State(state): State<AppState>,
    session: Session,
    Path(ids): Path<(i64, i64)>,
) -> Response {
    show(&state, &session, ids, Signup::default(), None).await
}

async fn show(
    state: &AppState,
    session: &Session,
    (day, product): (i64, i64),
    input: Signup,
    error: Option<&'static str>,
) -> Response {
    let token = match csrf::token(session).await {
        Ok(token) => token,
        Err(error) => return server_error(state, &error),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(state, &error),
    };
    let item = match waitlist::sold_out(
        &mut conn,
        state.clock.as_ref(),
        BakeDayId::new(day),
        ProductId::new(product),
    )
    .await
    {
        Ok(Some(item)) => item,
        Ok(None) => return pages::error(state, StatusCode::NOT_FOUND),
        Err(error) => return server_error(state, &error),
    };
    pages::render(
        state,
        if error.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
        &Page {
            layout: Layout::new(state).with_csrf_token(token),
            product: item.product,
            date: state.i18n.long_date(item.date),
            input,
            error,
        },
    )
}

fn check_mail(state: &AppState) -> Response {
    message(
        state,
        StatusCode::OK,
        ("alerts-check-title", "waitlist-check"),
        "info",
        false,
        &Shown::default(),
    )
}

async fn subscribe(
    State(state): State<AppState>,
    session: Session,
    Path(ids): Path<(i64, i64)>,
    Form(input): Form<Signup>,
) -> Response {
    let error = match input.traps.check(state.clock.now()) {
        Verdict::Bot => return check_mail(&state),
        Verdict::TooFast => Some("contact-error-too-fast"),
        Verdict::Person if input.consent != "ja" => Some("waitlist-consent-error"),
        Verdict::Person => None,
    };
    if error.is_some() {
        return show(&state, &session, ids, input, error).await;
    }
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    let company = match notify::Company::load(&mut conn).await {
        Ok(company) => company,
        Err(error) => return server_error(&state, &error),
    };
    let result = waitlist::subscribe(
        &mut conn,
        state.clock.as_ref(),
        &Composer::new(&state.i18n, &company),
        &Links::new(&state.config.public_url),
        BakeDayId::new(ids.0),
        ProductId::new(ids.1),
        &input.email,
    )
    .await;
    drop(conn);
    match result {
        Ok(()) => check_mail(&state),
        Err(SubscriberError::Address) => {
            show(&state, &session, ids, input, Some("alerts-email-error")).await
        }
        Err(error) => server_error(&state, &error),
    }
}

async fn confirm_form(State(state): State<AppState>, session: Session) -> Response {
    action_form(
        &state,
        &session,
        "waitlist-confirm-title",
        "waitlist-confirm-intro",
        "waitlist-confirm-submit",
    )
    .await
}

async fn confirm(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    match waitlist::confirm(&mut conn, state.clock.as_ref(), &token).await {
        Ok(true) => message(
            &state,
            StatusCode::OK,
            ("alerts-confirmed-title", "waitlist-confirmed"),
            "success",
            false,
            &Shown::default(),
        ),
        Ok(false) => message(
            &state,
            StatusCode::NOT_FOUND,
            ("alerts-confirm-failed-title", "waitlist-expired"),
            "warning",
            false,
            &Shown::default(),
        ),
        Err(error) => server_error(&state, &error),
    }
}

async fn leave_form(State(state): State<AppState>, session: Session) -> Response {
    action_form(
        &state,
        &session,
        "waitlist-leave",
        "waitlist-leave-intro",
        "alerts-unsubscribe-submit",
    )
    .await
}

async fn action_form(
    state: &AppState,
    session: &Session,
    title: &'static str,
    text: &'static str,
    submit: &'static str,
) -> Response {
    let token = match csrf::token(session).await {
        Ok(token) => token,
        Err(error) => return server_error(state, &error),
    };
    pages::render(
        state,
        StatusCode::OK,
        &Action {
            layout: Layout::new(state).with_csrf_token(token),
            title,
            text,
            submit,
        },
    )
}

async fn leave(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    match waitlist::unsubscribe(&mut conn, &token).await {
        Ok(true) => message(
            &state,
            StatusCode::OK,
            ("alerts-unsubscribed-title", "waitlist-left"),
            "success",
            false,
            &Shown::default(),
        ),
        Ok(false) => message(
            &state,
            StatusCode::NOT_FOUND,
            ("alerts-confirm-failed-title", "waitlist-leave-expired"),
            "warning",
            false,
            &Shown::default(),
        ),
        Err(error) => server_error(&state, &error),
    }
}
