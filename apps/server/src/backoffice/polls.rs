//! Bread votes (F9b, ADR 0039): create a poll, see its results and the wishes, and
//! change title, drop, closing time and whether results show on the site. The page saves
//! each setting on its own (ADR 0056); closing a poll now stays an explicit button.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::days;
use catalog::products;
use domain::{BakeDayId, PollId, ProductId};
use jiff::Timestamp;
use jiff::civil::Time;
use notify::polls::{self, Invalid, NewOption, Poll, PollError, PollInput};
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields, local_value, parse_local};
use super::{
    Flash, Outcome, Rejection, SavedRow, Search, SearchBox, Step, fail, invalid_status, is_htmx,
    layout, not_found, path_id, redirect, require, t, t_with,
};
use crate::components::{BarChart, Cell, InlineDelete, Pill, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(list))
        .route("/staff/polls/new", get(new_form).post(create))
        .route("/staff/polls/{id}", get(show))
        .route("/staff/polls/{id}/veld/{field}", post(save_field))
        .route("/staff/polls/{id}/close", post(close))
        .route("/staff/polls/{id}/verwijderen", post(delete))
}

pub const PATH: &str = "/staff/polls";
/// Drops from this many days back can still be picked.
const DAYS_BACK: i64 = 7;
const DAYS_AHEAD: i64 = 366;
/// A new poll closes this many days ahead, at [`CLOSES_AT_HOUR`] in the bakery; its page
/// then focuses the closing time.
const OPEN_DAYS: i64 = 7;
const CLOSES_AT_HOUR: i8 = 20;

fn poll_path(id: PollId) -> String {
    format!("{PATH}/{}", id.get())
}

/// One setting of the poll's page, with its own form and route (ADR 0056). The candidates
/// are not a setting: they are fixed when the poll is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    ClosesAt,
    BakeDay,
    Public,
}

impl Field {
    const ALL: [Self; 4] = [Self::Title, Self::ClosesAt, Self::BakeDay, Self::Public];

    const fn slug(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::ClosesAt => "closes_at",
            Self::BakeDay => "bake_day",
            Self::Public => "public",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Title => "poll-title",
            Self::ClosesAt => "poll-closes",
            Self::BakeDay => "poll-bake-day",
            Self::Public => "poll-public",
        }
    }
}

/// What a valid setting changes on the poll as stored.
enum Change {
    Title(String),
    ClosesAt(Timestamp),
    BakeDay(Option<BakeDayId>),
    Public(bool),
}

impl Change {
    fn apply(self, current: &Poll) -> PollInput {
        let mut input = current.input();
        match self {
            Self::Title(title) => input.title = title,
            Self::ClosesAt(at) => input.closes_at = at,
            Self::BakeDay(day) => input.bake_day = day,
            Self::Public(on) => input.public_results = on,
        }
        input
    }
}

/// The settings of a poll, as stored or as typed.
pub struct SettingsForm {
    pub title: String,
    pub closes_at: String,
    pub bake_day: String,
    pub public: bool,
}

fn title_error(state: &AppState, title: &str, errors: &mut Errors) {
    if title.is_empty() || title.chars().count() > polls::MAX_TITLE_CHARS {
        errors.add("title", t(state, "poll-error-title"));
    }
}

impl SettingsForm {
    fn of(poll: &Poll) -> Self {
        Self {
            title: poll.title.clone(),
            closes_at: local_value(poll.closes_at),
            bake_day: poll
                .bake_day
                .map(|d| d.get().to_string())
                .unwrap_or_default(),
            public: poll.public_results,
        }
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::Title => self.title = fields.text("title").to_owned(),
            Field::ClosesAt => self.closes_at = fields.text("closes_at").to_owned(),
            Field::BakeDay => self.bake_day = fields.text("bake_day").to_owned(),
            Field::Public => self.public = fields.checked("public"),
        }
    }

    /// `field` checked, as the change it makes. A closing time must lie ahead: closing now
    /// is the explicit button, never a side effect of a date typed half-way.
    fn change(&self, field: Field, state: &AppState, days: &[DayChoice]) -> Result<Change, Errors> {
        let mut errors = Errors::default();
        let change = match field {
            Field::Title => {
                title_error(state, &self.title, &mut errors);
                Change::Title(self.title.clone())
            }
            Field::ClosesAt => {
                let now = state.clock.now();
                let at = parse_local(&self.closes_at).filter(|at| *at > now);
                if at.is_none() {
                    errors.add("closes_at", t(state, "poll-error-closes"));
                }
                Change::ClosesAt(at.unwrap_or(now))
            }
            Field::BakeDay => {
                let day = if self.bake_day.is_empty() {
                    None
                } else {
                    let found = days.iter().find(|d| d.value == self.bake_day);
                    if found.is_none() {
                        errors.add("bake_day", t(state, "poll-error-bake-day"));
                    }
                    found.map(|d| d.id)
                };
                Change::BakeDay(day)
            }
            Field::Public => Change::Public(self.public),
        };
        if errors.is_empty() {
            Ok(change)
        } else {
            Err(errors)
        }
    }
}

pub struct DayChoice {
    id: BakeDayId,
    value: String,
    label: String,
}

/// A product that can be a candidate: its checkbox name and label.
pub struct ProductChoice {
    pub field: String,
    pub name: String,
    pub checked: bool,
    id: ProductId,
}

/// What the setting macros in templates/staff/poll_fields.html read.
pub struct FieldsView {
    path: String,
    pub form: SettingsForm,
    pub errors: Errors,
    pub days: Vec<SelectOption>,
    /// The id of the input that gets `autofocus`, or empty.
    pub focus: String,
}

impl FieldsView {
    fn new(id: PollId, form: SettingsForm, errors: Errors, days: &[DayChoice]) -> Self {
        Self {
            path: poll_path(id),
            days: day_options(days, &form.bake_day),
            form,
            errors,
            focus: String::new(),
        }
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

/// The header of the detail page.
pub struct Head {
    pub title: String,
    pub subtitle: String,
    pub chips: Vec<Pill>,
}

#[derive(Template)]
#[template(path = "staff/polls.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    search: SearchBox,
    table: Table,
    saved: SavedRow,
}

#[derive(Template)]
#[template(path = "staff/poll_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    title: String,
    products: Vec<ProductChoice>,
    options: String,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/poll.html")]
struct PollPage<'a> {
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    /// The poll takes votes: its closing time can change and it can be closed now.
    open: bool,
    close_action: String,
    total: i64,
    chart: BarChart,
    wishes: Vec<String>,
    site_link: String,
    delete: InlineDelete,
}

/// One setting after a save: the setting, and on success the header out of band; on a
/// refusal the setting as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/poll_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    saved: Option<Head>,
    toast: String,
    toast_id: String,
    toast_href: String,
}

fn poll_error(state: &AppState, error: &PollError) -> Rejection {
    match error {
        PollError::NotFound => not_found(state).into(),
        other => fail(state, other).into(),
    }
}

fn status_text(state: &AppState, closes_at: Timestamp) -> String {
    let id = if state.clock.now() < closes_at {
        "poll-open"
    } else {
        "poll-closed"
    };
    t(state, id)
}

fn moment(state: &AppState, at: Timestamp) -> String {
    let zone = i18n::Amsterdam::new();
    t_with(
        state,
        "calendar-deadline-at",
        &[
            ("date", state.staff_i18n.short_date(zone.date(at))),
            ("time", zone.time(at)),
        ],
    )
}

fn head(state: &AppState, poll: &Poll) -> Head {
    let public = if poll.public_results {
        "poll-public-yes"
    } else {
        "poll-public-no"
    };
    Head {
        title: poll.title.clone(),
        subtitle: format!(
            "{} · {}",
            t_with(
                state,
                "poll-subtitle-closes",
                &[("moment", moment(state, poll.closes_at))]
            ),
            t(state, public),
        ),
        chips: vec![Pill {
            text: status_text(state, poll.closes_at),
            tone: if poll.is_open(state.clock.now()) {
                "ok"
            } else {
                ""
            },
        }],
    }
}

/// Drops from a week ago to a year ahead, and the drop `current` is tied to.
async fn day_choices(state: &AppState, current: Option<&Poll>) -> Step<Vec<DayChoice>> {
    let today = state.clock.now_in_bakery().date();
    let from = today.saturating_sub(jiff::Span::new().days(DAYS_BACK));
    let to = today.saturating_add(jiff::Span::new().days(DAYS_AHEAD));
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let list = days::list_between(&mut conn, from, to)
        .await
        .map_err(|e| fail(state, &e))?;
    let mut choices: Vec<DayChoice> = list
        .into_iter()
        .map(|d| DayChoice {
            id: d.id,
            value: d.id.get().to_string(),
            label: state.staff_i18n.long_date(d.date),
        })
        .collect();
    if let Some((id, date)) = current.and_then(|p| p.bake_day.zip(p.bake_date))
        && !choices.iter().any(|d| d.id == id)
    {
        choices.insert(
            0,
            DayChoice {
                id,
                value: id.get().to_string(),
                label: state.staff_i18n.long_date(date),
            },
        );
    }
    Ok(choices)
}

fn day_options(days: &[DayChoice], chosen: &str) -> Vec<SelectOption> {
    days.iter()
        .map(|d| SelectOption {
            value: d.value.clone(),
            label: d.label.clone(),
            selected: d.value == chosen,
        })
        .collect()
}

/// `?verwijderd=1` after an inline delete.
#[derive(Debug, Default, Deserialize)]
pub struct ListFlash {
    verwijderd: Option<String>,
}

pub async fn list(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(flash): Query<Flash>,
    Query(deleted): Query<ListFlash>,
    Query(search): Query<Search>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = polls::list(&mut conn).await.map_err(|e| fail(&state, &e))?;
        let table = Table {
            id: "stemmingen".to_owned(),
            caption: t(&state, "polls-caption"),
            head: vec![
                Cell::text(t(&state, "poll-title")),
                Cell::text(t(&state, "poll-closes")),
                Cell::text(t(&state, "poll-status")),
                Cell::number(t(&state, "poll-votes")),
            ],
            rows: all
                .iter()
                .filter(|p| search.matches(&[&p.title]))
                .map(|p| {
                    vec![
                        Cell::link(p.title.clone(), poll_path(p.id)),
                        Cell::text(moment(&state, p.closes_at)),
                        Cell::text(status_text(&state, p.closes_at)),
                        Cell::number(p.votes.to_string()),
                    ]
                })
                .collect(),
        };
        let saved = if deleted.verwijderd.is_some() {
            SavedRow {
                text: t(&state, "poll-deleted"),
                href: String::new(),
            }
        } else {
            flash.row(&state, &table, |id| poll_path(PollId::new(id)))
        };
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &ListPage {
                layout: layout(&state, &session).await?,
                search: search.view(&state, PATH, table.rows.len()),
                table,
                saved,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn product_choices(state: &AppState, fields: Option<&Fields>) -> Step<Vec<ProductChoice>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let active = products::list_active(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    Ok(active
        .into_iter()
        .map(|p| {
            let field = format!("product-{}", p.id.get());
            ProductChoice {
                checked: fields.is_some_and(|f| f.checked(&field)),
                field,
                name: p.name_nl,
                id: p.id,
            }
        })
        .collect())
}

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    title: String,
    products: Vec<ProductChoice>,
    options: String,
    errors: Errors,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &NewPage {
            layout: layout(state, session).await?,
            title,
            products,
            options,
            errors,
        },
    ))
}

pub async fn new_form(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let products = product_choices(&state, None).await?;
        render_new(
            &state,
            &session,
            StatusCode::OK,
            String::new(),
            products,
            String::new(),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn invalid_message(state: &AppState, invalid: Invalid) -> (&'static str, String) {
    match invalid {
        Invalid::Title => ("title", t(state, "poll-error-title")),
        Invalid::ClosesInPast => ("closes_at", t(state, "poll-error-closes")),
        Invalid::TooFewOptions => ("options", t(state, "poll-error-few")),
        Invalid::TooManyOptions => ("options", t(state, "poll-error-many")),
        Invalid::OptionName => ("options", t(state, "poll-error-option")),
        Invalid::DuplicateOption => ("options", t(state, "poll-error-duplicate")),
        Invalid::Reopen => ("closes_at", t(state, "poll-error-reopen")),
    }
}

/// When a new poll closes: [`OPEN_DAYS`] ahead at [`CLOSES_AT_HOUR`] in the bakery.
fn default_closes_at(state: &AppState) -> Step<Timestamp> {
    let day = state
        .clock
        .now_in_bakery()
        .date()
        .saturating_add(jiff::Span::new().days(OPEN_DAYS));
    bakedays::schedule::bakery_timestamp(day, Time::constant(CLOSES_AT_HOUR, 0, 0, 0))
        .map_err(|e| fail(state, &e).into())
}

/// Nieuw: the question and the candidates, which never change after. The poll opens at
/// once and its page focuses the closing time.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let title = fields.text("title").to_owned();
        let products = product_choices(&state, Some(&fields)).await?;
        let options_text = fields.raw("options").to_owned();
        let mut candidates: Vec<NewOption> = products
            .iter()
            .filter(|p| p.checked)
            .map(|p| NewOption {
                product: Some(p.id),
                name: p.name.clone(),
            })
            .collect();
        candidates.extend(
            options_text
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(|line| NewOption {
                    product: None,
                    name: line.to_owned(),
                }),
        );
        let mut errors = Errors::default();
        title_error(&state, &title, &mut errors);
        if errors.is_empty() {
            let input = PollInput {
                title: title.clone(),
                bake_day: None,
                closes_at: default_closes_at(&state)?,
                public_results: false,
            };
            let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
            match polls::create(&mut conn, state.clock.as_ref(), &input, &candidates).await {
                Ok(id) => {
                    return Ok(redirect(&headers, format!("{}?nieuw=1", poll_path(id))));
                }
                Err(PollError::Invalid(invalid)) => {
                    let (field, text) = invalid_message(&state, invalid);
                    errors.add(field, text);
                }
                Err(other) => return Err(fail(&state, &other).into()),
            }
        }
        render_new(
            &state,
            &session,
            invalid_status(&headers),
            title,
            products,
            options_text,
            errors,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn load(state: &AppState, raw: &str) -> Step<Poll> {
    let id = PollId::new(path_id(state, raw)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    polls::get(&mut conn, id)
        .await
        .map_err(|e| poll_error(state, &e))
}

/// `?nieuw=1` after Nieuw, `?verwijderen=1` with the delete question open.
#[derive(Debug, Default, Deserialize)]
pub struct DetailQuery {
    nieuw: Option<String>,
    verwijderen: Option<String>,
}

/// The detail page; `v` holds what the settings show (as stored, or as typed with errors).
async fn render_poll(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    poll: &Poll,
    v: FieldsView,
    query: &DetailQuery,
) -> Outcome {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let tallies = polls::results(&mut conn, poll.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let wishes = polls::wishes(&mut conn, poll.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let voted = polls::has_votes(&mut conn, poll.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let total: i64 = tallies.iter().map(|t| t.votes).sum();
    let chart = BarChart::new(
        "uitslag",
        t(state, "poll-results-caption"),
        tallies
            .into_iter()
            .map(|t| (t.name, t.votes, t.votes.to_string()))
            .collect(),
    );
    let path = poll_path(poll.id);
    Ok(pages::render(
        state,
        status,
        &PollPage {
            layout: layout(state, session).await?,
            head: head(state, poll),
            open: poll.is_open(state.clock.now()),
            close_action: format!("{path}/close"),
            total,
            chart,
            wishes,
            site_link: format!("/stemmen/{}", poll.id.get()),
            delete: InlineDelete {
                label: t(state, "poll-delete"),
                action: format!("{path}/verwijderen"),
                ask_href: format!("{path}?verwijderen=1"),
                cancel_href: path,
                confirming: query.verwijderen.is_some(),
                refused: if voted {
                    vec![t(state, "poll-delete-in-use")]
                } else {
                    Vec::new()
                },
            },
            v,
        },
    ))
}

pub async fn show(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let poll = load(&state, &id).await?;
        let days = day_choices(&state, Some(&poll)).await?;
        let mut v = FieldsView::new(poll.id, SettingsForm::of(&poll), Errors::default(), &days);
        if query.nieuw.is_some() && poll.is_open(state.clock.now()) {
            v.focus = Field::ClosesAt.slug().to_owned();
        }
        render_poll(&state, &session, StatusCode::OK, &poll, v, &query).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// One setting of the poll's page (ADR 0056): checked, then stored on its own. htmx gets
/// the setting back, 200 or 422 with a toast; a plain post goes back to the page, or
/// shows it with the error. Closing now is not a setting: it is the close button.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let before = load(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let days = day_choices(&state, Some(&before)).await?;
        let mut form = SettingsForm::of(&before);
        form.take(field, &fields);
        let outcome = match form.change(field, &state, &days) {
            Err(errors) => Err(errors),
            Ok(change) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                let changed = polls::change(&mut conn, state.clock.as_ref(), before.id, |p| {
                    change.apply(p)
                })
                .await;
                match changed {
                    Ok(saved) => Ok(saved),
                    Err(PollError::Invalid(invalid)) => {
                        let mut errors = Errors::default();
                        let (key, text) = invalid_message(&state, invalid);
                        errors.add(key, text);
                        Err(errors)
                    }
                    Err(other) => return Err(poll_error(&state, &other)),
                }
            }
        };
        match (outcome, is_htmx(&headers)) {
            (Ok(after), false) => Ok(redirect(&headers, poll_path(after.id))),
            (Ok(after), true) => {
                let v =
                    FieldsView::new(after.id, SettingsForm::of(&after), Errors::default(), &days);
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v,
                    saved: Some(head(&state, &after)),
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(errors), true) => {
                let error = errors.get(field.slug()).to_owned();
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: t_with(
                        &state,
                        "toast-not-saved",
                        &[("field", t(&state, field.label())), ("error", error)],
                    ),
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v: FieldsView::new(before.id, form, errors, &days),
                    saved: None,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView::new(before.id, form, errors, &days);
                render_poll(
                    &state,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &before,
                    v,
                    &DetailQuery::default(),
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The close button: the poll stops taking votes now and never opens again.
pub async fn close(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let id = PollId::new(path_id(&state, &id)?);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        polls::close(&mut conn, state.clock.as_ref(), id)
            .await
            .map_err(|e| poll_error(&state, &e))?;
        Ok(redirect(&headers, poll_path(id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Ja" of the inline delete: only a poll nobody voted in; otherwise the page with the
/// reason (409).
pub async fn delete(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Polls)?;
        let poll = load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let deleted = polls::delete(&mut conn, poll.id).await;
        drop(conn);
        match deleted {
            Ok(()) => Ok(redirect(&headers, format!("{PATH}?verwijderd=1"))),
            Err(PollError::InUse) => {
                let days = day_choices(&state, Some(&poll)).await?;
                let v = FieldsView::new(poll.id, SettingsForm::of(&poll), Errors::default(), &days);
                render_poll(
                    &state,
                    &session,
                    StatusCode::CONFLICT,
                    &poll,
                    v,
                    &DetailQuery::default(),
                )
                .await
            }
            Err(other) => Err(poll_error(&state, &other)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
