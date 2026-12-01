//! Charities: add, edit and archive (F4g). Archived charities stay in the history; a
//! charity is never deleted. The detail page saves each field on its own (ADR 0056).

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use catalog::{Charity, CharityInput, charities};
use domain::CharityId;
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields};
use super::{
    Flash, Outcome, Rejection, SavedRow, Search, SearchBox, Step, fail, invalid_status, is_htmx,
    layout, not_found, path_id, redirect, require, t, t_with,
};
use crate::components::{Cell, InlineDelete, Pill, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

const LIST: &str = "/staff/charities";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(LIST, get(list))
        .route("/staff/charities/new", get(new_form).post(create))
        .route("/staff/charities/{id}", get(detail))
        .route("/staff/charities/{id}/veld/{field}", post(save_field))
        .route("/staff/charities/{id}/archive", post(archive))
        .route("/staff/charities/{id}/restore", post(restore))
}

/// One field of the detail page, with its own form and route (ADR 0056).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Description,
    Url,
    Iban,
    AnbiRsin,
}

impl Field {
    const ALL: [Self; 5] = [
        Self::Name,
        Self::Description,
        Self::Url,
        Self::Iban,
        Self::AnbiRsin,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Description => "description",
            Self::Url => "url",
            Self::Iban => "iban",
            Self::AnbiRsin => "anbi_rsin",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "charity-name",
            Self::Description => "charity-description",
            Self::Url => "charity-url",
            Self::Iban => "charity-iban",
            Self::AnbiRsin => "charity-anbi",
        }
    }
}

/// What the charity's fields show, as stored or as typed.
pub struct CharityForm {
    pub name: String,
    pub description: String,
    pub url: String,
    pub iban: String,
    pub anbi_rsin: String,
}

impl CharityForm {
    fn empty() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            url: String::new(),
            iban: String::new(),
            anbi_rsin: String::new(),
        }
    }

    fn of(charity: &Charity) -> Self {
        Self {
            name: charity.name.clone(),
            description: charity.description.clone(),
            url: charity.url.clone(),
            iban: charity.iban.clone().unwrap_or_default(),
            anbi_rsin: charity.anbi_rsin.clone().unwrap_or_default(),
        }
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::Name => self.name = fields.text("name").to_owned(),
            Field::Description => self.description = fields.raw("description").to_owned(),
            Field::Url => self.url = fields.text("url").to_owned(),
            Field::Iban => self.iban = fields.text("iban").to_owned(),
            Field::AnbiRsin => self.anbi_rsin = fields.text("anbi_rsin").to_owned(),
        }
    }

    fn check(&self, field: Field, state: &AppState, errors: &mut Errors) {
        match field {
            Field::Name if self.name.is_empty() => {
                errors.add("name", t(state, "charity-error-name"));
            }
            Field::Url
                if !(self.url.starts_with("https://") || self.url.starts_with("http://"))
                    || self.url.contains(char::is_whitespace) =>
            {
                errors.add("url", t(state, "charity-error-url"));
            }
            _ => {}
        }
    }

    /// Puts the checked `field` into `input`, the charity as stored.
    fn apply(&self, field: Field, input: &mut CharityInput) {
        let optional = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        match field {
            Field::Name => input.name.clone_from(&self.name),
            Field::Description => self.description.trim().clone_into(&mut input.description),
            Field::Url => input.url.clone_from(&self.url),
            Field::Iban => input.iban = optional(&self.iban.replace(' ', "").to_uppercase()),
            Field::AnbiRsin => input.anbi_rsin = optional(&self.anbi_rsin),
        }
    }

    /// Nieuw: the name and the website, which the store needs.
    fn validate_new(&self, state: &AppState) -> Result<CharityInput, Errors> {
        let mut errors = Errors::default();
        self.check(Field::Name, state, &mut errors);
        self.check(Field::Url, state, &mut errors);
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(CharityInput {
            name: self.name.clone(),
            url: self.url.clone(),
            ..CharityInput::default()
        })
    }

    /// The id of the input that gets `autofocus` after Nieuw: the first empty one.
    fn first_empty(&self) -> String {
        [
            ("description", &self.description),
            ("iban", &self.iban),
            ("anbi_rsin", &self.anbi_rsin),
        ]
        .into_iter()
        .find(|(_, value)| value.is_empty())
        .map(|(id, _)| id.to_owned())
        .unwrap_or_default()
    }
}

/// What the field macros in templates/staff/charity_fields.html read.
pub struct FieldsView {
    path: String,
    pub form: CharityForm,
    pub errors: Errors,
    /// The id of the input that gets `autofocus`, or empty.
    pub focus: String,
}

impl FieldsView {
    fn new(id: CharityId, form: CharityForm, errors: Errors) -> Self {
        Self {
            path: charity_path(id),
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
#[template(path = "staff/charities.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    search: SearchBox,
    table: Table,
    saved: SavedRow,
}

#[derive(Template)]
#[template(path = "staff/charity_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    form: CharityForm,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/charity.html")]
struct DetailPage<'a> {
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    /// The inline archive of an active charity; `None` once it is archived.
    archive: Option<InlineDelete>,
    restore: String,
}

/// One field after a save: the field, and on success the header out of band; on a refusal
/// the field as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/charity_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    head: Option<Head>,
    toast: String,
    toast_id: String,
    toast_href: String,
}

pub(super) fn charity_path(id: CharityId) -> String {
    format!("/staff/charities/{}", id.get())
}

fn catalog_error(state: &AppState, error: &catalog::Error) -> Response {
    match error {
        catalog::Error::NotFound => not_found(state),
        other => fail(state, other),
    }
}

async fn load(state: &AppState, raw_id: &str) -> Step<Charity> {
    let id = CharityId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    charities::get(&mut conn, id)
        .await
        .map_err(|e| catalog_error(state, &e).into())
}

const fn status_message(charity: &Charity) -> &'static str {
    if charity.is_active() {
        "charity-active"
    } else {
        "charity-archived"
    }
}

pub async fn list(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(flash): Query<Flash>,
    Query(search): Query<Search>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageCharities)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = charities::list_all(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let table = Table {
            id: "goede-doelen".to_owned(),
            caption: t(&state, "charities-caption"),
            head: vec![
                Cell::text(t(&state, "charity-name")),
                Cell::text(t(&state, "charity-url")),
                Cell::text(t(&state, "charity-status")),
            ],
            rows: all
                .iter()
                .filter(|c| search.matches(&[&c.name, &c.url]))
                .map(|c| {
                    vec![
                        Cell::link(c.name.clone(), charity_path(c.id)),
                        Cell::text(c.url.clone()),
                        Cell::text(t(&state, status_message(c))),
                    ]
                })
                .collect(),
        };
        let saved = flash.row(&state, &table, |id| charity_path(CharityId::new(id)));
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

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    form: CharityForm,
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
        require(&state, &staff, Permission::ManageCharities)?;
        render_new(
            &state,
            &session,
            StatusCode::OK,
            CharityForm::empty(),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Nieuw: creates the charity and opens its page, which focuses the first empty field.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageCharities)?;
        let mut form = CharityForm::empty();
        form.take(Field::Name, &fields);
        form.take(Field::Url, &fields);
        let input = match form.validate_new(&state) {
            Ok(input) => input,
            Err(errors) => {
                return render_new(&state, &session, invalid_status(&headers), form, errors).await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let charity = charities::create(&mut conn, &input)
            .await
            .map_err(|e| fail(&state, &e))?;
        Ok(redirect(
            &headers,
            format!("{}?nieuw=1", charity_path(charity.id)),
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn head(state: &AppState, charity: &Charity) -> Head {
    Head {
        title: charity.name.clone(),
        subtitle: charity.url.clone(),
        chips: vec![Pill {
            text: t(state, status_message(charity)),
            tone: if charity.is_active() { "ok" } else { "warn" },
        }],
    }
}

/// `?nieuw=1` after Nieuw, `?archiveren=1` with the archive question open.
#[derive(Debug, Default, Deserialize)]
pub struct DetailQuery {
    nieuw: Option<String>,
    archiveren: Option<String>,
}

async fn render_detail(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    charity: &Charity,
    v: FieldsView,
    query: &DetailQuery,
) -> Outcome {
    let path = charity_path(charity.id);
    let archive = charity.is_active().then(|| InlineDelete {
        label: t(state, "charity-archive"),
        action: format!("{path}/archive"),
        ask_href: format!("{path}?archiveren=1"),
        cancel_href: path.clone(),
        confirming: query.archiveren.is_some(),
        refused: Vec::new(),
    });
    Ok(pages::render(
        state,
        status,
        &DetailPage {
            layout: layout(state, session).await?,
            head: head(state, charity),
            v,
            archive,
            restore: format!("{path}/restore"),
        },
    ))
}

pub async fn detail(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageCharities)?;
        let charity = load(&state, &id).await?;
        let mut v = FieldsView::new(charity.id, CharityForm::of(&charity), Errors::default());
        if query.nieuw.is_some() {
            v.focus = v.form.first_empty();
        }
        render_detail(&state, &session, StatusCode::OK, &charity, v, &query).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The errors a store refusal means; anything else is a 404 or 500.
fn refused(state: &AppState, error: catalog::Error) -> Step<Errors> {
    let mut errors = Errors::default();
    match error {
        catalog::Error::Invalid("name") => errors.add("name", t(state, "charity-error-name")),
        catalog::Error::Invalid("url") => errors.add("url", t(state, "charity-error-url")),
        catalog::Error::NotFound => return Err(not_found(state).into()),
        other => return Err(fail(state, &other).into()),
    }
    Ok(errors)
}

/// One field of the detail page (ADR 0056), stored on its own. htmx gets the field back,
/// 200 or 422 with a toast; a plain post goes back to the page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageCharities)?;
        let before = load(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut form = CharityForm::of(&before);
        form.take(field, &fields);
        let mut errors = Errors::default();
        form.check(field, &state, &mut errors);
        let outcome = if errors.is_empty() {
            let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
            let changed = charities::change(&mut conn, before.id, |current| {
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
            (Ok(after), false) => Ok(redirect(&headers, charity_path(after.id))),
            (Ok(after), true) => {
                let mut shown = CharityForm::of(&after);
                // The description saves while you type: answer with it as typed, so a space
                // or line break at the end is not taken away mid-word. It is stored trimmed.
                if field == Field::Description {
                    shown.description = form.description;
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::new(after.id, shown, Errors::default()),
                    head: Some(head(&state, &after)),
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
                    &DetailQuery::default(),
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Ja" of the inline archive: back to the page, which says the charity is archived and
/// offers to restore it.
pub async fn archive(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageCharities)?;
        let id = CharityId::new(path_id(&state, &id)?);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        charities::archive(&mut conn, id, state.clock.as_ref())
            .await
            .map_err(|e| catalog_error(&state, &e))?;
        Ok(redirect(&headers, charity_path(id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Undoes the archive.
pub async fn restore(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::ManageCharities)?;
        let id = CharityId::new(path_id(&state, &id)?);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        charities::restore(&mut conn, id)
            .await
            .map_err(|e| catalog_error(&state, &e))?;
        Ok(redirect(&headers, charity_path(id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
