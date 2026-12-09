//! "More" (ADR 0055): on a phone, the sections the bottom bar leaves out, the search, and
//! the staff member's own links and log out.

use askama::Template;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use tower_sessions::Session;

use super::nav::MORE_PATH;
use super::{Outcome, Rejection, layout};
use crate::pages::{self, Layout};
use crate::staff::{Staff, role_message};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route(MORE_PATH, get(page))
}

#[derive(Template)]
#[template(path = "staff/menu.html")]
struct Page<'a> {
    layout: Layout<'a>,
    name: &'a str,
    role: &'static str,
}

async fn render(state: &AppState, session: &Session, staff: &Staff) -> Outcome {
    Ok(pages::render(
        state,
        StatusCode::OK,
        &Page {
            layout: layout(state, session).await?,
            name: &staff.0.name,
            role: role_message(staff.0.role),
        },
    ))
}

pub async fn page(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    render(&state, &session, &staff)
        .await
        .unwrap_or_else(Rejection::into_response)
}
