use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::{BakeDay, BakeDayStatus};
use domain::{BakeDayId, ProductId};
use production::closing::{self, Capacity, Leftovers, Product, Record};
use tower_sessions::Session;

use super::bake_days::{self, day_path};
use super::form::{Fields, parse_count};
use super::{Flash, Outcome, Rejection, Step, fail, layout, redirect, require, saved, t, t_with};
use crate::components::{Cell, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

const PATH: &str = "/staff/bake-days/{id}/summary";
const FINISH: &str = "/staff/bake-days/{id}/summary/finish";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page).post(save))
        .route(FINISH, post(finish))
}

fn path(day: BakeDayId) -> String {
    format!("{}/summary", day_path(day))
}

fn columns(state: &AppState, labels: &[&str]) -> Vec<Cell> {
    labels.iter().map(|id| Cell::text(t(state, id))).collect()
}

pub struct Comparison {
    pub note: String,
    pub table: Table,
}

pub async fn comparison(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    day: BakeDayId,
) -> Step<Option<Comparison>> {
    let data = closing::previous(conn, day)
        .await
        .map_err(|e| fail(state, &e))?;
    if data.products.is_empty() && data.note.is_empty() {
        return Ok(None);
    }
    let qty = |n: Option<i64>| {
        Cell::number(n.map_or_else(|| t(state, "summary-untracked"), |n| n.to_string()))
    };
    Ok(Some(Comparison {
        note: data.note,
        table: Table {
            id: "last-bakes".into(),
            caption: t(state, "summary-previous"),
            head: columns(
                state,
                &[
                    "production-product",
                    "summary-date",
                    "production-ordered",
                    "summary-extras",
                    "summary-usable",
                    "summary-waste",
                ],
            ),
            rows: data
                .products
                .iter()
                .map(|p| {
                    vec![
                        Cell::text(p.name.clone()),
                        Cell::text(state.staff_i18n.short_date_with_year(p.date)),
                        qty(Some(p.ordered)),
                        qty(Some(p.extras)),
                        qty(p.usable()),
                        qty(p.waste),
                    ]
                })
                .collect(),
        },
    }))
}

fn ratio(state: &AppState, n: u64, d: u64) -> String {
    if d == 0 {
        return t(state, "summary-na");
    }
    let percent = (u128::from(n) * 100 + u128::from(d) / 2) / u128::from(d);
    t_with(
        state,
        "summary-ratio",
        &[
            ("n", n.to_string()),
            ("total", d.to_string()),
            ("percent", percent.to_string()),
        ],
    )
}

fn product_row(state: &AppState, p: &Product, allocated: u64) -> Vec<Cell> {
    let c = p.counts;
    let actual = |v: u64| {
        Cell::number(if p.recorded {
            v.to_string()
        } else {
            t(state, "summary-untracked")
        })
    };
    let sold = match p.capacity {
        Capacity::OutsideRange => t(state, "summary-na"),
        Capacity::Unlimited => t(state, "summary-unlimited"),
        Capacity::Limited(max) => ratio(state, c.ordered, u64::from(max).saturating_sub(c.extras)),
    };
    let qty = |n: u64| Cell::number(n.to_string());
    let balance = match p.left() {
        Some(left) if left < allocated || c.usable() < p.collected => t(state, "summary-check"),
        Some(left) => (left - allocated).to_string(),
        None => t(state, "summary-untracked"),
    };
    vec![
        Cell::text(p.name.clone()),
        qty(c.ordered),
        qty(c.extras),
        actual(c.baked),
        actual(c.rejected),
        actual(c.usable()),
        qty(p.collected),
        qty(p.uncollected()),
        Cell::number(balance),
        Cell::number(sold),
        Cell::number(ratio(state, c.rejected, c.baked)),
    ]
}

async fn metrics(state: &AppState, conn: &mut sqlx::PgConnection, day: &BakeDay) -> Step<Table> {
    let report = reports::drop_summary::metrics(conn, state.clock.as_ref(), day.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let checkout = report.checkout;
    let opening = orders::audit::history(conn, bakedays::days::AUDIT_ENTITY, day.id.get())
        .await
        .map_err(|e| fail(state, &e))?
        .into_iter()
        .find(|row| row.action == "opened");
    let elapsed = checkout
        .sold_out_at
        .zip(opening)
        .filter(|(at, opened)| *at >= opened.at)
        .map_or_else(
            || t(state, "summary-na"),
            |(at, opened)| {
                let minutes = (at.as_second() - opened.at.as_second()) / 60;
                t_with(
                    state,
                    "summary-minutes",
                    &[("minutes", minutes.to_string())],
                )
            },
        );
    let value = |n: Option<i64>| n.map_or_else(|| t(state, "summary-untracked"), |i| i.to_string());
    let row = |label, text| vec![Cell::text(t(state, label)), Cell::number(text)];
    let share = |n: i64, d: i64| ratio(state, n.unsigned_abs(), d.unsigned_abs());
    Ok(Table {
        id: "drop-metrics".into(),
        caption: t(state, "summary-metrics"),
        head: columns(state, &["summary-measure", "summary-result"]),
        rows: vec![
            row("summary-net", super::reports::money(report.net)),
            row("day-paid-refunds", super::reports::money(report.refunds)),
            row("summary-submissions", value(checkout.submissions)),
            row("summary-stock", value(checkout.stock_conflicts)),
            row(
                "summary-completed",
                share(checkout.paid_orders, checkout.orders),
            ),
            row("summary-attempts", checkout.payment_attempts.to_string()),
            row("summary-failures", checkout.failed_attempts.to_string()),
            row("summary-expired", checkout.expired_holds.to_string()),
            row("summary-sold-out", elapsed),
            row("summary-repeat", share(report.returning, report.identified)),
            row("summary-saved", report.saved.to_string()),
            row("summary-interventions", report.interventions.to_string()),
        ],
    })
}

struct Row {
    id: i64,
    legend: String,
    fields: Vec<(String, String, String)>,
}

fn input(state: &AppState, product: &Product, d: Leftovers, posted: Option<&Fields>) -> Row {
    let id = product.id.get();
    let fields = [
        ("freezer", "summary-freezer", d.freezer),
        ("counter", "summary-counter", d.counter),
        ("given", "summary-given", d.given),
        ("discarded", "summary-discarded", d.discarded),
    ]
    .into_iter()
    .map(|(key, label, n)| {
        let name = format!("{key}-{id}");
        let value = posted.map_or_else(|| n.to_string(), |f| f.text(&name).to_owned());
        (name, t(state, label), value)
    })
    .collect();
    let legend = t_with(
        state,
        "summary-left",
        &[
            ("product", product.name.clone()),
            ("left", product.left().unwrap_or_default().to_string()),
        ],
    );
    Row { id, legend, fields }
}

#[derive(Template)]
#[template(path = "staff/drop_summary.html")]
struct Page<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    action: String,
    finish: String,
    saved: bool,
    error: String,
    counts: String,
    payments: String,
    products: Table,
    metrics: Option<Table>,
    editable: bool,
    can_finish: bool,
    rows: Vec<Row>,
    note: String,
}

enum Answer<'a> {
    View(bool),
    Blocked(&'static str),
    Invalid(&'a Fields, &'static str),
}

async fn render(
    state: &AppState,
    staff: &Staff,
    session: &Session,
    day: &BakeDay,
    answer: Answer<'_>,
) -> Outcome {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let report = closing::summary(&mut conn, day.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let metrics = if staff.0.role.can(Permission::ViewReports) {
        Some(metrics(state, &mut conn, day).await?)
    } else {
        None
    };
    drop(conn);
    let (status, saved, posted, error) = match answer {
        Answer::View(saved) => (StatusCode::OK, saved, None, String::new()),
        Answer::Blocked(id) => (StatusCode::OK, false, None, t(state, id)),
        Answer::Invalid(fields, id) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            false,
            Some(fields),
            t(state, id),
        ),
    };
    let mut rows = Vec::new();
    let mut products = Table {
        id: "drop-production".into(),
        caption: t(state, "summary-products"),
        head: columns(
            state,
            &[
                "production-product",
                "production-ordered",
                "summary-extras",
                "summary-baked",
                "summary-waste",
                "summary-usable",
                "summary-collected",
                "summary-uncollected",
                "summary-unassigned",
                "summary-capacity",
                "summary-waste-rate",
            ],
        ),
        rows: Vec::new(),
    };
    for product in &report.products {
        let d = report
            .record
            .destinations
            .get(&product.id)
            .copied()
            .unwrap_or_default();
        products.rows.push(product_row(state, product, d.total()));
        if product.left().is_some_and(|left| left > 0) || d.total() > 0 {
            rows.push(input(state, product, d, posted));
        }
    }
    let can_finish = day.status == BakeDayStatus::Closed && state.clock.now() >= day.bake_starts_at;
    let action = path(day.id);
    let note = posted.map_or(report.record.note, |fields| fields.raw("note").to_owned());
    Ok(pages::render(
        state,
        status,
        &Page {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "summary-heading",
                &[("date", state.staff_i18n.long_date(day.date))],
            ),
            back: day_path(day.id),
            finish: format!("{action}/finish"),
            action,
            saved,
            error,
            counts: t_with(
                state,
                "summary-counts",
                &[
                    ("collected", report.collected.to_string()),
                    ("waiting", report.waiting.to_string()),
                ],
            ),
            payments: t_with(
                state,
                "summary-payments",
                &[
                    ("pending", report.pending.to_string()),
                    ("unresolved", report.unresolved.to_string()),
                ],
            ),
            products,
            metrics,
            editable: can_finish || day.status == BakeDayStatus::Done,
            can_finish,
            rows,
            note,
        },
    ))
}

#[derive(serde::Deserialize)]
struct Problem {
    unfinished: Option<String>,
}

async fn page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(flash): Query<Flash>,
    Query(problem): Query<Problem>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = bake_days::load(&state, &id).await?;
        let answer = match problem.unfinished.as_deref() {
            Some("payment") => Answer::Blocked("summary-paying"),
            Some(_) => Answer::Blocked("summary-unfinished"),
            None => Answer::View(flash.saved()),
        };
        render(&state, &staff, &session, &day, answer).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn read(fields: &Fields) -> Result<Record, production::Error> {
    let mut record = Record {
        note: fields.text("note").to_owned(),
        ..Record::default()
    };
    for id in fields.all("product") {
        let product = ProductId::new(
            id.parse()
                .map_err(|_| production::Error::Invalid("leftover"))?,
        );
        let count = |key| {
            parse_count(fields.text(&format!("{key}-{id}")))
                .ok_or(production::Error::Invalid("leftover"))
        };
        let qty = Leftovers {
            freezer: count("freezer")?,
            counter: count("counter")?,
            given: count("given")?,
            discarded: count("discarded")?,
        };
        record.destinations.insert(product, qty);
    }
    Ok(record)
}

async fn save(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = bake_days::load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result = match read(&fields) {
            Ok(record) => {
                closing::save(&mut conn, state.clock.as_ref(), day.id, staff.0.id, &record).await
            }
            Err(error) => Err(error),
        };
        drop(conn);
        let error = match result {
            Ok(()) => return Ok(saved(&headers, &path(day.id))),
            Err(production::Error::Invalid("note")) => "summary-note-length",
            Err(production::Error::Invalid("status")) => "summary-status",
            Err(production::Error::Invalid(_)) => "summary-invalid",
            Err(e) => return Err(fail(&state, &e).into()),
        };
        render(
            &state,
            &staff,
            &session,
            &day,
            Answer::Invalid(&fields, error),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn finish(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let day = bake_days::load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        match closing::finish(&mut conn, state.clock.as_ref(), day.id, staff.0.id).await {
            Ok(()) => Ok(saved(&headers, &path(day.id))),
            Err(production::Error::Invalid("paying")) => Ok(redirect(
                &headers,
                format!("{}?unfinished=payment", path(day.id)),
            )),
            Err(production::Error::Invalid(_)) => {
                Ok(redirect(&headers, format!("{}?unfinished=1", path(day.id))))
            }
            Err(e) => Err(Rejection::from(fail(&state, &e))),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
