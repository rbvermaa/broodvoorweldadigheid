//! Recipes, their versions and the scaled formula for a dough weight (F14). A recipe's
//! fields save on their own (ADR 0056).

mod editor;
mod fields;
#[cfg(feature = "ai")]
mod import;
pub mod method;

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use catalog::products as catalog_products;
use domain::{ProductId, RecipeId, RecipeVersionId, in_bakery_time};
use fields::FieldsView;
use jiff::Timestamp;
use recipes::fine::{self, Weight};
use recipes::recipes::{self as store, RecipeUsage};
use recipes::{Formula, Pct, Recipe, RecipeInput, RecipeKind, Version, wholegrain};
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields, pct_text, pct_value};
use super::{
    Flash, Outcome, Rejection, SavedRow, Search, SearchBox, Step, fail, invalid_status, layout,
    not_found, path_id, redirect, require, saved, t, t_count, t_with,
};
use crate::components::{Cell, InlineDelete, Pill, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(import_routes())
        .route(LIST, get(list))
        .route("/staff/recipes/new", get(new_form).post(create))
        .route("/staff/recipes/{id}", get(show))
        .route("/staff/recipes/{id}/veld/{field}", post(fields::save_field))
        .route("/staff/recipes/{id}/verwijderen", post(delete))
        .route("/staff/recipes/{id}/versions", post(new_version))
        .route("/staff/recipes/{id}/products", post(link_product))
        .route(
            "/staff/recipes/{id}/products/{product}/remove",
            post(unlink_product),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}",
            get(editor::version_page),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/edit",
            get(editor::edit_page),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/lines",
            post(editor::add_line),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/lines/{position}",
            post(editor::set_line),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/lines/{position}/remove",
            post(editor::remove_line),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/lines/{position}/swap",
            post(editor::swap_line),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/search",
            get(editor::search),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/method",
            post(method::set_kind),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/steps",
            post(method::add_step),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/steps/{position}",
            post(method::set_step),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/steps/{position}/remove",
            post(method::remove_step),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/steps/{position}/up",
            post(method::step_up),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/steps/{position}/down",
            post(method::step_down),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/freeze",
            post(editor::freeze),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/flour",
            post(editor::rebalance_flour),
        )
        .route(
            "/staff/recipes/{id}/versions/{version}/current",
            post(make_current),
        )
}

#[cfg(feature = "ai")]
fn import_routes() -> Router<AppState> {
    import::routes()
}

/// Recipe import from photos (F20) needs the `ai` feature (spec rule 6).
#[cfg(not(feature = "ai"))]
fn import_routes() -> Router<AppState> {
    Router::new()
}

#[cfg(feature = "ai")]
fn import_href(_: &AppState) -> &'static str {
    import::UPLOAD
}

#[cfg(not(feature = "ai"))]
fn import_href(_: &AppState) -> &'static str {
    ""
}

const LIST: &str = "/staff/recipes";

const fn kind_label(kind: RecipeKind) -> &'static str {
    match kind {
        RecipeKind::Dough => "recipe-kind-dough",
        RecipeKind::Preferment => "recipe-kind-preferment",
        RecipeKind::Soaker => "recipe-kind-soaker",
        RecipeKind::Filling => "recipe-kind-filling",
        RecipeKind::Topping => "recipe-kind-topping",
    }
}

pub(super) fn oven_guidance(state: &AppState, recipe: &Recipe) -> Option<String> {
    recipe.oven_temperatures().map(|(preheat, bake)| {
        t_with(
            state,
            "batch-recipe-oven-temperatures",
            &[("preheat", preheat.to_string()), ("bake", bake.to_string())],
        )
    })
}

pub(super) fn recipe_path(id: RecipeId) -> String {
    format!("{LIST}/{}", id.get())
}

pub(super) fn version_path(recipe: RecipeId, version: RecipeVersionId) -> String {
    format!("{LIST}/{}/versions/{}", recipe.get(), version.get())
}

fn date_text(state: &AppState, at: Timestamp) -> String {
    state.staff_i18n.compact_date(in_bakery_time(at).date())
}

fn recipe_error(state: &AppState, error: &recipes::Error) -> Rejection {
    match error {
        recipes::Error::NotFound => not_found(state).into(),
        other => fail(state, other).into(),
    }
}

async fn load_recipe(state: &AppState, raw_id: &str) -> Step<Recipe> {
    let id = RecipeId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    store::get(&mut conn, id)
        .await
        .map_err(|e| recipe_error(state, &e))
}

async fn load_version(
    state: &AppState,
    raw_recipe: &str,
    raw_version: &str,
) -> Step<(Recipe, Version)> {
    let recipe = load_recipe(state, raw_recipe).await?;
    let id = RecipeVersionId::new(path_id(state, raw_version)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let version = store::version(&mut conn, recipe.id, id)
        .await
        .map_err(|e| recipe_error(state, &e))?;
    Ok((recipe, version))
}

/// `?verwijderd=1` after an inline delete.
#[derive(Debug, Default, Deserialize)]
pub struct ListFlash {
    verwijderd: Option<String>,
}

#[derive(Template)]
#[template(path = "staff/recipes.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    search: SearchBox,
    /// "Import from photos"; empty without the `ai` feature.
    import_href: &'static str,
    table: Table,
    saved: SavedRow,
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
        require(&state, &staff, Permission::Production)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = store::list(&mut conn).await.map_err(|e| fail(&state, &e))?;
        let table = Table {
            id: "recepten".to_owned(),
            caption: t(&state, "recipes-caption"),
            head: vec![
                Cell::text(t(&state, "recipe-name")),
                Cell::text(t(&state, "recipe-kind")),
                Cell::text(t(&state, "recipe-current")),
                Cell::text(t(&state, "recipe-products")),
            ],
            rows: all
                .iter()
                .filter(|summary| {
                    search.matches(&[&summary.recipe.name, &summary.products.join(" ")])
                })
                .map(|summary| {
                    vec![
                        Cell::link(summary.recipe.name.clone(), recipe_path(summary.recipe.id)),
                        Cell::text(t(&state, kind_label(summary.recipe.kind))),
                        Cell::text(summary.current_version.map_or_else(
                            || t(&state, "recipe-none"),
                            |n| t_with(&state, "recipe-version-number", &[("n", n.to_string())]),
                        )),
                        Cell::text(summary.products.join(", ")),
                    ]
                })
                .collect(),
        };
        let saved = if deleted.verwijderd.is_some() {
            SavedRow {
                text: t(&state, "recipe-deleted"),
                href: String::new(),
            }
        } else {
            flash.row(&state, &table, |id| recipe_path(RecipeId::new(id)))
        };
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &ListPage {
                layout: layout(&state, &session).await?,
                search: search.view(&state, LIST, table.rows.len()),
                import_href: import_href(&state),
                table,
                saved,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn kind_options(state: &AppState, selected: &str) -> Vec<SelectOption> {
    RecipeKind::ALL
        .into_iter()
        .map(|kind| SelectOption {
            value: kind.code().to_owned(),
            label: t(state, kind_label(kind)),
            selected: kind.code() == selected,
        })
        .collect()
}

/// Nieuw: the name and the kind, which the store needs.
pub struct NewForm {
    pub name: String,
    pub kind: String,
}

impl NewForm {
    fn validate(&self, state: &AppState) -> Result<RecipeInput, Errors> {
        let mut errors = Errors::default();
        if self.name.is_empty() {
            errors.add("name", t(state, "recipe-error-name"));
        }
        match self.kind.parse::<RecipeKind>() {
            Ok(kind) if errors.is_empty() => Ok(RecipeInput {
                name: self.name.clone(),
                kind,
            }),
            Ok(_) => Err(errors),
            Err(_) => {
                errors.add("kind", t(state, "recipe-error-kind"));
                Err(errors)
            }
        }
    }
}

#[derive(Template)]
#[template(path = "staff/recipe_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    form: NewForm,
    kinds: Vec<SelectOption>,
    errors: Errors,
}

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    form: NewForm,
    errors: Errors,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &NewPage {
            layout: layout(state, session).await?,
            kinds: kind_options(state, &form.kind),
            form,
            errors,
        },
    ))
}

pub async fn new_form(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let form = NewForm {
            name: String::new(),
            kind: RecipeKind::Dough.code().to_owned(),
        };
        render_new(&state, &session, StatusCode::OK, form, Errors::default()).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Nieuw: creates the recipe with an empty draft and opens the recipe's page.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let form = NewForm {
            name: fields.text("name").to_owned(),
            kind: fields.text("kind").to_owned(),
        };
        let input = match form.validate(&state) {
            Ok(input) => input,
            Err(errors) => {
                return render_new(&state, &session, invalid_status(&headers), form, errors).await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        match store::create(&mut conn, &input).await {
            Ok((recipe, _)) => Ok(redirect(
                &headers,
                format!("{}?nieuw=1", recipe_path(recipe.id)),
            )),
            Err(recipes::Error::Duplicate) => {
                let mut errors = Errors::default();
                errors.add("name", t(&state, "recipe-error-duplicate"));
                render_new(&state, &session, invalid_status(&headers), form, errors).await
            }
            Err(other) => Err(recipe_error(&state, &other)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// A thumbnail that links to the original photo (F20).
pub struct PhotoLink {
    pub href: String,
    pub alt: String,
}

/// One import on a recipe's "Source" card: when, who, which model, and its photos.
pub struct Source {
    pub text: String,
    pub photos: Vec<PhotoLink>,
}

pub struct ProductRow {
    pub name: String,
    pub remove: String,
}

/// What a recipe's page shows besides its fields.
pub struct RecipeDetails {
    pub versions: Table,
    pub new_version: String,
    pub products: Vec<ProductRow>,
    pub link_action: String,
    pub product_options: Vec<SelectOption>,
    /// Nieuw for a product made from this recipe, for those who may add products; else empty.
    pub new_product: String,
    /// What the ingredient list of a recipe using this one shows now.
    pub label_now: String,
    /// The wholegrain share of the current version's flour, or the newest version's.
    pub wholegrain: Option<String>,
    /// The imports from photos the recipe was made from (F20).
    pub sources: Vec<Source>,
    /// Opens the page at the dough weight at which the lines weigh what the photos say;
    /// `None` when the photos gave no weights.
    pub source_weight: Option<Link>,
    /// The latest "Next time" note of a batch of this recipe (ADR 0072): the note, and a
    /// link to its batch.
    pub next_time: Option<(String, Link)>,
}

const LABEL_MODES: [(&str, Option<bool>, &str); 3] = [
    ("soort", None, "recipe-label-mode-kind"),
    ("samengesteld", Some(true), "recipe-label-mode-compound"),
    ("los", Some(false), "recipe-label-mode-merged"),
];

fn label_modes(state: &AppState, shown: Option<bool>) -> Vec<SelectOption> {
    LABEL_MODES
        .iter()
        .map(|&(value, compound, label)| SelectOption {
            value: value.to_owned(),
            label: t(state, label),
            selected: compound == shown,
        })
        .collect()
}

fn label_now(state: &AppState, recipe: &Recipe) -> String {
    match recipe.compound_name() {
        Some(name) => t_with(
            state,
            "recipe-label-now-compound",
            &[("name", name.to_owned())],
        ),
        None => t(state, "recipe-label-now-merged"),
    }
}

/// The header of a recipe's page.
pub struct Head {
    pub title: String,
    pub subtitle: String,
    pub chips: Vec<Pill>,
}

fn head(state: &AppState, recipe: &Recipe) -> Head {
    Head {
        title: recipe.name.clone(),
        subtitle: t(state, kind_label(recipe.kind)),
        chips: Vec::new(),
    }
}

#[derive(Template)]
#[template(path = "staff/recipe.html")]
struct DetailPage<'a> {
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    details: RecipeDetails,
    shown: Option<ShownVersion>,
    delete: InlineDelete,
}

/// The version in use, else the newest, read-only on the recipe's page. Its scale and
/// start requests carry `versie`, so they answer for the version the page shows.
pub struct ShownVersion {
    pub heading: String,
    pub status: String,
    /// Says this version is not in use; empty when it is.
    pub not_in_use: String,
    /// "Edit new version" for a frozen version; empty for a draft, whose table links to
    /// its editor.
    pub new_version: String,
    pub view: editor::ReadOnly,
}

async fn shown_version(
    state: &AppState,
    recipe: &Recipe,
    fields: &Fields,
) -> Step<Option<ShownVersion>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let versions = store::versions(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let current = versions
        .iter()
        .find(|v| recipe.current_version_id == Some(v.id));
    let asked = fields
        .text("versie")
        .parse::<i64>()
        .ok()
        .and_then(|id| versions.iter().find(|v| v.id.get() == id));
    let Some(version) = asked.or(current).or_else(|| versions.first()).cloned() else {
        return Ok(None);
    };
    let in_use = recipe.current_version_id == Some(version.id);
    let path = recipe_path(recipe.id);
    let heading = t_with(
        state,
        if in_use {
            "recipe-shown-in-use"
        } else {
            "recipe-version-number"
        },
        &[("n", version.version.to_string())],
    );
    let status = info_text(state, &version);
    let not_in_use = match current {
        _ if in_use => String::new(),
        Some(other) => t_with(
            state,
            "recipe-shown-other-in-use",
            &[("n", other.version.to_string())],
        ),
        None => t(state, "recipe-shown-not-in-use"),
    };
    let new_version = if version.is_frozen() {
        format!("{path}/versions")
    } else {
        String::new()
    };
    let loaded = editor::load_for(state, recipe.clone(), version).await?;
    let page = format!("{path}?versie={}", loaded.version.id.get());
    let view = editor::read_only(state, &loaded, fields, &page, None).await?;
    Ok(Some(ShownVersion {
        heading,
        status,
        not_in_use,
        new_version,
        view,
    }))
}

async fn details(state: &AppState, staff: &Staff, recipe: &Recipe) -> Step<RecipeDetails> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let versions = store::versions(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let linked = store::products(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let all_products = catalog_products::list_all(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let shown = recipe
        .current_version_id
        .or_else(|| versions.first().map(|v| v.id));
    let formula = match shown {
        Some(id) => Some(
            store::formula(&mut conn, id)
                .await
                .map_err(|e| fail(state, &e))?,
        ),
        None => None,
    };
    let source_dough = store::source_dough(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let next_time = production::record::latest_next_time(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let sources = sources(state, recipe.id).await?;
    let path = recipe_path(recipe.id);
    Ok(RecipeDetails {
        next_time: next_time.map(|earlier| {
            let link = Link {
                href: format!(
                    "/staff/bake-days/{}/batches/{}",
                    earlier.bake_day_id.get(),
                    earlier.batch_id.get()
                ),
                label: t_with(
                    state,
                    "recipe-next-time-from",
                    &[("code", earlier.code.to_string())],
                ),
            };
            (earlier.record.next_time, link)
        }),
        source_weight: source_dough.map(|grams| Link {
            href: format!("{path}?gewicht={grams}"),
            label: t_with(
                state,
                "recipe-source-weight",
                &[("grams", grams_text(u64::from(grams)))],
            ),
        }),
        versions: Table {
            id: "versies".to_owned(),
            caption: t(state, "recipe-versions"),
            head: vec![
                Cell::text(t(state, "recipe-version")),
                Cell::text(t(state, "recipe-status")),
                Cell::text(t(state, "recipe-in-use")),
            ],
            rows: versions
                .iter()
                .map(|v| {
                    vec![
                        Cell::link(
                            t_with(
                                state,
                                "recipe-version-number",
                                &[("n", v.version.to_string())],
                            ),
                            version_path(recipe.id, v.id),
                        ),
                        Cell::text(status_text(state, v)),
                        Cell::text(if recipe.current_version_id == Some(v.id) {
                            t(state, "form-yes")
                        } else {
                            String::new()
                        }),
                    ]
                })
                .collect(),
        },
        new_version: format!("{path}/versions"),
        products: linked
            .iter()
            .map(|p| ProductRow {
                name: p.name.clone(),
                remove: format!("{path}/products/{}/remove", p.id.get()),
            })
            .collect(),
        link_action: format!("{path}/products"),
        new_product: if staff.0.role.can(Permission::EditAllergens) {
            format!("/staff/products/new?recept={}", recipe.id.get())
        } else {
            String::new()
        },
        product_options: all_products
            .iter()
            .filter(|p| !linked.iter().any(|l| l.id == p.id))
            .map(|p| SelectOption {
                value: p.id.get().to_string(),
                label: p.name_nl.clone(),
                selected: false,
            })
            .collect(),
        label_now: label_now(state, recipe),
        wholegrain: formula.as_ref().and_then(|f| wholegrain_text(state, f)),
        sources,
    })
}

/// "38% of flour", from the ingredient names; `None` without flour of a known kind.
fn wholegrain_text(state: &AppState, formula: &Formula) -> Option<String> {
    let share = wholegrain::share(formula)?;
    let id = if share.excludes_starter {
        "recipe-wholegrain-value-partial"
    } else {
        "recipe-wholegrain-value"
    };
    Some(t_with(state, id, &[("pct", share.percent.to_string())]))
}

#[cfg(feature = "ai")]
async fn sources(state: &AppState, recipe: RecipeId) -> Step<Vec<Source>> {
    import::sources(state, recipe).await
}

#[cfg(not(feature = "ai"))]
async fn sources(_: &AppState, _: RecipeId) -> Step<Vec<Source>> {
    Ok(Vec::new())
}

fn status_text(state: &AppState, version: &Version) -> String {
    match version.frozen_at {
        Some(at) => t_with(state, "recipe-frozen-on", &[("date", date_text(state, at))]),
        None => t(state, "recipe-draft"),
    }
}

/// What a version's status means for editing it.
fn info_text(state: &AppState, version: &Version) -> String {
    match version.frozen_at {
        Some(at) => t_with(
            state,
            "recipe-frozen-info",
            &[("date", date_text(state, at))],
        ),
        None => t(state, "recipe-draft-info"),
    }
}

/// Why the recipe cannot be deleted; empty when it can.
fn refusals(state: &AppState, usage: &RecipeUsage) -> Vec<String> {
    let mut reasons = Vec::new();
    if !usage.products.is_empty() {
        reasons.push(t_with(
            state,
            "recipe-delete-products",
            &[("names", usage.products.join(", "))],
        ));
    }
    if !usage.used_by.is_empty() {
        reasons.push(t_with(
            state,
            "recipe-delete-used-by",
            &[("names", usage.used_by.join(", "))],
        ));
    }
    if usage.frozen > 0 {
        reasons.push(t_count(
            state,
            "recipe-delete-frozen",
            u32::try_from(usage.frozen).unwrap_or(u32::MAX),
        ));
    }
    if reasons.is_empty() {
        return Vec::new();
    }
    vec![t_with(
        state,
        "recipe-delete-refused",
        &[("reasons", reasons.join("; "))],
    )]
}

async fn render_detail(
    state: &AppState,
    staff: &Staff,
    session: &Session,
    status: StatusCode,
    recipe: &Recipe,
    v: FieldsView,
    query: &Fields,
) -> Outcome {
    let path = recipe_path(recipe.id);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let usage = store::usage(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    Ok(pages::render(
        state,
        status,
        &DetailPage {
            layout: layout(state, session).await?,
            head: head(state, recipe),
            details: details(state, staff, recipe).await?,
            shown: shown_version(state, recipe, query).await?,
            delete: InlineDelete {
                label: t(state, "recipe-delete"),
                action: format!("{path}/verwijderen"),
                ask_href: format!("{path}?verwijderen=1"),
                cancel_href: path,
                confirming: query.checked("verwijderen"),
                refused: refusals(state, &usage),
            },
            v,
        },
    ))
}

pub async fn show(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    uri: Uri,
    Path(id): Path<String>,
    Query(query): Query<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let recipe = load_recipe(&state, &id).await?;
        let v = FieldsView::of(&state, &recipe);
        let (query, on_page) = editor::asked_fields(&headers, &uri, query);
        let mut page =
            render_detail(&state, &staff, &session, StatusCode::OK, &recipe, v, &query).await?;
        editor::replace_url(&mut page, &recipe_path(recipe.id), on_page);
        Ok(page)
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Ja" of the inline delete: back to the list, or the page with why it cannot go (409).
pub async fn delete(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let recipe = load_recipe(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let deleted = store::delete(&mut conn, recipe.id).await;
        drop(conn);
        match deleted {
            Ok(()) => Ok(redirect(&headers, format!("{LIST}?verwijderd=1"))),
            Err(recipes::Error::InUse) => {
                let v = FieldsView::of(&state, &recipe);
                render_detail(
                    &state,
                    &staff,
                    &session,
                    StatusCode::CONFLICT,
                    &recipe,
                    v,
                    &Fields::default(),
                )
                .await
            }
            Err(other) => Err(recipe_error(&state, &other)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn new_version(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let recipe = load_recipe(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let draft = store::new_version(&mut conn, recipe.id)
            .await
            .map_err(|e| recipe_error(&state, &e))?;
        Ok(saved(
            &headers,
            &format!("{}/edit", version_path(recipe.id, draft.id)),
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn link_product(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        require(&state, &staff, Permission::EditAllergens)?;
        let recipe = load_recipe(&state, &id).await?;
        let path = recipe_path(recipe.id);
        let Ok(product) = fields.text("product_id").parse::<i64>() else {
            return Ok(Redirect::to(&path).into_response());
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        store::link_product(&mut conn, recipe.id, ProductId::new(product))
            .await
            .map_err(|e| recipe_error(&state, &e))?;
        Ok(saved(&headers, &path))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn unlink_product(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path((id, product)): Path<(String, String)>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        require(&state, &staff, Permission::EditAllergens)?;
        let recipe = load_recipe(&state, &id).await?;
        let product = ProductId::new(path_id(&state, &product)?);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        store::unlink_product(&mut conn, recipe.id, product)
            .await
            .map_err(|e| fail(&state, &e))?;
        Ok(saved(&headers, &recipe_path(recipe.id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub struct Message {
    pub kind: &'static str,
    pub text: String,
    /// A link after the text, to where the problem can be fixed.
    pub link: Option<Link>,
}

pub struct Link {
    pub href: String,
    pub label: String,
}

fn grams_text(grams: u64) -> String {
    crate::backoffice::decimal(i64::try_from(grams).unwrap_or(i64::MAX), 0)
}

/// A line of `grams` whole grams whose exact share is `micrograms`, as shown: tenths of a
/// gram for a small line (ADR 0037, "Tenths of a gram").
pub fn weight_text(state: &AppState, grams: u64, micrograms: u64) -> String {
    match fine::weight(grams, micrograms) {
        Weight::Grams(grams) => grams_text(grams),
        Weight::Tenths(tenths) => {
            crate::backoffice::decimal(i64::try_from(tenths).unwrap_or(i64::MAX), 1)
        }
        Weight::UnderTenth => t(state, "recipe-under-tenth"),
    }
}

/// A flour sum that is off: with three decimals when one would round to 100%.
pub fn off_text(pct: Pct) -> String {
    if pct.tenths() == Pct::HUNDRED.tenths() {
        format!("{}%", pct_value(pct))
    } else {
        pct_text(pct)
    }
}

fn sub_label(state: &AppState, name: &str, version: i32) -> String {
    t_with(
        state,
        "recipe-sub-option",
        &[("name", name.to_owned()), ("n", version.to_string())],
    )
}

pub async fn make_current(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path((id, version)): Path<(String, String)>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (recipe, version) = load_version(&state, &id, &version).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        store::set_current(
            &mut conn,
            state.clock.as_ref(),
            recipe.id,
            version.id,
            staff.0.id,
        )
        .await
        .map_err(|e| recipe_error(&state, &e))?;
        Ok(saved(&headers, &version_path(recipe.id, version.id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
