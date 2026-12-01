//! A product's label settings: packaged, shelf life, freezer period and storage
//! instruction (F18, F18a, ADR 0047). Each field saves on its own (ADR 0056).

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use catalog::label_settings::{self, LabelSettings, MAX_DAYS, MAX_STORAGE_CHARS};
use domain::ProductId;
use tower_sessions::Session;

use super::form::{Errors, Fields};
use super::{
    Outcome, Rejection, Step, fail, is_htmx, layout, not_found, path_id, redirect, require, t,
    t_with,
};
use crate::components::Pill;
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/staff/products/{id}/etiket", get(page))
        .route("/staff/products/{id}/etiket/veld/{field}", post(save_field))
}

fn path(product: ProductId) -> String {
    format!("/staff/products/{}/etiket", product.get())
}

/// One field of the label settings, with its own form and route (ADR 0056).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Packaged,
    ShelfLife,
    Storage,
    Freezer,
}

impl Field {
    const ALL: [Self; 4] = [
        Self::Packaged,
        Self::ShelfLife,
        Self::Storage,
        Self::Freezer,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::Packaged => "packaged",
            Self::ShelfLife => "shelf_life_days",
            Self::Storage => "storage",
            Self::Freezer => "freezer_days",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Packaged => "product-labels-packaged",
            Self::ShelfLife => "product-labels-shelf-life",
            Self::Storage => "product-labels-storage",
            Self::Freezer => "product-labels-freezer-days",
        }
    }
}

/// What the label settings' fields show, as stored or as typed.
#[derive(Debug, Default)]
pub struct Values {
    pub packaged: bool,
    pub shelf_life_days: String,
    pub freezer_days: String,
    pub storage: String,
}

impl Values {
    fn of(settings: &LabelSettings) -> Self {
        let days = |d: Option<u16>| d.map(|d| d.to_string()).unwrap_or_default();
        Self {
            packaged: settings.packaged,
            shelf_life_days: days(settings.shelf_life_days),
            freezer_days: days(settings.freezer_days),
            storage: settings.storage.clone(),
        }
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::Packaged => self.packaged = fields.checked("packaged"),
            Field::ShelfLife => fields
                .text("shelf_life_days")
                .clone_into(&mut self.shelf_life_days),
            Field::Freezer => fields
                .text("freezer_days")
                .clone_into(&mut self.freezer_days),
            Field::Storage => fields.raw("storage").clone_into(&mut self.storage),
        }
    }

    fn parse(&self, state: &AppState) -> Result<LabelSettings, Errors> {
        let mut errors = Errors::default();
        let mut days = |name: &str, raw: &str| -> Option<u16> {
            if raw.is_empty() {
                return None;
            }
            let parsed = raw
                .parse::<u16>()
                .ok()
                .filter(|d| (1..=MAX_DAYS).contains(d));
            if parsed.is_none() {
                errors.add(
                    name,
                    t_with(
                        state,
                        "product-labels-days-invalid",
                        &[("max", MAX_DAYS.to_string())],
                    ),
                );
            }
            parsed
        };
        let shelf_life_days = days("shelf_life_days", &self.shelf_life_days);
        let freezer_days = days("freezer_days", &self.freezer_days);
        let storage = self.storage.trim();
        if storage.chars().count() > MAX_STORAGE_CHARS {
            errors.add(
                "storage",
                t_with(
                    state,
                    "product-labels-storage-too-long",
                    &[("max", MAX_STORAGE_CHARS.to_string())],
                ),
            );
        }
        if errors.is_empty() {
            Ok(LabelSettings {
                packaged: self.packaged,
                shelf_life_days,
                freezer_days,
                storage: storage.to_owned(),
            })
        } else {
            Err(errors)
        }
    }
}

/// Puts `field` of the checked `parsed` into `current`, the settings as stored.
fn apply(field: Field, parsed: &LabelSettings, mut current: LabelSettings) -> LabelSettings {
    match field {
        Field::Packaged => current.packaged = parsed.packaged,
        Field::ShelfLife => current.shelf_life_days = parsed.shelf_life_days,
        Field::Freezer => current.freezer_days = parsed.freezer_days,
        Field::Storage => current.storage.clone_from(&parsed.storage),
    }
    current
}

/// What the field macros in templates/staff/product_label_fields.html read.
pub struct FieldsView {
    path: String,
    pub values: Values,
    pub errors: Errors,
}

impl FieldsView {
    fn new(product: ProductId, values: Values, errors: Errors) -> Self {
        Self {
            path: path(product),
            values,
            errors,
        }
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

#[derive(Template)]
#[template(path = "staff/product_labels.html")]
struct Page<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    product: String,
    chips: Vec<Pill>,
    v: FieldsView,
}

/// One field after a save: the field; after a refusal the field as typed with its error
/// and a toast.
#[derive(Template)]
#[template(path = "staff/product_label_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    toast: String,
    toast_id: String,
    toast_href: String,
}

async fn render(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    product: ProductId,
    v: FieldsView,
) -> Outcome {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let name = catalog::products::get(&mut conn, product)
        .await
        .map_err(|e| catalog_error(state, &e))?
        .name_nl;
    drop(conn);
    Ok(pages::render(
        state,
        status,
        &Page {
            layout: layout(state, session).await?,
            heading: t_with(state, "product-labels-title", &[("product", name.clone())]),
            back: format!("/staff/products/{}", product.get()),
            product: name,
            chips: Vec::new(),
            v,
        },
    ))
}

fn catalog_error(state: &AppState, error: &catalog::Error) -> Rejection {
    match error {
        catalog::Error::NotFound => not_found(state).into(),
        other => fail(state, other).into(),
    }
}

async fn load(state: &AppState, raw_id: &str) -> Step<(ProductId, LabelSettings)> {
    let product = ProductId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let settings = label_settings::get(&mut conn, product)
        .await
        .map_err(|e| catalog_error(state, &e))?;
    Ok((product, settings))
}

pub async fn page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (product, settings) = load(&state, &id).await?;
        let v = FieldsView::new(product, Values::of(&settings), Errors::default());
        render(&state, &session, StatusCode::OK, product, v).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// One label setting (ADR 0056), stored on its own. htmx gets the field back, 200 or 422
/// with a toast; a plain post goes back to the page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (product, before) = load(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut values = Values::of(&before);
        values.take(field, &fields);
        let outcome = match values.parse(&state) {
            Err(errors) => Err(errors),
            Ok(parsed) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                let saved = label_settings::change(&mut conn, product, |current| {
                    apply(field, &parsed, current)
                })
                .await
                .map_err(|e| catalog_error(&state, &e))?;
                tracing::info!(
                    staff = staff.0.id.get(),
                    product = product.get(),
                    field = field.slug(),
                    "label setting saved"
                );
                Ok(saved)
            }
        };
        match (outcome, is_htmx(&headers)) {
            (Ok(_), false) => Ok(redirect(&headers, path(product))),
            (Ok(saved), true) => {
                let mut shown = Values::of(&saved);
                if field == Field::Storage {
                    shown.storage = values.storage;
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::new(product, shown, Errors::default()),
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
                    v: FieldsView::new(product, values, errors),
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView::new(product, values, errors);
                render(
                    &state,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    product,
                    v,
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
