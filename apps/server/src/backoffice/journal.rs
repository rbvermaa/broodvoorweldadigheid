//! The logboek (F26, ADR 0058): days grouped by month, and one day's activity and notes.
//! The pages follow choc-collab's Log pages (MIT); only the layout idea is taken.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use jiff::ToSpan;
use jiff::civil::Date;
use production::journal::{
    self, Author, Entry, EntryInput, Event, Kind, Line, Pieces, SignInMethod, Subject, SwappedPart,
};
use production::record::Rating;
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields};
use super::{
    Flash, Outcome, Rejection, Step, fail, invalid_status, layout, not_found, require, saved, t,
    t_count, t_with,
};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub const PATH: &str = "/staff/logboek";
const DAY_ROUTE: &str = "/staff/logboek/{day}";
const EDIT_ROUTE: &str = "/staff/logboek/notities/{id}";
const MONTHS_PER_PAGE: usize = 3;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(list))
        .route(DAY_ROUTE, get(day_page).post(add_note))
        .route(EDIT_ROUTE, post(edit_note))
}

/// The day page of `day`.
pub fn day_path(day: Date) -> String {
    format!("{PATH}/{day}")
}

fn edit_path(entry: &Entry) -> String {
    format!("{PATH}/notities/{}", entry.id.get())
}

/// What a note form shows: the values as typed and their errors.
#[derive(Default)]
pub struct NoteForm {
    pub note: String,
    pub temp: String,
    pub humidity: String,
    pub errors: Errors,
}

impl NoteForm {
    fn of(entry: &Entry) -> Self {
        Self {
            note: entry.note.clone(),
            temp: entry
                .kitchen_temp_tenths_c
                .map(|tenths| crate::backoffice::decimal(i64::from(tenths), 1))
                .unwrap_or_default(),
            humidity: entry
                .humidity_pct
                .map(|p| p.to_string())
                .unwrap_or_default(),
            errors: Errors::default(),
        }
    }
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

/// The note for `day` as posted; `today` is the bakery's date.
pub fn read_note(
    state: &AppState,
    fields: &Fields,
    day: Date,
    today: Date,
) -> Result<EntryInput, NoteForm> {
    let mut form = NoteForm {
        note: fields.raw("note").to_owned(),
        temp: fields.text("temp").to_owned(),
        humidity: fields.text("humidity").to_owned(),
        errors: Errors::default(),
    };
    if day > today {
        form.errors.add("day", t(state, "logboek-future-refused"));
    }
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
        day,
        note: note.to_owned(),
        kitchen_temp_tenths_c: temp,
        humidity_pct: humidity,
    })
}

/// `21.5 °C · 68%`, or what of it was measured.
pub fn measured(state: &AppState, temp_tenths: Option<i32>, humidity: Option<u8>) -> String {
    let temp = temp_tenths.map(|tenths| {
        t_with(
            state,
            "vandaag-note-temp-value",
            &[("temp", crate::backoffice::decimal(i64::from(tenths), 1))],
        )
    });
    let humidity = humidity.map(|pct| {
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

pub fn author(state: &AppState, entry: &Entry) -> String {
    staff_name(state, &entry.author)
}

fn staff_name(state: &AppState, author: &Author) -> String {
    match author {
        Author::Staff { name, .. } if name.is_empty() => t(state, "logboek-unnamed-staff"),
        Author::Staff { name, .. } => name.clone(),
        Author::Removed => t(state, "vandaag-note-removed-author"),
    }
}

fn first_line(note: &str) -> &str {
    note.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// `2 gebeurtenissen · 1 notitie`, leaving out what is zero.
fn counts(state: &AppState, events: u32, notes: u32) -> String {
    [(events, "logboek-day-events"), (notes, "logboek-day-notes")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, id)| t_count(state, id, n))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A day as `YYYY-MM-DD`, within years the journal can compute day boundaries for.
fn parse_day(state: &AppState, raw: &str) -> Step<Date> {
    match raw.parse::<Date>() {
        Ok(day) if day.to_string() == raw && (1900..=9000).contains(&day.year()) => Ok(day),
        _ => Err(not_found(state).into()),
    }
}

pub struct DayRow {
    pub href: String,
    pub date: String,
    pub counts: String,
    pub first_line: String,
    pub measured: String,
}

pub struct MonthView {
    pub heading: String,
    pub days: Vec<DayRow>,
}

#[derive(Template)]
#[template(path = "staff/journal.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    today_href: String,
    months: Vec<MonthView>,
    older: Option<String>,
    paged: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    voor: Option<String>,
}

async fn list(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(query): Query<ListQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let before = query
            .voor
            .as_deref()
            .filter(|raw| !raw.is_empty())
            .map(|raw| parse_day(&state, raw))
            .transpose()?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let page = journal::months(&mut conn, state.clock.as_ref(), before, MONTHS_PER_PAGE)
            .await
            .map_err(|e| fail(&state, &e))?;
        let entries = match (page.months.last(), page.months.first()) {
            (Some(oldest), Some(newest)) => {
                let end = newest
                    .month
                    .checked_add(1.month())
                    .map_err(|e| fail(&state, &e))?;
                journal::entries_between(&mut conn, oldest.month, end)
                    .await
                    .map_err(|e| fail(&state, &e))?
            }
            _ => Vec::new(),
        };
        drop(conn);
        let months = page
            .months
            .iter()
            .map(|month| MonthView {
                heading: t_with(
                    &state,
                    "logboek-month",
                    &[
                        (
                            "month",
                            t_count(
                                &state,
                                "month",
                                u32::from(month.month.month().unsigned_abs()),
                            ),
                        ),
                        ("year", month.month.year().to_string()),
                    ],
                ),
                days: month
                    .days
                    .iter()
                    .map(|summary| {
                        let of_day: Vec<&Entry> =
                            entries.iter().filter(|e| e.day == summary.day).collect();
                        DayRow {
                            href: day_path(summary.day),
                            date: state.staff_i18n.short_date(summary.day),
                            counts: counts(&state, summary.events, summary.entries),
                            first_line: of_day
                                .iter()
                                .map(|e| first_line(&e.note))
                                .find(|l| !l.is_empty())
                                .unwrap_or("")
                                .to_owned(),
                            measured: measured(
                                &state,
                                of_day.iter().rev().find_map(|e| e.kitchen_temp_tenths_c),
                                of_day.iter().rev().find_map(|e| e.humidity_pct),
                            ),
                        }
                    })
                    .collect(),
            })
            .collect();
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &ListPage {
                layout: layout(&state, &session).await?,
                today_href: day_path(state.clock.now_in_bakery().date()),
                months,
                older: page.older.map(|older| format!("{PATH}?voor={older}")),
                paged: before.is_some(),
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub struct NoteRow {
    pub text: String,
    pub measured: String,
    pub author: String,
    pub edited: bool,
    /// The link that opens this note's form; empty when it is not yours.
    pub edit_href: String,
    pub edit_label: String,
    /// The form, when this note is being edited.
    pub form: Option<NoteForm>,
    pub action: String,
}

pub struct LineRow {
    pub id: String,
    pub time: String,
    pub icon: &'static str,
    pub text: String,
    pub href: String,
    pub scheduled: bool,
    /// A job made the change, not a person.
    pub automatic: bool,
    pub note: Option<NoteRow>,
}

#[derive(Template)]
#[template(path = "staff/journal_day.html")]
struct DayPage<'a> {
    layout: Layout<'a>,
    date: String,
    relative: String,
    summary: String,
    lines: Vec<LineRow>,
    previous: String,
    next: String,
    today_href: String,
    can_write: bool,
    editing: bool,
    action: String,
    form: NoteForm,
    saved: bool,
}

const fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::DropOpened => "lock-open",
        Kind::DropClosed => "lock",
        Kind::DropCancelled => "calendar-x",
        Kind::DropDone => "calendar-check",
        Kind::BatchStarted => "clipboard-list",
        Kind::BatchMixed => "cooking-pot",
        Kind::BatchBaked => "flame",
        Kind::BatchRecorded => "notebook-text",
        Kind::BatchLabelApproved => "shield-check",
        Kind::RecipeVersionFrozen => "file-lock",
        Kind::RecipeVersionFromBatch => "git-branch-plus",
        Kind::RecipeVersionInUse => "file-check",
        Kind::RecipeImported => "camera",
        Kind::RecipeLineSwapped => "replace",
        Kind::IngredientPriceAdded => "euro",
        Kind::ProductApproved => "badge-check",
        Kind::KitchenMayContainApproved => "list-checks",
        Kind::StaffSignedIn => "log-in",
    }
}

/// `12 Desem wit, 4 Spelt`: planned pieces, or after baking the actual ones and the waste.
fn pieces(state: &AppState, pieces: &[Pieces], baked: bool) -> String {
    pieces
        .iter()
        .map(|p| {
            let n = if baked {
                p.actual.unwrap_or(p.planned)
            } else {
                p.planned
            };
            let mut args = vec![("n", n.to_string()), ("product", p.product.clone())];
            match p.waste.filter(|w| baked && *w > 0) {
                Some(waste) => {
                    args.push(("waste", waste.to_string()));
                    t_with(state, "logboek-pieces-waste", &args)
                }
                None => t_with(state, "logboek-pieces", &args),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

const fn message(kind: Kind) -> &'static str {
    match kind {
        Kind::DropOpened => "logboek-event-drop-opened",
        Kind::DropClosed => "logboek-event-drop-closed",
        Kind::DropCancelled => "logboek-event-drop-cancelled",
        Kind::DropDone => "logboek-event-drop-done",
        Kind::BatchStarted => "logboek-event-batch-started",
        Kind::BatchMixed => "logboek-event-batch-mixed",
        Kind::BatchBaked => "logboek-event-batch-baked",
        Kind::BatchRecorded => "logboek-event-batch-recorded",
        Kind::BatchLabelApproved => "logboek-event-batch-label-approved",
        Kind::RecipeVersionFrozen => "logboek-event-recipe-version-frozen",
        Kind::RecipeVersionFromBatch => "logboek-event-recipe-version-from-batch",
        Kind::RecipeVersionInUse => "logboek-event-recipe-version-in-use",
        Kind::RecipeImported => "logboek-event-recipe-imported",
        Kind::RecipeLineSwapped => "logboek-event-recipe-line-swapped",
        Kind::IngredientPriceAdded => "logboek-event-ingredient-price-added",
        Kind::ProductApproved => "logboek-event-product-approved",
        Kind::KitchenMayContainApproved => "logboek-event-kitchen-may-contain-approved",
        Kind::StaffSignedIn => "logboek-event-staff-signed-in",
    }
}

/// Prices show only to roles with `Costing`; others see that a price changed.
fn event_text(state: &AppState, event: &Event, sees_costs: bool) -> String {
    let args: Vec<(&str, String)> = match &event.subject {
        Subject::Drop { date, .. } => vec![("date", state.staff_i18n.short_date(*date))],
        Subject::Batch {
            code,
            recipe,
            pieces: made,
            ..
        } => vec![
            ("code", code.to_string()),
            ("recipe", recipe.clone()),
            (
                "pieces",
                pieces(state, made, event.kind == Kind::BatchBaked),
            ),
        ],
        Subject::BatchRecord {
            code,
            recipe,
            rating,
            next_time,
            ..
        } => vec![
            ("code", code.to_string()),
            ("recipe", recipe.clone()),
            ("detail", record_detail(state, *rating, next_time)),
        ],
        Subject::RecipeVersion {
            recipe,
            version,
            from_batch,
            ..
        } => vec![
            ("recipe", recipe.clone()),
            ("version", version.to_string()),
            (
                "code",
                from_batch
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ),
        ],
        Subject::IngredientPrice {
            ingredient,
            valid_from,
            ..
        } if !sees_costs => {
            return t_with(
                state,
                "logboek-event-ingredient-price-changed",
                &[
                    ("ingredient", ingredient.clone()),
                    ("date", state.staff_i18n.short_date(*valid_from)),
                ],
            );
        }
        Subject::IngredientPrice {
            ingredient,
            price,
            valid_from,
            ..
        } => vec![
            ("ingredient", ingredient.clone()),
            ("price", super::costing::as_entered(state, *price)),
            ("date", state.staff_i18n.short_date(*valid_from)),
        ],
        Subject::Product { product, .. } => vec![("product", product.clone())],
        Subject::KitchenMayContain => Vec::new(),
        Subject::LineSwap {
            recipe,
            version,
            from,
            to,
            ..
        } => vec![
            ("recipe", recipe.clone()),
            ("version", version.to_string()),
            ("from", swapped_part(state, from)),
            ("to", swapped_part(state, to)),
        ],
        Subject::SignIn { staff, method } => vec![
            ("staff", staff_name(state, staff)),
            (
                "method",
                match method {
                    SignInMethod::EmailLink => "email-link",
                    SignInMethod::Passkey => "passkey",
                }
                .to_owned(),
            ),
        ],
    };
    t_with(state, message(event.kind), &args)
}

/// `turned out good; next time: shorter bulk`, or what of it was recorded.
fn record_detail(state: &AppState, rating: Option<Rating>, next_time: &str) -> String {
    let rating = rating.map(|r| {
        t_with(
            state,
            "logboek-record-result",
            &[("result", r.code().to_owned())],
        )
    });
    let next = (!next_time.is_empty()).then(|| {
        t_with(
            state,
            "logboek-record-next-time",
            &[("text", next_time.to_owned())],
        )
    });
    rating
        .into_iter()
        .chain(next)
        .collect::<Vec<_>>()
        .join("; ")
}

/// `Roggebloem`, or `Desem version 2` for a sub-recipe.
fn swapped_part(state: &AppState, part: &SwappedPart) -> String {
    match part.version {
        Some(version) => t_with(
            state,
            "logboek-swapped-sub",
            &[
                ("name", part.name.clone()),
                ("version", version.to_string()),
            ],
        ),
        None => part.name.clone(),
    }
}

fn line_row(
    state: &AppState,
    staff: &Staff,
    line: &Line,
    index: usize,
    editing: Option<(i64, &mut Option<NoteForm>)>,
) -> LineRow {
    let local = i18n::Amsterdam::new();
    match line {
        Line::Event(event) => LineRow {
            id: format!("regel-{index}"),
            time: local.time(event.at),
            icon: icon(event.kind),
            text: event_text(state, event, staff.0.role.can(Permission::Costing)),
            href: event.link.clone(),
            scheduled: event.scheduled,
            automatic: matches!(
                event.subject,
                Subject::Drop {
                    automatic: true,
                    ..
                }
            ),
            note: None,
        },
        Line::Entry(entry) => {
            let mine = entry.written_by(staff.0.id);
            let form = match editing {
                Some((id, form)) if mine && id == entry.id.get() => {
                    Some(form.take().unwrap_or_else(|| NoteForm::of(entry)))
                }
                _ => None,
            };
            LineRow {
                id: format!("notitie-{}", entry.id.get()),
                time: local.time(entry.created_at),
                icon: "pencil",
                text: t(state, "logboek-note-kind"),
                href: String::new(),
                scheduled: false,
                automatic: false,
                note: Some(NoteRow {
                    text: entry.note.clone(),
                    measured: measured(state, entry.kitchen_temp_tenths_c, entry.humidity_pct),
                    author: author(state, entry),
                    edited: entry.updated_at.is_some(),
                    edit_href: if mine {
                        format!(
                            "{}?bewerk={}#notitie-{}",
                            day_path(entry.day),
                            entry.id.get(),
                            entry.id.get()
                        )
                    } else {
                        String::new()
                    },
                    edit_label: t_with(
                        state,
                        "logboek-note-edit-label",
                        &[("time", local.time(entry.created_at))],
                    ),
                    form,
                    action: edit_path(entry),
                }),
            }
        }
    }
}

/// What the day page shows besides the lines: the add form, or one note being edited.
enum Mode {
    Add(NoteForm),
    Edit(i64, Option<NoteForm>),
}

async fn render_day(
    state: &AppState,
    session: &Session,
    staff: &Staff,
    status: StatusCode,
    day: Date,
    mode: Mode,
    saved: bool,
) -> Outcome {
    let today = state.clock.now_in_bakery().date();
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let journal_day = journal::day(&mut conn, state.clock.as_ref(), day)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let (mut edit_form, editing_id, form) = match mode {
        Mode::Add(form) => (None, None, form),
        Mode::Edit(id, form) => (form, Some(id), NoteForm::default()),
    };
    let lines: Vec<LineRow> = journal_day
        .lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            line_row(
                state,
                staff,
                line,
                index,
                editing_id.map(|id| (id, &mut edit_form)),
            )
        })
        .collect();
    let editing = lines
        .iter()
        .any(|l| l.note.as_ref().is_some_and(|n| n.form.is_some()));
    let notes = journal_day
        .lines
        .iter()
        .filter(|l| matches!(l, Line::Entry(_)))
        .count();
    let events = journal_day.lines.len() - notes;
    let summary = if day > today {
        t(state, "logboek-day-future")
    } else if journal_day.lines.is_empty() {
        t(state, "logboek-day-quiet")
    } else {
        counts(
            state,
            u32::try_from(events).unwrap_or(u32::MAX),
            u32::try_from(notes).unwrap_or(u32::MAX),
        )
    };
    let relative = if day == today {
        t(state, "logboek-today")
    } else if today.yesterday().is_ok_and(|y| y == day) {
        t(state, "logboek-yesterday")
    } else {
        String::new()
    };
    Ok(pages::render(
        state,
        status,
        &DayPage {
            layout: layout(state, session).await?,
            date: state.staff_i18n.long_date(day),
            relative,
            summary,
            lines,
            previous: day.yesterday().map(day_path).unwrap_or_default(),
            next: if day < today {
                day.tomorrow().map(day_path).unwrap_or_default()
            } else {
                String::new()
            },
            today_href: if day == today {
                String::new()
            } else {
                day_path(today)
            },
            can_write: day <= today,
            editing,
            action: day_path(day),
            form,
            saved,
        },
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct DayQuery {
    #[serde(flatten)]
    flash: Flash,
    bewerk: Option<String>,
}

async fn day_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(raw): Path<String>,
    Query(query): Query<DayQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = parse_day(&state, &raw)?;
        let mode = match query.bewerk.as_deref().and_then(|id| id.parse().ok()) {
            Some(id) => Mode::Edit(id, None),
            None => Mode::Add(NoteForm::default()),
        };
        render_day(
            &state,
            &session,
            &staff,
            StatusCode::OK,
            day,
            mode,
            query.flash.saved(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn add_note(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = parse_day(&state, &raw)?;
        let today = state.clock.now_in_bakery().date();
        let input = match read_note(&state, &fields, day, today) {
            Ok(input) => input,
            Err(form) => {
                return render_day(
                    &state,
                    &session,
                    &staff,
                    invalid_status(&headers),
                    day,
                    Mode::Add(form),
                    false,
                )
                .await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        journal::add(&mut conn, state.clock.as_ref(), staff.0.id, &input)
            .await
            .map_err(|e| fail(&state, &e))?;
        Ok(saved(&headers, &day_path(day)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn forbidden(state: &AppState) -> Rejection {
    pages::error_with(
        state,
        StatusCode::FORBIDDEN,
        "staff-forbidden-title",
        "staff-forbidden-text",
    )
    .into()
}

async fn edit_note(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let id = domain::JournalEntryId::new(super::path_id(&state, &raw)?);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let entry = match journal::get(&mut conn, id).await {
            Ok(entry) => entry,
            Err(production::Error::NotFound) => return Err(not_found(&state).into()),
            Err(e) => return Err(fail(&state, &e).into()),
        };
        if !entry.written_by(staff.0.id) {
            return Err(forbidden(&state));
        }
        let today = state.clock.now_in_bakery().date();
        let input = match read_note(&state, &fields, entry.day, today) {
            Ok(input) => input,
            Err(form) => {
                drop(conn);
                return render_day(
                    &state,
                    &session,
                    &staff,
                    invalid_status(&headers),
                    entry.day,
                    Mode::Edit(id.get(), Some(form)),
                    false,
                )
                .await;
            }
        };
        match journal::edit(&mut conn, state.clock.as_ref(), staff.0.id, id, &input).await {
            Ok(_) => Ok(super::redirect(
                &headers,
                format!("{}?opgeslagen=1#notitie-{}", day_path(entry.day), id.get()),
            )),
            Err(production::Error::NotYours) => Err(forbidden(&state)),
            Err(production::Error::NotFound) => Err(not_found(&state).into()),
            Err(e) => Err(fail(&state, &e).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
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
    fn every_kind_has_a_text_and_an_icon() {
        let english = i18n::Translator::english().expect("English texts");
        for kind in [
            Kind::DropOpened,
            Kind::DropClosed,
            Kind::DropCancelled,
            Kind::DropDone,
            Kind::BatchStarted,
            Kind::BatchMixed,
            Kind::BatchBaked,
            Kind::BatchRecorded,
            Kind::BatchLabelApproved,
            Kind::RecipeVersionFrozen,
            Kind::RecipeVersionFromBatch,
            Kind::RecipeVersionInUse,
            Kind::IngredientPriceAdded,
            Kind::ProductApproved,
            Kind::KitchenMayContainApproved,
        ] {
            assert_eq!(message(kind), format!("logboek-event-{}", kind.code()));
            assert!(
                english.message_ids().iter().any(|id| id == message(kind)),
                "{kind:?}"
            );
            assert!(crate::icons::Icon::named(icon(kind)).is_ok(), "{kind:?}");
        }
    }

    #[test]
    fn the_first_line_skips_blank_lines() {
        assert_eq!(first_line("\n  Deeg te nat\nmeer bloem"), "Deeg te nat");
        assert_eq!(first_line(""), "");
    }
}
