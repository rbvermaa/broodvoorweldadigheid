use askama::Template;
use auth::Permission;
use axum::{
    Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use domain::OrderId;
use jobs::operations::{self, Overview};
use tower_sessions::Session;

use super::{
    Flash, Rejection, Step, fail, layout, orders::order_path, redirect, require, saved, t, t_with,
};
use crate::{
    AppState,
    pages::{self, Layout},
    staff::Staff,
};

pub const PATH: &str = "/staff/operations";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page))
        .route("/staff/operations/mail/{id}", post(retry))
        .route("/staff/operations/payment/{id}", post(recheck))
}

struct Problem {
    href: String,
    number: String,
    description: String,
    action: String,
    label: String,
}

#[derive(Template)]
#[template(path = "staff/operations.html")]
struct Page<'a> {
    layout: Layout<'a>,
    backup: String,
    stale: bool,
    rows: Vec<Problem>,
    other: String,
    saved: bool,
    refused: bool,
}

pub fn backup(state: &AppState, report: &Overview) -> String {
    let Some(at) = report.backup else {
        return t(state, "ops-backup-unknown");
    };
    let local = domain::in_bakery_time(at);
    let id = if report.stale(state.clock.now()) {
        "ops-backup-late"
    } else {
        "ops-backup"
    };
    t_with(
        state,
        id,
        &[
            ("date", state.staff_i18n.short_date(local.date())),
            ("time", i18n::time(local.time())),
        ],
    )
}

async fn problems(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    report: &Overview,
) -> Step<Vec<Problem>> {
    let mut rows = Vec::new();
    for (ids, description, kind, button) in [
        (&report.missing, "ops-missing", "mail", "ops-retry"),
        (&report.failed, "ops-failed", "mail", "ops-retry"),
        (&report.delayed, "ops-delayed", "", ""),
        (
            &report.unresolved,
            "ops-unresolved",
            "payment",
            "ops-recheck",
        ),
        (&report.stalled, "ops-stalled", "", ""),
    ] {
        for &id in ids {
            let order = orders::order::get(conn, id)
                .await
                .map_err(|e| fail(state, &e))?;
            rows.push(Problem {
                href: order_path(id),
                number: order.number.to_string(),
                description: t(state, description),
                action: format!("{PATH}/{kind}/{}", id.get()),
                label: if button.is_empty() {
                    String::new()
                } else {
                    t(state, button)
                },
            });
        }
    }
    Ok(rows)
}

async fn page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(flash): Query<Flash>,
    Query(params): Query<std::collections::BTreeMap<String, String>>,
) -> Response {
    let result = async {
        require(&state, &staff, Permission::Settings)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let report = operations::overview(&mut conn, state.clock.as_ref())
            .await
            .map_err(|e| fail(&state, &e))?;
        let rows = problems(&state, &mut conn, &report).await?;
        drop(conn);
        let other = t_with(
            &state,
            "ops-other",
            &[("count", report.other_failures.to_string())],
        );
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &Page {
                layout: layout(&state, &session).await?,
                backup: backup(&state, &report),
                stale: report.stale(state.clock.now()),
                rows,
                other,
                saved: flash.saved(),
                refused: params.contains_key("refused"),
            },
        ))
    };
    result.await.unwrap_or_else(Rejection::into_response)
}

fn outcome(headers: &HeaderMap, success: bool) -> Response {
    if success {
        saved(headers, PATH)
    } else {
        redirect(headers, format!("{PATH}?refused=1"))
    }
}

async fn retry(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let result = async {
        require(&state, &staff, Permission::Settings)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let sent = operations::retry(
            &mut conn,
            state.clock.as_ref(),
            state.order_emails.as_ref(),
            OrderId::new(id),
            db::audit::Actor::Staff(staff.0.id),
        )
        .await;
        match sent {
            Ok(queued) => Ok(outcome(&headers, queued)),
            Err(jobs::EmailError::CompanyIncomplete) => Ok(outcome(&headers, false)),
            Err(e) => Err(fail(&state, &e).into()),
        }
    };
    result.await.unwrap_or_else(Rejection::into_response)
}

async fn recheck(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    let result = async {
        require(&state, &staff, Permission::Settings)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let pending = orders::unresolved_payments(&mut conn, state.clock.as_ref())
            .await
            .map_err(|e| fail(&state, &e))?;
        drop(conn);
        let order = OrderId::new(id);
        Ok(outcome(
            &headers,
            pending.contains(&order) && crate::shop::recheck_order(&state, order).await.is_ok(),
        ))
    };
    result.await.unwrap_or_else(Rejection::into_response)
}
