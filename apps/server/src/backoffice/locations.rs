//! Pickup locations and their default pickup windows (F4a). The location's page saves each
//! field on its own (ADR 0056); a pickup window keeps its own form.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::pickup::{
    self, PickupLocation, PickupLocationInput, PickupWindow, PickupWindowInput,
};
use domain::{PickupLocationId, PickupWindowId};
use jiff::civil::Weekday;
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields, parse_time, time_value};
use super::{
    Flash, Outcome, Rejection, RowChange, SavedRow, Search, SearchBox, Step, fail, invalid_status,
    is_htmx, layout, not_found, path_id, redirect, require, saved_to_list, t, t_count, t_with,
};
use crate::components::{Cell, InlineDelete, Pill, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(LIST, get(list))
        .route("/staff/locations/new", get(new_form).post(create))
        .route("/staff/locations/{id}", get(detail))
        .route("/staff/locations/{id}/veld/{field}", post(save_field))
        .route("/staff/locations/{id}/verwijderen", post(delete))
        .route(
            "/staff/locations/{id}/windows/new",
            get(new_window_form).post(create_window),
        )
        .route("/staff/locations/windows/check", post(check_window))
        .route(
            "/staff/locations/{id}/windows/{window}",
            get(edit_window_form).post(update_window),
        )
}

const LIST: &str = "/staff/locations";
const CHECK_WINDOW: &str = "/staff/locations/windows/check";
const MAX_DAYS_BEFORE: i16 = 28;

/// One field of the location's page, with its own form and route (ADR 0056).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Address,
    Notes,
}

impl Field {
    const ALL: [Self; 3] = [Self::Name, Self::Address, Self::Notes];

    const fn slug(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Address => "address",
            Self::Notes => "notes",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "location-name",
            Self::Address => "location-address",
            Self::Notes => "location-notes",
        }
    }
}

/// What the location's fields show, as stored or as typed.
pub struct LocationForm {
    pub name: String,
    pub address: String,
    pub notes: String,
}

impl LocationForm {
    fn empty() -> Self {
        Self {
            name: String::new(),
            address: String::new(),
            notes: String::new(),
        }
    }

    fn of(location: &PickupLocation) -> Self {
        Self {
            name: location.name.clone(),
            address: location.address.clone(),
            notes: location.notes.clone(),
        }
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::Name => self.name = fields.text("name").to_owned(),
            Field::Address => self.address = fields.raw("address").to_owned(),
            Field::Notes => self.notes = fields.raw("notes").to_owned(),
        }
    }

    fn check(&self, field: Field, state: &AppState, errors: &mut Errors) {
        match field {
            Field::Name if self.name.is_empty() => {
                errors.add("name", t(state, "location-error-name"));
            }
            Field::Address if self.address.trim().is_empty() => {
                errors.add("address", t(state, "location-error-address"));
            }
            _ => {}
        }
    }

    /// Puts the checked `field` into `input`, the location as stored.
    fn apply(&self, field: Field, input: &mut PickupLocationInput) {
        match field {
            Field::Name => input.name.clone_from(&self.name),
            Field::Address => self.address.trim().clone_into(&mut input.address),
            Field::Notes => self.notes.trim().clone_into(&mut input.notes),
        }
    }

    /// Nieuw: the name and the address, which the store needs.
    fn validate_new(&self, state: &AppState) -> Result<PickupLocationInput, Errors> {
        let mut errors = Errors::default();
        self.check(Field::Name, state, &mut errors);
        self.check(Field::Address, state, &mut errors);
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(PickupLocationInput {
            name: self.name.clone(),
            address: self.address.trim().to_owned(),
            notes: String::new(),
        })
    }
}

/// What the field macros in templates/staff/location_fields.html read.
pub struct FieldsView {
    path: String,
    pub form: LocationForm,
    pub errors: Errors,
    /// The id of the input that gets `autofocus`, or empty.
    pub focus: String,
}

impl FieldsView {
    fn new(id: PickupLocationId, form: LocationForm, errors: Errors) -> Self {
        Self {
            path: location_path(id),
            form,
            errors,
            focus: String::new(),
        }
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

/// The header of the location's page.
pub struct Head {
    pub title: String,
    pub subtitle: String,
    pub chips: Vec<Pill>,
}

pub struct WindowForm {
    pub weekday: String,
    pub starts: String,
    pub ends: String,
    pub days_before: String,
    pub deadline_time: String,
    pub active: bool,
}

impl WindowForm {
    fn empty() -> Self {
        Self {
            weekday: "6".to_owned(),
            starts: "11:00".to_owned(),
            ends: "12:00".to_owned(),
            days_before: "2".to_owned(),
            deadline_time: "20:00".to_owned(),
            active: true,
        }
    }

    fn of(window: &PickupWindow) -> Self {
        Self {
            weekday: window.weekday.to_monday_one_offset().to_string(),
            starts: time_value(window.starts),
            ends: time_value(window.ends),
            days_before: window.default_deadline_days_before.to_string(),
            deadline_time: time_value(window.default_deadline_time),
            active: window.active,
        }
    }

    fn posted(fields: &Fields) -> Self {
        Self {
            weekday: fields.text("weekday").to_owned(),
            starts: fields.text("starts").to_owned(),
            ends: fields.text("ends").to_owned(),
            days_before: fields.text("days_before").to_owned(),
            deadline_time: fields.text("deadline_time").to_owned(),
            active: fields.checked("active"),
        }
    }

    fn weekday_options(&self, state: &AppState) -> Vec<SelectOption> {
        (1..=7)
            .map(|n: i8| SelectOption {
                value: n.to_string(),
                label: weekday_name(state, n),
                selected: self.weekday == n.to_string(),
            })
            .collect()
    }

    fn validate(&self, state: &AppState) -> Result<PickupWindowInput, Errors> {
        let mut errors = Errors::default();
        let weekday = self
            .weekday
            .parse::<i8>()
            .ok()
            .and_then(|n| Weekday::from_monday_one_offset(n).ok());
        if weekday.is_none() {
            errors.add("weekday", t(state, "window-error-weekday"));
        }
        let mut time = |field: &str, value: &str| {
            let parsed = parse_time(value);
            if parsed.is_none() {
                errors.add(field, t(state, "form-error-time"));
            }
            parsed
        };
        let starts = time("starts", &self.starts);
        let ends = time("ends", &self.ends);
        let deadline_time = time("deadline_time", &self.deadline_time);
        if let (Some(starts), Some(ends)) = (starts, ends)
            && starts >= ends
        {
            errors.add("ends", t(state, "window-error-order"));
        }
        let days_before = self
            .days_before
            .parse::<i16>()
            .ok()
            .filter(|days| (0..=MAX_DAYS_BEFORE).contains(days));
        if days_before.is_none() {
            errors.add("days_before", t(state, "window-error-days"));
        }
        match (weekday, starts, ends, days_before, deadline_time) {
            (Some(weekday), Some(starts), Some(ends), Some(days), Some(at))
                if errors.is_empty() =>
            {
                Ok(PickupWindowInput {
                    weekday,
                    starts,
                    ends,
                    default_deadline_days_before: days,
                    default_deadline_time: at,
                    active: self.active,
                })
            }
            _ => Err(errors),
        }
    }
}

fn weekday_name(state: &AppState, n: i8) -> String {
    t_count(state, "weekday", u32::from(n.unsigned_abs()))
}

#[derive(Template)]
#[template(path = "staff/locations.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    search: SearchBox,
    table: Table,
    saved: SavedRow,
}

#[derive(Template)]
#[template(path = "staff/location_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    form: LocationForm,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/location.html")]
struct DetailPage<'a> {
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    windows: Table,
    new_window: String,
    saved: SavedRow,
    delete: InlineDelete,
}

/// One field after a save: the field, and on success the header out of band; on a refusal
/// the field as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/location_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    head: Option<Head>,
    toast: String,
    toast_id: String,
    toast_href: String,
}

#[derive(Template)]
#[template(path = "staff/window.html")]
struct WindowPage<'a> {
    layout: Layout<'a>,
    heading: String,
    action: String,
    back: String,
    check: &'static str,
    form: WindowForm,
    weekdays: Vec<SelectOption>,
    errors: Errors,
    saved: bool,
}

fn location_path(id: PickupLocationId) -> String {
    format!("/staff/locations/{}", id.get())
}

fn window_path(location: PickupLocationId, window: i64) -> String {
    format!("{}/windows/{window}", location_path(location))
}

fn bakedays_error(state: &AppState, error: &bakedays::Error) -> Response {
    match error {
        bakedays::Error::NotFound => not_found(state),
        other => fail(state, other),
    }
}

async fn load(state: &AppState, raw_id: &str) -> Step<PickupLocation> {
    let id = PickupLocationId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    pickup::get_location(&mut conn, id)
        .await
        .map_err(|e| bakedays_error(state, &e).into())
}

async fn load_window(
    state: &AppState,
    location: &PickupLocation,
    raw_id: &str,
) -> Step<PickupWindow> {
    let id = PickupWindowId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    pickup::list_windows(&mut conn, location.id)
        .await
        .map_err(|e| fail(state, &e))?
        .into_iter()
        .find(|w| w.id == id)
        .ok_or_else(|| not_found(state).into())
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
        require(&state, &staff, Permission::ManageBakeDays)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = pickup::list_locations(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let table = Table {
            id: "locaties".to_owned(),
            caption: t(&state, "locations-caption"),
            head: vec![
                Cell::text(t(&state, "location-name")),
                Cell::text(t(&state, "location-address")),
            ],
            rows: all
                .iter()
                .filter(|l| search.matches(&[&l.name, &l.address]))
                .map(|l| {
                    vec![
                        Cell::link(l.name.clone(), location_path(l.id)),
                        Cell::text(l.address.clone()),
                    ]
                })
                .collect(),
        };
        let saved = if deleted.verwijderd.is_some() {
            SavedRow {
                text: t(&state, "location-deleted"),
                href: String::new(),
            }
        } else {
            flash.row(&state, &table, |id| {
                location_path(PickupLocationId::new(id))
            })
        };
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &ListPage {
                layout: layout(&state, &session).await?,
                search: search.view(&state, LIST, table.rows.len()),
                table,
                saved,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
fn window_table(state: &AppState, location: &PickupLocation, windows: &[PickupWindow]) -> Table {
    Table {
        id: "ophaalvensters".to_owned(),
        caption: t(state, "windows-caption"),
        head: vec![
            Cell::text(t(state, "window-weekday")),
            Cell::text(t(state, "window-time")),
            Cell::text(t(state, "window-deadline")),
            Cell::text(t(state, "product-active")),
        ],
        rows: windows
            .iter()
            .map(|w| {
                let day = weekday_name(state, w.weekday.to_monday_one_offset());
                let range = i18n::time_range(w.starts, w.ends).unwrap_or_default();
                vec![
                    Cell::link(day, window_path(location.id, w.id.get())),
                    Cell::text(range),
                    Cell::text(t_with(
                        state,
                        "window-deadline-rule",
                        &[
                            ("days", w.default_deadline_days_before.to_string()),
                            ("time", time_value(w.default_deadline_time)),
                        ],
                    )),
                    Cell::text(t(state, if w.active { "form-yes" } else { "form-no" })),
                ]
            })
            .collect(),
    }
}

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    form: LocationForm,
    errors: Errors,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &NewPage {
            layout: layout(state, session).await?,
            form,
            errors,
        },
    ))
}

pub async fn new_form(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        render_new(
            &state,
            &session,
            StatusCode::OK,
            LocationForm::empty(),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Nieuw: creates the location and opens its page, which focuses the notes.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let mut form = LocationForm::empty();
        form.take(Field::Name, &fields);
        form.take(Field::Address, &fields);
        let input = match form.validate_new(&state) {
            Ok(input) => input,
            Err(errors) => {
                return render_new(&state, &session, invalid_status(&headers), form, errors).await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let location = pickup::create_location(&mut conn, &input)
            .await
            .map_err(|e| fail(&state, &e))?;
        Ok(redirect(
            &headers,
            format!("{}?nieuw=1", location_path(location.id)),
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn head(location: &PickupLocation) -> Head {
    Head {
        title: location.name.clone(),
        subtitle: location
            .address
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        chips: Vec::new(),
    }
}

/// `?nieuw=1` after Nieuw, `?verwijderen=1` with the delete question open.
#[derive(Debug, Default, Deserialize)]
pub struct DetailQuery {
    nieuw: Option<String>,
    verwijderen: Option<String>,
}

async fn render_detail(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    location: &PickupLocation,
    v: FieldsView,
    (flash, query): (&Flash, &DetailQuery),
) -> Outcome {
    let path = location_path(location.id);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let windows = pickup::list_windows(&mut conn, location.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let used = pickup::location_in_use(&mut conn, location.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let windows = window_table(state, location, &windows);
    let saved = flash.row(state, &windows, |id| window_path(location.id, id));
    Ok(pages::render(
        state,
        status,
        &DetailPage {
            layout: layout(state, session).await?,
            head: head(location),
            v,
            windows,
            new_window: format!("{path}/windows/new"),
            saved,
            delete: InlineDelete {
                label: t(state, "location-delete"),
                action: format!("{path}/verwijderen"),
                ask_href: format!("{path}?verwijderen=1"),
                cancel_href: path.clone(),
                confirming: query.verwijderen.is_some(),
                refused: if used {
                    vec![t(state, "location-delete-in-use")]
                } else {
                    Vec::new()
                },
            },
        },
    ))
}

pub async fn detail(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(flash): Query<Flash>,
    Query(query): Query<DetailQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let location = load(&state, &id).await?;
        let mut v = FieldsView::new(location.id, LocationForm::of(&location), Errors::default());
        if query.nieuw.is_some() && v.form.notes.is_empty() {
            "notes".clone_into(&mut v.focus);
        }
        render_detail(
            &state,
            &session,
            StatusCode::OK,
            &location,
            v,
            (&flash, &query),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The errors a store refusal means; anything else is a 404 or 500.
fn refused(state: &AppState, error: bakedays::Error) -> Step<Errors> {
    let mut errors = Errors::default();
    match error {
        bakedays::Error::Invalid("name") => errors.add("name", t(state, "location-error-name")),
        bakedays::Error::Invalid("address") => {
            errors.add("address", t(state, "location-error-address"));
        }
        bakedays::Error::NotFound => return Err(not_found(state).into()),
        other => return Err(fail(state, &other).into()),
    }
    Ok(errors)
}

/// One field of the location's page (ADR 0056), stored on its own. htmx gets the field
/// back, 200 or 422 with a toast; a plain post goes back to the page, or shows it with the
/// error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let before = load(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut form = LocationForm::of(&before);
        form.take(field, &fields);
        let mut errors = Errors::default();
        form.check(field, &state, &mut errors);
        let outcome = if errors.is_empty() {
            let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
            let changed = pickup::change_location(&mut conn, before.id, |current| {
                let mut input = current.input();
                form.apply(field, &mut input);
                input
            })
            .await;
            match changed {
                Ok(saved) => Ok(saved),
                Err(error) => Err(refused(&state, error)?),
            }
        } else {
            Err(errors)
        };
        match (outcome, is_htmx(&headers)) {
            (Ok(after), false) => Ok(redirect(&headers, location_path(after.id))),
            (Ok(after), true) => {
                let mut shown = LocationForm::of(&after);
                // The notes save while you type: answer with them as typed, so a space or
                // line break at the end is not taken away mid-word. They are stored trimmed.
                if field == Field::Notes {
                    shown.notes = form.notes;
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::new(after.id, shown, Errors::default()),
                    head: Some(head(&after)),
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(errors), true) => {
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: t_with(
                        &state,
                        "toast-not-saved",
                        &[
                            ("field", t(&state, field.label())),
                            ("error", errors.get(field.slug()).to_owned()),
                        ],
                    ),
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v: FieldsView::new(before.id, form, errors),
                    head: None,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView::new(before.id, form, errors);
                render_detail(
                    &state,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &before,
                    v,
                    (&Flash::default(), &DetailQuery::default()),
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Ja" of the inline delete: only a location no Bread Drop uses, with its pickup windows;
/// otherwise the page with the reason (409).
pub async fn delete(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let location = load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let deleted = pickup::delete_location(&mut conn, location.id).await;
        drop(conn);
        match deleted {
            Ok(()) => Ok(redirect(&headers, format!("{LIST}?verwijderd=1"))),
            Err(bakedays::Error::InUse) => {
                let v =
                    FieldsView::new(location.id, LocationForm::of(&location), Errors::default());
                render_detail(
                    &state,
                    &session,
                    StatusCode::CONFLICT,
                    &location,
                    v,
                    (&Flash::default(), &DetailQuery::default()),
                )
                .await
            }
            Err(other) => Err(bakedays_error(&state, &other).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn render_window(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    (location, window): (&PickupLocation, Option<&PickupWindow>),
    form: WindowForm,
    errors: Errors,
    saved: bool,
) -> Outcome {
    let action = match window {
        Some(w) => format!("{}/windows/{}", location_path(location.id), w.id.get()),
        None => format!("{}/windows/new", location_path(location.id)),
    };
    Ok(pages::render(
        state,
        status,
        &WindowPage {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "window-heading",
                &[("location", location.name.clone())],
            ),
            action,
            back: location_path(location.id),
            check: CHECK_WINDOW,
            weekdays: form.weekday_options(state),
            form,
            errors,
            saved,
        },
    ))
}

pub async fn new_window_form(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let location = load(&state, &id).await?;
        render_window(
            &state,
            &session,
            StatusCode::OK,
            (&location, None),
            WindowForm::empty(),
            Errors::default(),
            false,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Inline check for the window form; the location only matters for the heading, so the
/// first one serves.
pub async fn check_window(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let form = WindowForm::posted(&fields);
        let errors = form.validate(&state).err().unwrap_or_default();
        let location = PickupLocation {
            id: PickupLocationId::new(0),
            name: String::new(),
            address: String::new(),
            notes: String::new(),
        };
        render_window(
            &state,
            &session,
            StatusCode::OK,
            (&location, None),
            form,
            errors,
            false,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn create_window(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let location = load(&state, &id).await?;
        let form = WindowForm::posted(&fields);
        let input = match form.validate(&state) {
            Ok(input) => input,
            Err(errors) => {
                let status = invalid_status(&headers);
                return render_window(
                    &state,
                    &session,
                    status,
                    (&location, None),
                    form,
                    errors,
                    false,
                )
                .await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let window = pickup::create_window(&mut conn, location.id, &input)
            .await
            .map_err(|e| fail(&state, &e))?;
        Ok(saved_to_list(
            &headers,
            &location_path(location.id),
            RowChange::Added,
            window.id.get(),
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn edit_window_form(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path((id, window)): Path<(String, String)>,
    Query(flash): Query<Flash>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let location = load(&state, &id).await?;
        let window = load_window(&state, &location, &window).await?;
        render_window(
            &state,
            &session,
            StatusCode::OK,
            (&location, Some(&window)),
            WindowForm::of(&window),
            Errors::default(),
            flash.saved(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn update_window(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, window)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageBakeDays)?;
        let location = load(&state, &id).await?;
        let window = load_window(&state, &location, &window).await?;
        let form = WindowForm::posted(&fields);
        let input = match form.validate(&state) {
            Ok(input) => input,
            Err(errors) => {
                let status = invalid_status(&headers);
                return render_window(
                    &state,
                    &session,
                    status,
                    (&location, Some(&window)),
                    form,
                    errors,
                    false,
                )
                .await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        pickup::update_window(&mut conn, window.id, &input)
            .await
            .map_err(|e| bakedays_error(&state, &e))?;
        Ok(saved_to_list(
            &headers,
            &location_path(location.id),
            RowChange::Saved,
            window.id.get(),
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
