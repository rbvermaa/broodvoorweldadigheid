//! Ingredients: name, what they count as, and their allergens (F14). The pilot of the
//! detail page that saves each field on its own (ADR 0056).

use std::collections::BTreeSet;

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use domain::{Allergen, IngredientId};
use recipes::formula::IngredientRef;
use recipes::ingredients::Usage;
use recipes::{
    Ingredient, IngredientInput, IngredientRole, MAX_STARTER_HYDRATION, Pct, ingredients, prices,
};
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields, bakers_pct_value, kept_or_rounded, parse_pct};
use super::products::AllergenBox;
use super::reports::money;
use super::{
    Outcome, Rejection, SavedRow, Search, SearchBox, Step, costing, fail, invalid_status, is_htmx,
    layout, not_found, path_id, redirect, require, t, t_count, t_with,
};
use crate::components::{Cell, InlineDelete, Pill, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(LIST, get(list))
        .route("/staff/ingredients/new", get(new_form).post(create))
        .route("/staff/ingredients/{id}", get(detail))
        .route("/staff/ingredients/{id}/veld/{field}", post(save_field))
        .route("/staff/ingredients/{id}/verwijderen", post(delete))
}

const LIST: &str = "/staff/ingredients";

pub const fn role_label(role: IngredientRole) -> &'static str {
    match role {
        IngredientRole::Flour => "ingredient-role-flour",
        IngredientRole::Water => "ingredient-role-water",
        IngredientRole::Other => "ingredient-role-other",
        IngredientRole::Starter => "ingredient-role-starter",
    }
}

/// A starter's hydration as typed, from 0 to 500%, rounded half up to 0.1% like a baker's
/// percentage (ADR 0053).
pub fn parse_hydration(input: &str) -> Option<Pct> {
    parse_pct(input)
        .filter(|h| *h <= MAX_STARTER_HYDRATION)
        .map(recipes::flour::step)
}

pub struct IngredientForm {
    pub name: String,
    pub label_name: String,
    pub role: String,
    pub hydration: String,
    pub supplier: String,
    /// The id of the flour a starter is fed with, or empty.
    pub starter_flour: String,
    pub allergens: Vec<AllergenBox>,
}

fn boxes(checked: impl Fn(Allergen) -> bool) -> Vec<AllergenBox> {
    Allergen::ALL
        .into_iter()
        .map(|allergen| AllergenBox {
            field: format!("allergen_{}", allergen.code()),
            code: allergen.code(),
            checked: checked(allergen),
        })
        .collect()
}

/// One field of the detail page, with its own form and route (ADR 0056). Role and a
/// starter's hydration only make sense together, so they share one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Role,
    Allergens,
    Supplier,
    LabelName,
    StarterFlour,
}

impl Field {
    const ALL: [Self; 6] = [
        Self::Name,
        Self::Role,
        Self::Allergens,
        Self::Supplier,
        Self::LabelName,
        Self::StarterFlour,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Role => "role",
            Self::Allergens => "allergens",
            Self::Supplier => "supplier",
            Self::LabelName => "label_name",
            Self::StarterFlour => "starter_flour",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "ingredient-name",
            Self::Role => "ingredient-role",
            Self::Allergens => "ingredient-allergens",
            Self::Supplier => "ingredient-supplier",
            Self::LabelName => "ingredient-label-name",
            Self::StarterFlour => "ingredient-starter-flour",
        }
    }

    /// The error keys of the field's inputs, in page order.
    const fn error_keys(self) -> &'static [&'static str] {
        match self {
            Self::Name => &["name"],
            Self::Role => &["role", "hydration"],
            Self::Allergens => &["allergens"],
            Self::Supplier => &["supplier"],
            Self::LabelName => &["label_name"],
            Self::StarterFlour => &["starter_flour"],
        }
    }
}

/// What a valid field changes on the ingredient as stored.
enum Change {
    Name(String),
    Role(IngredientRole, Option<Pct>),
    Allergens(BTreeSet<Allergen>),
    Supplier(String),
    LabelName(String),
    StarterFlour(Option<IngredientId>),
}

impl Change {
    fn apply(self, current: &Ingredient) -> IngredientInput {
        let mut input = current.input();
        match self {
            Self::Name(name) => input.name = name,
            Self::Role(role, hydration) => {
                input.role = role;
                input.hydration = match (hydration, current.hydration) {
                    (Some(typed), Some(stored)) => Some(kept_or_rounded(typed, stored)),
                    (typed, _) => typed,
                };
            }
            Self::Allergens(allergens) => input.allergens = allergens,
            Self::Supplier(supplier) => input.supplier_name = supplier,
            Self::LabelName(label) => input.label_name = label,
            Self::StarterFlour(_) => {}
        }
        input
    }
}

impl IngredientForm {
    fn empty() -> Self {
        Self {
            name: String::new(),
            label_name: String::new(),
            role: String::new(),
            hydration: String::new(),
            supplier: String::new(),
            starter_flour: String::new(),
            allergens: boxes(|_| false),
        }
    }

    fn of(ingredient: &Ingredient) -> Self {
        Self {
            name: ingredient.name.clone(),
            label_name: ingredient.label_name.clone(),
            role: ingredient.role.code().to_owned(),
            hydration: ingredient
                .hydration
                .map(bakers_pct_value)
                .unwrap_or_default(),
            supplier: ingredient.supplier_name.clone(),
            starter_flour: ingredient
                .starter_flour
                .map(|id| id.get().to_string())
                .unwrap_or_default(),
            allergens: boxes(|a| ingredient.allergens.contains(&a)),
        }
    }

    fn posted(fields: &Fields) -> Self {
        let mut form = Self::empty();
        for field in Field::ALL {
            form.take(field, fields);
        }
        form
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::Name => self.name = fields.text("name").to_owned(),
            Field::Role => {
                self.role = fields.text("role").to_owned();
                self.hydration = fields.text("hydration").to_owned();
            }
            Field::Allergens => {
                self.allergens = boxes(|a| fields.checked(&format!("allergen_{}", a.code())));
            }
            Field::Supplier => self.supplier = fields.text("supplier").to_owned(),
            Field::LabelName => self.label_name = fields.text("label_name").to_owned(),
            Field::StarterFlour => {
                self.starter_flour = fields.text("starter_flour").to_owned();
            }
        }
    }

    fn checked_allergens(&self) -> BTreeSet<Allergen> {
        Allergen::ALL
            .into_iter()
            .zip(&self.allergens)
            .filter(|(_, b)| b.checked)
            .map(|(a, _)| a)
            .collect()
    }

    /// `field` checked, as the change it makes.
    fn change(&self, field: Field, state: &AppState) -> Result<Change, Errors> {
        let mut errors = Errors::default();
        let change = match field {
            Field::Name => {
                if self.name.is_empty() {
                    errors.add("name", t(state, "ingredient-error-name"));
                }
                Change::Name(self.name.clone())
            }
            Field::Role => match self.role.parse::<IngredientRole>() {
                Ok(IngredientRole::Starter) => {
                    let hydration = parse_hydration(&self.hydration);
                    if hydration.is_none() {
                        errors.add("hydration", t(state, "ingredient-error-hydration"));
                    }
                    Change::Role(IngredientRole::Starter, hydration)
                }
                Ok(role) => Change::Role(role, None),
                Err(_) => {
                    errors.add("role", t(state, "ingredient-error-role"));
                    Change::Role(IngredientRole::Other, None)
                }
            },
            Field::Allergens => Change::Allergens(self.checked_allergens()),
            Field::Supplier => Change::Supplier(self.supplier.clone()),
            Field::LabelName => Change::LabelName(self.label_name.clone()),
            Field::StarterFlour => match self.starter_flour.as_str() {
                "" => Change::StarterFlour(None),
                id => match id.parse::<i64>() {
                    Ok(id) => Change::StarterFlour(Some(IngredientId::new(id))),
                    Err(_) => {
                        errors.add("starter_flour", t(state, "ingredient-error-starter-flour"));
                        Change::StarterFlour(None)
                    }
                },
            },
        };
        if errors.is_empty() {
            Ok(change)
        } else {
            Err(errors)
        }
    }

    /// The whole form checked, for Nieuw.
    fn validate(&self, state: &AppState) -> Result<IngredientInput, Errors> {
        let mut errors = Errors::default();
        let mut input = IngredientInput {
            name: String::new(),
            label_name: self.label_name.clone(),
            role: IngredientRole::Other,
            hydration: None,
            supplier_name: self.supplier.clone(),
            allergens: self.checked_allergens(),
        };
        for field in [Field::Name, Field::Role] {
            match self.change(field, state) {
                Ok(Change::Name(name)) => input.name = name,
                Ok(Change::Role(role, hydration)) => {
                    input.role = role;
                    input.hydration = hydration;
                }
                Ok(_) => {}
                Err(found) => errors.extend(found),
            }
        }
        if errors.is_empty() {
            Ok(input)
        } else {
            Err(errors)
        }
    }

    fn role_options(&self, state: &AppState) -> Vec<SelectOption> {
        IngredientRole::ALL
            .into_iter()
            .map(|role| SelectOption {
                value: role.code().to_owned(),
                label: t(state, role_label(role)),
                selected: role.code() == self.role,
            })
            .collect()
    }

    fn is_starter(&self) -> bool {
        self.role == IngredientRole::Starter.code()
    }

    /// The id of the first input still empty, for `?nieuw=1`.
    fn first_empty(&self) -> String {
        if self.is_starter() && self.hydration.is_empty() {
            "hydration".to_owned()
        } else if self.allergens.iter().all(|b| !b.checked) {
            self.allergens
                .first()
                .map(|b| b.field.clone())
                .unwrap_or_default()
        } else if self.supplier.is_empty() {
            "supplier".to_owned()
        } else if self.label_name.is_empty() {
            "label_name".to_owned()
        } else {
            String::new()
        }
    }
}

/// What the field macros in templates/staff/ingredient_fields.html read.
pub struct FieldsView {
    path: String,
    pub form: IngredientForm,
    pub errors: Errors,
    pub roles: Vec<SelectOption>,
    /// The flours a starter can be fed with.
    pub flours: Vec<SelectOption>,
    /// The allergens of the starter's flour that the starter does not list, in words; or
    /// empty.
    pub flour_warning: String,
    /// The ingredient is a starter as saved, so it can be fed with a flour.
    pub stored_starter: bool,
    /// The id of the input that gets `autofocus`, or empty.
    pub focus: String,
}

impl FieldsView {
    /// What the fields show for `stored`, the ingredient as saved: `form` and `errors` as
    /// typed or as stored.
    async fn new(
        state: &AppState,
        stored: &Ingredient,
        form: IngredientForm,
        errors: Errors,
    ) -> Step<Self> {
        let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
        let all = ingredients::list(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        let fed_with = stored
            .starter_flour
            .and_then(|id| all.iter().find(|i| i.id == id));
        let flour_warning = fed_with
            .filter(|_| stored.role == IngredientRole::Starter)
            .map(|flour| {
                let lacking: BTreeSet<Allergen> = flour
                    .allergens
                    .difference(&stored.allergens)
                    .copied()
                    .collect();
                if lacking.is_empty() {
                    String::new()
                } else {
                    t_with(
                        state,
                        "ingredient-starter-flour-allergens",
                        &[
                            ("flour", flour.name.clone()),
                            ("allergens", allergen_names(state, &lacking)),
                        ],
                    )
                }
            })
            .unwrap_or_default();
        let flours = all
            .iter()
            .filter(|i| i.role == IngredientRole::Flour && i.id != stored.id)
            .map(|i| {
                let value = i.id.get().to_string();
                SelectOption {
                    selected: value == form.starter_flour,
                    value,
                    label: i.name.clone(),
                }
            })
            .collect();
        Ok(Self {
            path: ingredient_path(stored.id),
            roles: form.role_options(state),
            flours,
            flour_warning,
            stored_starter: stored.role == IngredientRole::Starter,
            form,
            errors,
            focus: String::new(),
        })
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }

    pub fn starter(&self) -> bool {
        self.form.is_starter()
    }
}

/// The header of the detail page.
pub struct Head {
    pub title: String,
    pub subtitle: String,
    pub chips: Vec<Pill>,
}

/// The aside: Berekend (label, value) and Gebruikt in (name, link).
pub struct Aside {
    pub derived: Vec<(String, String)>,
    pub used_in: Vec<(String, String)>,
    /// The ingredient's price page, for those who may see costs; else empty.
    pub prices: String,
}

#[derive(Template)]
#[template(path = "staff/ingredients.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    search: SearchBox,
    table: Table,
    saved: SavedRow,
}

#[derive(Template)]
#[template(path = "staff/ingredient_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    form: IngredientForm,
    roles: Vec<SelectOption>,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "staff/ingredient.html")]
struct DetailPage<'a> {
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    aside: Aside,
    delete: InlineDelete,
}

/// One field after a save: the field, and on success the header and Berekend out of band;
/// on a refusal the field as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/ingredient_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    saved: Option<(Head, Aside)>,
    /// The ingredient became a starter or stopped being one, so its flour field comes or
    /// goes. Otherwise that field is left alone, so a save of it still queued is kept.
    starter_changed: bool,
    toast: String,
    toast_id: String,
    toast_href: String,
}

fn ingredient_path(id: IngredientId) -> String {
    format!("/staff/ingredients/{}", id.get())
}

pub fn allergen_names(state: &AppState, allergens: &BTreeSet<Allergen>) -> String {
    if allergens.is_empty() {
        return t(state, "ingredient-allergens-none");
    }
    allergens
        .iter()
        .map(|a| t(state, &format!("allergen-{}", a.code())))
        .collect::<Vec<_>>()
        .join(", ")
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
    Query(flash): Query<ListFlash>,
    Query(search): Query<Search>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = ingredients::list(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let table = Table {
            id: "ingredienten".to_owned(),
            caption: t(&state, "ingredients-caption"),
            head: vec![
                Cell::text(t(&state, "ingredient-name")),
                Cell::text(t(&state, "ingredient-role")),
                Cell::text(t(&state, "ingredient-allergens")),
                Cell::text(t(&state, "ingredient-supplier")),
            ],
            rows: all
                .iter()
                .filter(|i| search.matches(&[&i.name, &i.supplier_name]))
                .map(|i| {
                    vec![
                        Cell::link(i.name.clone(), ingredient_path(i.id)),
                        Cell::text(t(&state, role_label(i.role))),
                        Cell::text(allergen_names(&state, &i.allergens)),
                        Cell::text(i.supplier_name.clone()),
                    ]
                })
                .collect(),
        };
        let saved = SavedRow {
            text: if flash.verwijderd.is_some() {
                t(&state, "ingredient-deleted")
            } else {
                String::new()
            },
            href: String::new(),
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

async fn load(state: &AppState, raw_id: &str) -> Step<Ingredient> {
    let id = IngredientId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    ingredients::get(&mut conn, id).await.map_err(|e| match e {
        recipes::Error::NotFound => not_found(state).into(),
        other => fail(state, &other).into(),
    })
}

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    form: IngredientForm,
    errors: Errors,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &NewPage {
            layout: layout(state, session).await?,
            roles: form.role_options(state),
            form,
            errors,
        },
    ))
}

pub async fn new_form(State(state): State<AppState>, staff: Staff, session: Session) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        render_new(
            &state,
            &session,
            StatusCode::OK,
            IngredientForm::empty(),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Nieuw: creates the ingredient and opens its page, which focuses the first empty field.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let form = IngredientForm::posted(&fields);
        let input = match form.validate(&state) {
            Ok(input) => input,
            Err(errors) => {
                return render_new(&state, &session, invalid_status(&headers), form, errors).await;
            }
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        match ingredients::create(&mut conn, &input).await {
            Ok(created) => Ok(redirect(
                &headers,
                format!("{}?nieuw=1", ingredient_path(created.id)),
            )),
            Err(recipes::Error::Duplicate) => {
                let mut errors = Errors::default();
                errors.add("name", t(&state, "ingredient-error-duplicate"));
                render_new(&state, &session, invalid_status(&headers), form, errors).await
            }
            Err(other) => Err(fail(&state, &other).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn head(state: &AppState, ingredient: &Ingredient) -> Head {
    let allergens = ingredient.allergens.len();
    Head {
        title: ingredient.name.clone(),
        subtitle: [
            t(state, role_label(ingredient.role)),
            ingredient.supplier_name.clone(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · "),
        chips: vec![Pill {
            text: t_count(
                state,
                "ingredient-allergen-count",
                u32::try_from(allergens).unwrap_or(u32::MAX),
            ),
            tone: if allergens == 0 { "" } else { "warn" },
        }],
    }
}

/// Why the ingredient cannot be deleted; empty when it can.
fn refusals(state: &AppState, usage: &Usage) -> Vec<String> {
    let mut reasons = Vec::new();
    if !usage.recipes.is_empty() {
        reasons.push(t_count(
            state,
            "ingredient-delete-in-use",
            u32::try_from(usage.recipes.len()).unwrap_or(u32::MAX),
        ));
    }
    if usage.batch_lines > 0 {
        reasons.push(t(state, "ingredient-delete-in-batches"));
    }
    if usage.prices > 0 {
        reasons.push(t(state, "ingredient-delete-has-prices"));
    }
    if reasons.is_empty() {
        return Vec::new();
    }
    vec![t_with(
        state,
        "ingredient-delete-refused",
        &[("reasons", reasons.join("; "))],
    )]
}

async fn aside(
    state: &AppState,
    staff: &Staff,
    ingredient: &Ingredient,
    usage: &Usage,
) -> Step<Aside> {
    let costing = staff.0.role.can(Permission::Costing);
    let mut derived = vec![(
        t(state, "ingredient-derived-recipes"),
        t_count(
            state,
            "ingredient-recipe-count",
            u32::try_from(usage.recipes.len()).unwrap_or(u32::MAX),
        ),
    )];
    if costing {
        let today = prices::today(state.clock.as_ref());
        let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
        let history = prices::history(&mut conn, ingredient.id)
            .await
            .map_err(|e| fail(state, &e))?;
        let price = history.iter().find(|p| p.valid_from <= today).map_or_else(
            || t(state, "ingredient-derived-no-price"),
            |p| {
                t_with(
                    state,
                    "ingredient-derived-price-value",
                    &[
                        ("kg", money(p.price.per_kg_cents())),
                        ("gram", costing::per_gram(p.price)),
                    ],
                )
            },
        );
        derived.push((t(state, "ingredient-derived-price"), price));
    }
    if ingredient.hydration.is_some() {
        let split = IngredientRef {
            id: ingredient.id,
            name: ingredient.name.clone(),
            role: ingredient.role,
            hydration: ingredient.hydration,
        }
        .flour_and_water(100);
        derived.push((
            t(state, "ingredient-derived-starter"),
            t_with(
                state,
                "ingredient-derived-split",
                &[
                    ("flour", split.flour.to_string()),
                    ("water", split.water.to_string()),
                ],
            ),
        ));
    }
    let used_in = usage
        .recipes
        .iter()
        .map(|r| {
            (
                r.name.clone(),
                format!("/staff/recipes/{}", r.recipe_id.get()),
            )
        })
        .collect();
    Ok(Aside {
        derived,
        used_in,
        prices: if costing {
            costing::ingredient_path(ingredient.id)
        } else {
            String::new()
        },
    })
}

async fn usage(state: &AppState, id: IngredientId) -> Step<Usage> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    ingredients::usage(&mut conn, id)
        .await
        .map_err(|e| fail(state, &e).into())
}

/// `?nieuw=1` after Nieuw, `?verwijderen=1` with the delete question open.
#[derive(Debug, Default, Deserialize)]
pub struct DetailQuery {
    nieuw: Option<String>,
    verwijderen: Option<String>,
}

/// The detail page; `v` holds what the fields show (as stored, or as typed with errors).
async fn render_detail(
    state: &AppState,
    staff: &Staff,
    session: &Session,
    status: StatusCode,
    ingredient: &Ingredient,
    v: FieldsView,
    confirming: bool,
) -> Outcome {
    let usage = usage(state, ingredient.id).await?;
    let path = ingredient_path(ingredient.id);
    Ok(pages::render(
        state,
        status,
        &DetailPage {
            layout: layout(state, session).await?,
            head: head(state, ingredient),
            aside: aside(state, staff, ingredient, &usage).await?,
            delete: InlineDelete {
                label: t(state, "ingredient-delete"),
                action: format!("{path}/verwijderen"),
                ask_href: format!("{path}?verwijderen=1"),
                cancel_href: path,
                confirming,
                refused: refusals(state, &usage),
            },
            v,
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
        require(&state, &staff, Permission::EditAllergens)?;
        let ingredient = load(&state, &id).await?;
        let form = IngredientForm::of(&ingredient);
        let mut v = FieldsView::new(&state, &ingredient, form, Errors::default()).await?;
        if query.nieuw.is_some() {
            v.focus = v.form.first_empty();
        }
        render_detail(
            &state,
            &staff,
            &session,
            StatusCode::OK,
            &ingredient,
            v,
            query.verwijderen.is_some(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The errors a store refusal means for `field`; anything else is a 404 or 500.
fn refused(
    state: &AppState,
    error: recipes::Error,
    field: Field,
    current: &Ingredient,
    form: &IngredientForm,
) -> Step<Errors> {
    let mut errors = Errors::default();
    match error {
        recipes::Error::Duplicate => errors.add("name", t(state, "ingredient-error-duplicate")),
        recipes::Error::InUse if field == Field::Role => {
            if form.role == current.role.code() {
                errors.add("hydration", t(state, "ingredient-error-hydration-frozen"));
            } else {
                errors.add("role", t(state, "ingredient-error-role-frozen"));
            }
        }
        recipes::Error::Invalid("name") => errors.add("name", t(state, "ingredient-error-name")),
        recipes::Error::Invalid("hydration") => {
            errors.add("hydration", t(state, "ingredient-error-hydration"));
        }
        recipes::Error::Invalid("starter_flour") if field == Field::Role => {
            errors.add("role", t(state, "ingredient-error-role-starter-flour"));
        }
        recipes::Error::Invalid("starter_flour") => {
            errors.add("starter_flour", t(state, "ingredient-error-starter-flour"));
        }
        recipes::Error::NotFound => return Err(not_found(state).into()),
        other => return Err(fail(state, &other).into()),
    }
    Ok(errors)
}

/// One field of the detail page (ADR 0056): checked with the same rules as before, then
/// stored on its own. htmx gets the field back, 200 or 422 with a toast; a plain post goes
/// back to the page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let ingredient = load(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut form = IngredientForm::of(&ingredient);
        form.take(field, &fields);
        let outcome = match form.change(field, &state) {
            Err(errors) => Err(errors),
            Ok(change) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                let saving = match change {
                    Change::StarterFlour(flour) => {
                        ingredients::set_starter_flour(&mut conn, ingredient.id, flour).await
                    }
                    change => {
                        ingredients::change(&mut conn, ingredient.id, |current| {
                            change.apply(current)
                        })
                        .await
                    }
                };
                match saving {
                    Ok(saved) => Ok(saved),
                    Err(error) => Err(refused(&state, error, field, &ingredient, &form)?),
                }
            }
        };
        match (outcome, is_htmx(&headers)) {
            (Ok(_), false) => Ok(redirect(&headers, ingredient_path(ingredient.id))),
            (Ok(saved), true) => {
                let usage = usage(&state, saved.id).await?;
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::new(
                        &state,
                        &saved,
                        IngredientForm::of(&saved),
                        Errors::default(),
                    )
                    .await?,
                    saved: Some((
                        head(&state, &saved),
                        aside(&state, &staff, &saved, &usage).await?,
                    )),
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                    starter_changed: (saved.role == IngredientRole::Starter)
                        != (ingredient.role == IngredientRole::Starter),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(errors), true) => {
                // A role just set to starter asks for its hydration: the field opens focused
                // with what to fill in, but no toast, since nothing went wrong yet.
                let asking =
                    field == Field::Role && form.is_starter() && !fields.checked("hydration");
                let error = field
                    .error_keys()
                    .iter()
                    .map(|key| errors.get(key))
                    .find(|message| !message.is_empty())
                    .unwrap_or_default()
                    .to_owned();
                let mut v = FieldsView::new(&state, &ingredient, form, errors).await?;
                if asking {
                    v.focus = "hydration".to_owned();
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: if asking {
                        String::new()
                    } else {
                        t_with(
                            &state,
                            "toast-not-saved",
                            &[("field", t(&state, field.label())), ("error", error)],
                        )
                    },
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v,
                    saved: None,
                    starter_changed: false,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView::new(&state, &ingredient, form, errors).await?;
                render_detail(
                    &state,
                    &staff,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &ingredient,
                    v,
                    false,
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Ja" of the inline delete: only an ingredient nothing uses; otherwise the page with the
/// reasons (409).
pub async fn delete(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let ingredient = load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let deleted = ingredients::delete(&mut conn, ingredient.id).await;
        drop(conn);
        match deleted {
            Ok(()) => Ok(redirect(&headers, format!("{LIST}?verwijderd=1"))),
            Err(recipes::Error::InUse) => {
                let v = FieldsView::new(
                    &state,
                    &ingredient,
                    IngredientForm::of(&ingredient),
                    Errors::default(),
                )
                .await?;
                render_detail(
                    &state,
                    &staff,
                    &session,
                    StatusCode::CONFLICT,
                    &ingredient,
                    v,
                    false,
                )
                .await
            }
            Err(recipes::Error::NotFound) => Err(not_found(&state).into()),
            Err(other) => Err(fail(&state, &other).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
