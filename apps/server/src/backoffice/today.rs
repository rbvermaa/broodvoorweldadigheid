//! Vandaag, the back-office home (F25, ADR 0057): what needs attention, money that has to
//! go back to customers (ADR 0012), how far the current Bread Drop is, and a quick note for
//! the logboek.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::{BakeDay, BakeDayStatus};
use jiff::Timestamp;
use orders::{RefundState, RefundToDo};
use production::journal::{self, Entry, EntryInput};
use production::progress::{self, ProductProgress};
use recipes::margin::Health;
use tower_sessions::Session;

use super::costing;
use super::form::Fields;
use super::journal::{self as logboek, NoteForm, read_note};
use super::orders as orders_page;
use super::{
    Flash, Outcome, Rejection, Step, fail, invalid_status, layout, saved, t, t_count, t_with,
};
use crate::components::{Cell, Table};
use crate::pages::{self, Layout};
use crate::staff::{Staff, role_message};
use crate::state::AppState;

pub const PATH: &str = "/staff";
pub const NOTE_PATH: &str = "/staff/vandaag/notitie";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page))
        .route(NOTE_PATH, post(add_note))
}

/// One attention tile: a number, a sentence and a link. `empty` dims it.
pub struct Tile {
    pub id: &'static str,
    pub label: String,
    pub value: String,
    pub text: String,
    pub action: String,
    pub href: String,
    pub empty: bool,
}

/// A product's bar: baked, then still in a batch, as percentages of the bar.
pub struct ProgressRow {
    pub name: String,
    pub made_pct: u64,
    pub busy_pct: u64,
    pub summary: String,
    pub detail: String,
    pub yield_text: String,
    pub short_orders: Option<String>,
    pub short_extras: Option<String>,
    pub described: String,
}

pub struct DropCard {
    pub heading: String,
    pub today: bool,
    pub rows: Vec<ProgressRow>,
    pub links: Vec<(String, String)>,
}

struct Stage {
    id: i64,
    date: String,
    label: &'static str,
    links: Vec<(&'static str, String)>,
}

fn stage(state: &AppState, day: &BakeDay, now: Timestamp) -> Option<Stage> {
    let mut links = Vec::new();
    let mut link = |text, path| links.push((text, day_path(day, path)));
    let label = match day.status {
        BakeDayStatus::Cancelled => return None,
        BakeDayStatus::Done => {
            link("vandaag-review", "/summary");
            "vandaag-finished"
        }
        BakeDayStatus::Draft if day.online_ordering => {
            link("vandaag-stage-details", "");
            if day.opens_at.is_some_and(|at| at <= now) {
                "vandaag-missed"
            } else {
                "vandaag-plan"
            }
        }
        BakeDayStatus::Open if day.cutoff_at.is_some_and(|at| now < at) => {
            link("staff-nav-orders", "/orders");
            link("vandaag-needs", "/ingredients");
            "vandaag-selling"
        }
        _ if day.bake_starts_at > now => {
            link("vandaag-needs", "/ingredients");
            link("vandaag-drop-production", "/production");
            link("vandaag-drop-batches", "/batches");
            "vandaag-prepare"
        }
        _ => {
            link("vandaag-drop-batches", "/batches");
            if day.online_ordering {
                link("vandaag-drop-pickup", "/pickup-list");
            }
            link("vandaag-review", "/summary");
            "vandaag-baking"
        }
    };
    Some(Stage {
        id: day.id.get(),
        date: state.staff_i18n.short_date(day.date),
        label,
        links,
    })
}

pub struct NoteView {
    pub text: String,
    pub measured: String,
    pub byline: String,
    pub href: String,
}

#[derive(Template)]
#[template(path = "staff/home.html")]
struct Page<'a> {
    layout: Layout<'a>,
    date: String,
    attention: String,
    name: &'a str,
    role: &'static str,
    kitchen_unapproved: bool,
    can_edit_allergens: bool,
    /// Planned Bread Drops due within a week that are not ready to open, and their card.
    not_ready: Vec<(String, String)>,
    stages: Vec<Stage>,
    tiles: Vec<Tile>,
    refunds: Option<Table>,
    pickups: Option<(String, String)>,
    drop: Option<DropCard>,
    can_note: bool,
    note_action: &'static str,
    journal_href: String,
    form: NoteForm,
    notes: Vec<NoteView>,
    saved: bool,
}

fn can(staff: &Staff, permission: Permission) -> bool {
    staff.0.role.can(permission)
}

/// Integer division, rounded to the nearest whole.
const fn ratio(part: u64, whole: u64) -> u64 {
    (part * 100 + whole / 2) / whole
}

fn progress_row(state: &AppState, product: &ProductProgress) -> ProgressRow {
    let c = product.counts;
    let target = c.to_bake();
    let whole = target.max(c.usable() + c.in_batches).max(1);
    let made_pct = ratio(c.usable(), whole).min(100);
    let busy_pct = ratio(c.in_batches, whole).min(100 - made_pct);
    let n = |v: u64| v.to_string();
    ProgressRow {
        name: product.name.clone(),
        made_pct,
        busy_pct,
        summary: t_with(
            state,
            "vandaag-progress-summary",
            &[("made", n(c.usable())), ("target", n(target))],
        ),
        yield_text: t_with(
            state,
            "vandaag-yield",
            &[
                ("baked", n(c.baked)),
                ("rejected", n(c.rejected)),
                ("usable", n(c.usable())),
            ],
        ),
        short_orders: (c.short_for_orders() > 0).then(|| {
            t_with(
                state,
                "vandaag-short-orders",
                &[("pieces", n(c.short_for_orders()))],
            )
        }),
        short_extras: (c.short_for_extras() > 0).then(|| {
            t_with(
                state,
                "vandaag-short-extras",
                &[("pieces", n(c.short_for_extras()))],
            )
        }),
        detail: t_with(
            state,
            "vandaag-progress-detail",
            &[
                ("ordered", n(c.ordered)),
                ("extras", n(c.extras)),
                ("busy", n(c.in_batches)),
            ],
        ),
        described: t_with(
            state,
            "vandaag-progress-described",
            &[
                ("made", n(c.usable())),
                ("target", n(target)),
                ("busy", n(c.in_batches)),
            ],
        ),
    }
}

fn day_path(day: &BakeDay, rest: &str) -> String {
    format!("/staff/bake-days/{}{rest}", day.id.get())
}

/// "2 d 5 u", "5 u 20 min" or "12 min" until `at`.
fn countdown(state: &AppState, now: Timestamp, at: Timestamp) -> String {
    let minutes = at.duration_since(now).as_secs().max(0) / 60;
    let (days, hours, mins) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    let s = |v: i64| v.to_string();
    if days > 0 {
        t_with(
            state,
            "vandaag-countdown-days",
            &[("days", s(days)), ("hours", s(hours))],
        )
    } else if hours > 0 {
        t_with(
            state,
            "vandaag-countdown-hours",
            &[("hours", s(hours)), ("minutes", s(mins))],
        )
    } else {
        t_with(state, "vandaag-countdown-minutes", &[("minutes", s(mins))])
    }
}

fn tile(
    id: &'static str,
    label: String,
    count: u32,
    text: String,
    action: String,
    href: String,
) -> Tile {
    Tile {
        id,
        label,
        value: count.to_string(),
        text,
        action,
        href,
        empty: count == 0,
    }
}

/// "12 min", "5 h" or "3 d" since `since`.
fn age(state: &AppState, now: Timestamp, since: Timestamp) -> String {
    let minutes = now.duration_since(since).as_secs().max(0) / 60;
    let s = |v: i64| v.to_string();
    if minutes >= 1440 {
        t_with(
            state,
            "vandaag-refunds-age-days",
            &[("days", s(minutes / 1440))],
        )
    } else if minutes >= 60 {
        t_with(
            state,
            "vandaag-refunds-age-hours",
            &[("hours", s(minutes / 60))],
        )
    } else {
        t_with(
            state,
            "vandaag-refunds-age-minutes",
            &[("minutes", s(minutes))],
        )
    }
}

/// Money that has to go back and has not: refund due payments and refunds that failed or
/// were never sent (ADR 0012, ADR 0028), each linking to its order.
fn refunds_table(state: &AppState, now: Timestamp, list: &[RefundToDo]) -> Table {
    let rows = list
        .iter()
        .map(|item| {
            let why = item.reason.map_or_else(
                || t(state, "vandaag-refunds-cancelled"),
                |reason| orders_page::reason_text(state, reason),
            );
            let status = match &item.refund {
                None => t(state, "vandaag-refunds-state-due"),
                Some((RefundState::Failed, Some(error))) => t_with(
                    state,
                    "vandaag-refunds-state-failed-error",
                    &[("error", error.clone())],
                ),
                Some((RefundState::Failed, None)) => t(state, "vandaag-refunds-state-failed"),
                Some(_) => t(state, "vandaag-refunds-state-unsent"),
            };
            vec![
                Cell::link(
                    item.order_number.to_string(),
                    orders_page::order_path(item.order_id),
                ),
                Cell::number(crate::backoffice::money(item.amount.cents())),
                Cell::text(why),
                Cell::text(status),
                Cell::text(age(state, now, item.since)),
            ]
        })
        .collect();
    Table {
        id: "terug-te-betalen".to_owned(),
        caption: t(state, "vandaag-refunds-caption"),
        head: vec![
            Cell::text(t(state, "vandaag-refunds-order")),
            Cell::number(t(state, "vandaag-refunds-amount")),
            Cell::text(t(state, "vandaag-refunds-why")),
            Cell::text(t(state, "vandaag-refunds-state")),
            Cell::text(t(state, "vandaag-refunds-waiting")),
        ],
        rows,
    }
}

fn not_ready_text(state: &AppState, day: &BakeDay, count: u32) -> String {
    let mut args = i18n::FluentArgs::new();
    args.set("drop", state.staff_i18n.short_date(day.date));
    args.set("n", i64::from(count));
    state
        .staff_i18n
        .t("vandaag-not-ready", Some(&args))
        .unwrap_or_else(|error| {
            tracing::error!(%error, "missing text");
            "vandaag-not-ready".to_owned()
        })
}

fn invoices_text(state: &AppState, orders: u32, total: domain::Money) -> String {
    let mut args = i18n::FluentArgs::new();
    args.set("n", i64::from(orders));
    args.set("total", crate::backoffice::money(total.cents()));
    state
        .staff_i18n
        .t("vandaag-invoices-text", Some(&args))
        .unwrap_or_else(|error| {
            tracing::error!(%error, "missing text");
            "vandaag-invoices-text".to_owned()
        })
}

fn note_view(state: &AppState, entry: &Entry) -> NoteView {
    NoteView {
        text: entry.note.clone(),
        measured: logboek::measured(state, entry.kitchen_temp_tenths_c, entry.humidity_pct),
        byline: t_with(
            state,
            "vandaag-note-byline",
            &[
                ("name", logboek::author(state, entry)),
                ("time", i18n::Amsterdam::new().time(entry.created_at)),
            ],
        ),
        href: format!(
            "{}#notitie-{}",
            logboek::day_path(entry.day),
            entry.id.get()
        ),
    }
}

/// Everything on the page but the form, read once per request.
async fn render(
    state: &AppState,
    session: &Session,
    staff: &Staff,
    status: StatusCode,
    form: NoteForm,
    saved: bool,
) -> Outcome {
    let now = state.clock.now();
    let today = state.clock.now_in_bakery().date();
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let kitchen = catalog::company::kitchen_may_contain(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let current = bakedays::days::current_or_next(&mut conn, today)
        .await
        .map_err(|e| fail(state, &e))?;
    let mut attention = u32::from(kitchen.approval.is_none());
    let mut tiles = Vec::new();
    if can(staff, Permission::ManageCharities) {
        let tasks = reports::payouts::attention(&mut conn, now)
            .await
            .map_err(|e| fail(state, &e))?;
        let count = tasks.transfers.saturating_add(tasks.overdue);
        attention = attention.saturating_add(count);
        tiles.push(tile(
            "impact",
            t(state, "staff-group-impact"),
            count,
            t_with(
                state,
                "staff-impact-due",
                &[
                    ("amount", super::money(tasks.total.cents())),
                    ("count", tasks.overdue.to_string()),
                ],
            ),
            t(state, "reports-payouts-title"),
            "/staff/reports/payouts".to_owned(),
        ));
    }
    if can(staff, Permission::Settings) {
        let report = jobs::operations::overview(&mut conn, state.clock.as_ref())
            .await
            .map_err(|e| fail(state, &e))?;
        let count = u32::try_from(report.issues())
            .unwrap_or(u32::MAX)
            .saturating_add(u32::from(report.stale(now)));
        attention = attention.saturating_add(count);
        tiles.push(tile(
            "operations",
            t(state, "ops-title"),
            count,
            super::operations::backup(state, &report),
            t(state, "ops-open"),
            super::operations::PATH.to_owned(),
        ));
    }

    if can(staff, Permission::EditAllergens) {
        let open = catalog::products::unapproved_count(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        attention += open;
        tiles.push(tile(
            "allergens",
            t(state, "vandaag-allergens-label"),
            open,
            t_count(state, "vandaag-allergens-text", open),
            t(state, "vandaag-allergens-action"),
            "/staff/products".to_owned(),
        ));
    }
    if can(staff, Permission::Production) {
        let blocked = match &current {
            Some(day) => production::label_check::blocked_on_day(&mut conn, day.id)
                .await
                .map_err(|e| fail(state, &e))?
                .len(),
            None => 0,
        };
        let blocked = u32::try_from(blocked).unwrap_or(u32::MAX);
        if kitchen.approval.is_some() {
            attention += blocked;
        }
        tiles.push(tile(
            "labels",
            t(state, "vandaag-labels-label"),
            blocked,
            t_count(state, "vandaag-labels-text", blocked),
            t(state, "vandaag-labels-action"),
            current.as_ref().map_or_else(
                || "/staff/bake-days".to_owned(),
                |d| day_path(d, "/batches"),
            ),
        ));
    }
    if can(staff, Permission::Costing) {
        let gaps = recipes::prices::cost_gaps(&mut conn, today)
            .await
            .map_err(|e| fail(state, &e))?;
        let open = gaps.without_recipe + gaps.without_cost;
        attention += open;
        tiles.push(tile(
            "costing",
            t(state, "vandaag-costing-label"),
            open,
            t_with(
                state,
                "vandaag-costing-text",
                &[
                    ("recipe", gaps.without_recipe.to_string()),
                    ("cost", gaps.without_cost.to_string()),
                ],
            ),
            t(state, "vandaag-costing-action"),
            "/staff/costing".to_owned(),
        ));
        let threshold = catalog::company::margin_threshold(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        let active: Vec<_> = catalog::products::list_all(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?
            .into_iter()
            .filter(|p| p.active)
            .collect();
        let margins = recipes::margin::margins(&mut conn, &active, today, threshold)
            .await
            .map_err(|e| fail(state, &e))?;
        let count = |health: Health| {
            u32::try_from(
                margins
                    .iter()
                    .filter(|m| m.margin.health() == health)
                    .count(),
            )
            .unwrap_or(u32::MAX)
        };
        let (negative, thin) = (count(Health::Negative), count(Health::Thin));
        attention += negative;
        tiles.push(tile(
            "margin",
            t(state, "vandaag-margin-label"),
            negative.saturating_add(thin),
            t_with(
                state,
                "vandaag-margin-text",
                &[
                    ("negative", negative.to_string()),
                    ("thin", thin.to_string()),
                ],
            ),
            t(state, "vandaag-margin-action"),
            costing::filtered_path(if negative > 0 {
                Health::Negative
            } else {
                Health::Thin
            }),
        ));
    }
    let mut not_ready = Vec::new();
    let mut stages = Vec::new();
    if can(staff, Permission::ManageBakeDays) {
        let week = state
            .clock
            .now_in_bakery()
            .checked_add(jiff::ToSpan::days(7))
            .map_or(Timestamp::MAX, |later| later.timestamp());
        let upcoming = bakedays::days::list_between(
            &mut conn,
            today.yesterday().unwrap_or(today),
            domain::in_bakery_time(week).date(),
        )
        .await
        .map_err(|e| fail(state, &e))?;
        stages.extend(upcoming.iter().filter_map(|day| stage(state, day, now)));
        let planned = bakedays::days::planned_by(&mut conn, now, week)
            .await
            .map_err(|e| fail(state, &e))?;
        for day in planned {
            let readiness = bakedays::ready::readiness(&mut conn, day.id, now)
                .await
                .map_err(|e| fail(state, &e))?;
            let count = u32::try_from(readiness.must_fix.len()).unwrap_or(u32::MAX);
            let missed = day.opens_at.is_some_and(|at| at <= now);
            if count > 0 || missed {
                attention = attention.saturating_add(1);
                let message = if missed {
                    format!(
                        "{} · {}",
                        t(state, "vandaag-missed"),
                        state.staff_i18n.short_date(day.date)
                    )
                } else {
                    not_ready_text(state, &day, count)
                };
                not_ready.push((
                    message,
                    format!("{}#{}", day_path(&day, ""), super::ready::ANCHOR),
                ));
            }
        }
    }
    if can(staff, Permission::ManageBakeDays) {
        let next = bakedays::days::next_deadline(&mut conn, now)
            .await
            .map_err(|e| fail(state, &e))?;
        tiles.push(
            match next.as_ref().zip(next.as_ref().and_then(|d| d.cutoff_at)) {
                Some((day, cutoff)) => {
                    let local = i18n::Amsterdam::new();
                    Tile {
                        id: "deadline",
                        label: t(state, "vandaag-deadline-label"),
                        value: countdown(state, now, cutoff),
                        text: t_with(
                            state,
                            "vandaag-deadline-text",
                            &[
                                ("date", state.staff_i18n.short_date(local.date(cutoff))),
                                ("time", local.time(cutoff)),
                                ("drop", state.staff_i18n.short_date(day.date)),
                            ],
                        ),
                        action: t(state, "vandaag-deadline-action"),
                        href: day_path(day, ""),
                        empty: false,
                    }
                }
                None => Tile {
                    id: "deadline",
                    label: t(state, "vandaag-deadline-label"),
                    value: t(state, "vandaag-deadline-none-value"),
                    text: t(state, "vandaag-deadline-none"),
                    action: t(state, "vandaag-deadline-none-action"),
                    href: "/staff/bake-days".to_owned(),
                    empty: true,
                },
            },
        );
    }
    if can(staff, Permission::Invoicing) {
        let open = reports::invoices::to_invoice(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        attention += open.orders;
        tiles.push(tile(
            "invoices",
            t(state, "vandaag-invoices-label"),
            open.orders,
            invoices_text(state, open.orders, open.total),
            t(state, "vandaag-invoices-action"),
            "/staff/business-accounts".to_owned(),
        ));
    }

    let refunds = if can(staff, Permission::Refund) {
        let list = orders::to_do(&mut conn, now)
            .await
            .map_err(|e| fail(state, &e))?;
        attention = attention.saturating_add(u32::try_from(list.len()).unwrap_or(u32::MAX));
        (!list.is_empty()).then(|| refunds_table(state, now, &list))
    } else {
        None
    };

    let pickups = if can(staff, Permission::PickupList) {
        let windows = production::pickup::windows_on(&mut conn, today)
            .await
            .map_err(|e| fail(state, &e))?;
        let total: u64 = windows.iter().map(|w| w.total).sum();
        let done: u64 = windows.iter().map(|w| w.done).sum();
        (total > 0).then(|| {
            (
                format!("/staff/pickups?date={today}"),
                t_with(
                    state,
                    "pickup-list-progress",
                    &[("done", done.to_string()), ("total", total.to_string())],
                ),
            )
        })
    } else {
        None
    };

    let drop_card = match &current {
        Some(day) if can(staff, Permission::ViewOrders) => {
            let products = progress::for_day(&mut conn, day.id)
                .await
                .map_err(|e| fail(state, &e))?;
            let mut links = Vec::new();
            links.push((t(state, "staff-nav-orders"), day_path(day, "/orders")));
            if can(staff, Permission::Production) {
                links.push((
                    t(state, "vandaag-drop-production"),
                    day_path(day, "/production"),
                ));
                links.push((t(state, "vandaag-drop-batches"), day_path(day, "/batches")));
            }
            if can(staff, Permission::PickupList) {
                links.push((
                    t(state, "vandaag-drop-pickup"),
                    day_path(day, "/pickup-list"),
                ));
            }
            Some(DropCard {
                heading: t_with(
                    state,
                    "vandaag-drop-heading",
                    &[("date", state.staff_i18n.short_date(day.date))],
                ),
                today: day.date == today,
                rows: products.iter().map(|p| progress_row(state, p)).collect(),
                links,
            })
        }
        _ => None,
    };

    let can_note = can(staff, Permission::Production);
    let notes = if can_note {
        journal::entries(&mut conn, today)
            .await
            .map_err(|e| fail(state, &e))?
            .iter()
            .map(|entry| note_view(state, entry))
            .collect()
    } else {
        Vec::new()
    };
    drop(conn);

    Ok(pages::render(
        state,
        status,
        &Page {
            layout: layout(state, session).await?,
            date: state.staff_i18n.short_date(today),
            attention: t_count(state, "vandaag-attention", attention),
            name: &staff.0.name,
            role: role_message(staff.0.role),
            kitchen_unapproved: kitchen.approval.is_none(),
            can_edit_allergens: can(staff, Permission::EditAllergens),
            not_ready,
            stages,
            tiles,
            refunds,
            drop: drop_card,
            pickups,
            can_note,
            note_action: NOTE_PATH,
            journal_href: logboek::day_path(today),
            form,
            notes,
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
    render(
        &state,
        &session,
        &staff,
        StatusCode::OK,
        NoteForm::default(),
        flash.saved(),
    )
    .await
    .unwrap_or_else(Rejection::into_response)
}

/// Adds a logboek entry for today, as the bakery's clock reads it.
pub async fn add_note(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        super::require(&state, &staff, Permission::Production)?;
        let today = state.clock.now_in_bakery().date();
        let input = match read_note(&state, &fields, today, today) {
            Ok(input) => input,
            Err(form) => {
                return render(
                    &state,
                    &session,
                    &staff,
                    invalid_status(&headers),
                    form,
                    false,
                )
                .await;
            }
        };
        add(&state, &staff, &input).await?;
        Ok(saved(&headers, PATH))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn add(state: &AppState, staff: &Staff, input: &EntryInput) -> Step<()> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    journal::add(&mut conn, state.clock.as_ref(), staff.0.id, input)
        .await
        .map_err(|e| fail(state, &e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_never_overflow() {
        assert_eq!(ratio(1, 3), 33);
        assert_eq!(ratio(2, 3), 67);
        assert_eq!(ratio(3, 3), 100);
    }
}
