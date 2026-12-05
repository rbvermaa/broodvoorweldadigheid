//! "Your name": every staff member sets the name shown with their notes and sign-ins.

use askama::Template;
use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use tower_sessions::Session;

use super::form::Fields;
use super::{Flash, Outcome, Rejection, fail, invalid_status, layout, saved, t};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub const PATH: &str = "/staff/name";

pub fn routes() -> Router<AppState> {
    Router::new().route(PATH, get(page).post(save))
}

#[derive(Template)]
#[template(path = "staff/own_name.html")]
struct Page<'a> {
    layout: Layout<'a>,
    action: &'static str,
    current: String,
    error: String,
    saved: bool,
}

async fn render(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    current: String,
    error: String,
    saved: bool,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &Page {
            layout: layout(state, session).await?,
            action: PATH,
            current,
            error,
            saved,
        },
    ))
}

pub async fn page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(flash): Query<Flash>,
) -> Response {
    let name = domain::shown_staff_name(&staff.0.name).to_owned();
    render(
        &state,
        &session,
        StatusCode::OK,
        name,
        String::new(),
        flash.saved(),
    )
    .await
    .unwrap_or_else(Rejection::into_response)
}

pub async fn save(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        let name = fields.text("name");
        match auth::staff::set_name(&state.pool, staff.0.id, name).await {
            Ok(_) => Ok(saved(&headers, PATH)),
            Err(auth::staff::Error::InvalidName) => {
                render(
                    &state,
                    &session,
                    invalid_status(&headers),
                    name.to_owned(),
                    t(&state, "staff-name-error"),
                    false,
                )
                .await
            }
            Err(error) => Err(fail(&state, &error).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
