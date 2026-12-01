//! Vandaag, the back-office home (F25, ADR 0057): what needs attention, how far the
//! current Bread Drop is, and a quick note for the logboek.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::BakeDay;
use jiff::Timestamp;
use production::journal::{self, Author, Entry, EntryInput};
use production::progress::{self, ProductProgress};
use recipes::margin::Health;
use tower_sessions::Session;

use super::costing;
use super::form::{Errors, Fields};
use super::{
    Flash, Outcome, Rejection, Step, fail, invalid_status, layout, saved, t, t_count, t_with,
};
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
    pub described: String,
}

pub struct DropCard {
    pub heading: String,
    pub today: bool,
    pub rows: Vec<ProgressRow>,
    pub links: Vec<(String, String)>,
}

pub struct NoteView {
    pub text: String,
    pub measured: String,
    pub byline: String,
}

/// What the quick-note form shows: the values as typed and their errors.
#[derive(Default)]
pub struct NoteForm {
    pub note: String,
    pub temp: String,
    pub humidity: String,
    pub errors: Errors,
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
    tiles: Vec<Tile>,
    drop: Option<DropCard>,
    can_note: bool,
    note_action: &'static str,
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
    let whole = target.max(c.baked + c.in_batches).max(1);
    let made_pct = ratio(c.baked, whole).min(100);
    let busy_pct = ratio(c.in_batches, whole).min(100 - made_pct);
    let n = |v: u64| v.to_string();
    ProgressRow {
        name: product.name.clone(),
        made_pct,
        busy_pct,
        summary: t_with(
            state,
            "vandaag-progress-summary",
            &[("made", n(c.baked)), ("target", n(target))],
        ),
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
                ("made", n(c.baked)),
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

fn measured(state: &AppState, entry: &Entry) -> String {
    let temp = entry.kitchen_temp_tenths_c.map(|tenths| {
        t_with(
            state,
            "vandaag-note-temp-value",
            &[("temp", crate::backoffice::decimal(i64::from(tenths), 1))],
        )
    });
    let humidity = entry.humidity_pct.map(|pct| {
        t_with(
            state,
            "vandaag-note-humidity-value",
            &[("humidity", pct.to_string())],
        )
    });
    temp.into_iter()
        .chain(humidity)
        .collect::<Vec<_>>()
        .join(" · ")
}

fn note_view(state: &AppState, entry: &Entry) -> NoteView {
    let author = match &entry.author {
        Author::Staff { name, .. } => name.clone(),
        Author::Removed => t(state, "vandaag-note-removed-author"),
    };
    NoteView {
        text: entry.note.clone(),
        measured: measured(state, entry),
        byline: t_with(
            state,
            "vandaag-note-byline",
            &[
                ("name", author),
                ("time", i18n::Amsterdam::new().time(entry.created_at)),
            ],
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

    let drop_card = match &current {
        Some(day) if can(staff, Permission::ViewOrders) => {
            let products = progress::for_day(&mut conn, day.id)
                .await
                .map_err(|e| fail(state, &e))?;
            let mut links = Vec::new();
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
            tiles,
            drop: drop_card,
            can_note,
            note_action: NOTE_PATH,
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

/// Tenths of a degree from `21`, `21,5` or `21.5`; one decimal at most.
fn parse_tenths(input: &str) -> Option<i32> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (whole, tenths) = match input.split_once([',', '.']) {
        None => (input, 0),
        Some((whole, fraction)) if fraction.len() == 1 && digits(fraction) => {
            (whole, fraction.parse().ok()?)
        }
        Some(_) => return None,
    };
    if !digits(whole) {
        return None;
    }
    whole
        .parse::<i32>()
        .ok()?
        .checked_mul(10)?
        .checked_add(tenths)
}

fn read_note(
    state: &AppState,
    fields: &Fields,
    today: jiff::civil::Date,
) -> Result<EntryInput, NoteForm> {
    let mut form = NoteForm {
        note: fields.raw("note").to_owned(),
        temp: fields.text("temp").to_owned(),
        humidity: fields.text("humidity").to_owned(),
        errors: Errors::default(),
    };
    let temp = match form.temp.as_str() {
        "" => None,
        typed => match parse_tenths(typed) {
            Some(tenths) if tenths <= journal::MAX_KITCHEN_TEMP_TENTHS_C => Some(tenths),
            _ => {
                form.errors
                    .add("temp", t(state, "vandaag-note-temp-invalid"));
                None
            }
        },
    };
    let humidity = match form.humidity.as_str() {
        "" => None,
        typed => match typed.parse::<u8>() {
            Ok(pct) if pct <= journal::MAX_HUMIDITY_PCT => Some(pct),
            _ => {
                form.errors
                    .add("humidity", t(state, "vandaag-note-humidity-invalid"));
                None
            }
        },
    };
    let note = form.note.trim();
    if note.chars().count() > journal::MAX_NOTE_CHARS {
        form.errors.add("note", t(state, "vandaag-note-too-long"));
    } else if note.contains('\0') {
        form.errors.add("note", t(state, "vandaag-note-invalid"));
    } else if note.is_empty() && temp.is_none() && humidity.is_none() && form.errors.is_empty() {
        form.errors.add("note", t(state, "vandaag-note-empty"));
    }
    if !form.errors.is_empty() {
        return Err(form);
    }
    Ok(EntryInput {
        day: today,
        note: note.to_owned(),
        kitchen_temp_tenths_c: temp,
        humidity_pct: humidity,
    })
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
        let input = match read_note(&state, &fields, today) {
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
    fn temperatures_take_one_decimal_with_a_comma_or_a_dot() {
        assert_eq!(parse_tenths("21"), Some(210));
        assert_eq!(parse_tenths("21,5"), Some(215));
        assert_eq!(parse_tenths("21.5"), Some(215));
        assert_eq!(parse_tenths("0"), Some(0));
        for bad in ["", "21,55", "-3", "21,", ",5", "abc", "99999999999"] {
            assert_eq!(parse_tenths(bad), None, "{bad}");
        }
    }

    #[test]
    fn bars_never_overflow() {
        assert_eq!(ratio(1, 3), 33);
        assert_eq!(ratio(2, 3), 67);
        assert_eq!(ratio(3, 3), 100);
    }
}
