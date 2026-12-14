//! Products and the allergen approval (F10, F4b). The detail page saves each field on its
//! own (ADR 0056); the allergen approval stays an explicit button on its own page.

mod photos;

use std::collections::BTreeSet;

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use catalog::{
    AllergenInfo, ComputedAllergens, FlatEntry, IngredientList, Pricing, Product, ProductInput,
    products,
    showcase::{self, Kind, PhotoEdit},
};
use domain::{Allergen, Money, PayWhatYouWant, ProductId, RecipeId, VatRate};
use recipes::recipes as recipe_store;
use serde::Deserialize;
use tower_sessions::Session;

use super::costing;
use super::form::{Errors, Fields, money_value, parse_money};
use super::recipes::recipe_path;
use super::{
    Flash, Outcome, Rejection, SavedRow, Search, SearchBox, Step, fail, invalid_status, is_htmx,
    layout, not_found, path_id, redirect, require, saved, t, t_with,
};
use crate::components::{
    Cell, InlineDelete, ListedIngredient as Listed, Pill, SelectOption, Table, listed,
};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub const LIST: &str = "/staff/products";

pub fn routes() -> Router<AppState> {
    Router::new()
        .merge(photos::routes())
        .route(LIST, get(list))
        .route("/staff/products/new", get(new_form).post(create))
        .route("/staff/products/{id}", get(detail))
        .route("/staff/products/{id}/veld/{field}", post(save_field))
        .route("/staff/products/{id}/verwijderen", post(delete))
        .route(
            "/staff/products/{id}/approve",
            get(approve_form).post(approve),
        )
        .route(
            "/staff/products/{id}/approve-computed",
            post(approve_computed),
        )
}

/// The highest price a product may have, so that a Dutch thousands dot typed as a decimal
/// point (`4.500`) is caught.
const MAX_PRICE_CENTS: i64 = 100_000;

pub struct AllergenBox {
    pub field: String,
    pub code: &'static str,
    pub checked: bool,
}

pub(super) fn boxes(prefix: &str, checked: impl Fn(Allergen) -> bool) -> Vec<AllergenBox> {
    Allergen::ALL
        .into_iter()
        .map(|allergen| AllergenBox {
            field: format!("{prefix}_{}", allergen.code()),
            code: allergen.code(),
            checked: checked(allergen),
        })
        .collect()
}

/// One field of the detail page, with its own form and route (ADR 0056). The price and
/// the pay-what-you-want bounds only make sense together, so they share one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Description,
    Price,
    VatRate,
    UnitWeight,
    DoughWeight,
    SoldOnline,
    Sliceable,
    Active,
    Allergens,
    IngredientText,
    Recipe,
}

impl Field {
    const ALL: [Self; 12] = [
        Self::Name,
        Self::Description,
        Self::Price,
        Self::VatRate,
        Self::UnitWeight,
        Self::DoughWeight,
        Self::SoldOnline,
        Self::Sliceable,
        Self::Active,
        Self::Allergens,
        Self::IngredientText,
        Self::Recipe,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Description => "description",
            Self::Price => "price",
            Self::VatRate => "vat_rate",
            Self::UnitWeight => "unit_weight",
            Self::DoughWeight => "dough_weight",
            Self::SoldOnline => "sold_online",
            Self::Sliceable => "sliceable",
            Self::Active => "active",
            Self::Allergens => "allergens",
            Self::IngredientText => "ingredient_text",
            Self::Recipe => "recipe",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Name => "product-name",
            Self::Description => "product-description",
            Self::Price => "product-price",
            Self::VatRate => "product-vat",
            Self::UnitWeight => "product-unit-weight",
            Self::DoughWeight => "product-dough-weight",
            Self::SoldOnline => "product-sold-online",
            Self::Sliceable => "product-sliceable",
            Self::Active => "product-active",
            Self::Allergens => "product-allergens",
            Self::IngredientText => "product-ingredient-text",
            Self::Recipe => "product-recipe",
        }
    }

    /// The error keys of the field's inputs, in page order.
    const fn error_keys(self) -> &'static [&'static str] {
        match self {
            Self::Name => &["name"],
            Self::Description => &["description"],
            Self::Price => &["price", "min_price", "max_price"],
            Self::VatRate => &["vat_rate"],
            Self::UnitWeight => &["unit_weight"],
            Self::DoughWeight => &["dough_weight"],
            Self::SoldOnline => &["sold_online"],
            Self::Sliceable => &["sliceable"],
            Self::Active => &["active"],
            Self::Allergens => &["allergens"],
            Self::IngredientText => &["ingredient_text"],
            Self::Recipe => &["recipe"],
        }
    }
}

/// What a valid field changes on the product as stored.
enum Change {
    Name(String),
    Description(String),
    Price(Money, Option<(Money, Money)>),
    VatRate(VatRate),
    UnitWeight(i32),
    DoughWeight(i32),
    SoldOnline(bool),
    Sliceable(bool),
    Active(bool),
    Allergens(BTreeSet<Allergen>),
    IngredientText(String),
    /// Not a catalogue column: `recipes` writes the link (ADR 0037).
    Recipe(Option<RecipeId>),
}

impl Change {
    fn apply(self, current: &Product) -> ProductInput {
        let mut input = current.input();
        match self {
            Self::Name(name) => input.name_nl = name,
            Self::Description(text) => input.description_nl = text,
            Self::Price(price, bounds) => {
                input.price_incl = price;
                input.pay_what_you_want = bounds;
            }
            Self::VatRate(rate) => input.vat_rate = rate,
            Self::UnitWeight(grams) => input.unit_weight_g = grams,
            Self::DoughWeight(grams) => input.dough_g_per_piece = grams,
            Self::SoldOnline(on) => input.sold_online = on,
            Self::Sliceable(on) => input.sliceable = on,
            Self::Active(on) => input.active = on,
            Self::Allergens(allergens) => input.allergen_info.allergens = allergens,
            Self::IngredientText(text) => input.allergen_info.ingredient_text = text,
            Self::Recipe(_) => {}
        }
        input
    }
}

/// What the product's fields show, as stored or as typed.
pub struct ProductForm {
    pub name: String,
    pub description: String,
    pub price: String,
    pub vat_rate: String,
    pub pwyw: bool,
    pub min_price: String,
    pub max_price: String,
    pub unit_weight: String,
    pub dough_weight: String,
    pub sold_online: bool,
    pub sliceable: bool,
    pub active: bool,
    pub allergens: Vec<AllergenBox>,
    pub ingredient_text: String,
    /// The recipe id as posted; `None` shows the recipe as stored.
    pub recipe: Option<String>,
}

impl ProductForm {
    fn empty() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            price: String::new(),
            vat_rate: VatRate::Nine.percent().to_string(),
            pwyw: false,
            min_price: String::new(),
            max_price: String::new(),
            unit_weight: String::new(),
            dough_weight: String::new(),
            sold_online: false,
            sliceable: false,
            active: true,
            allergens: boxes("allergen", |_| false),
            ingredient_text: String::new(),
            recipe: None,
        }
    }

    fn of(product: &Product) -> Self {
        let (min, max) = match product.pricing {
            Pricing::Fixed(_) => (String::new(), String::new()),
            Pricing::PayWhatYouWant(pwyw) => (
                money_value(pwyw.min().cents()),
                money_value(pwyw.max().cents()),
            ),
        };
        let info = &product.allergen_info;
        Self {
            name: product.name_nl.clone(),
            description: product.description_nl.clone(),
            price: money_value(product.pricing.price_incl().cents()),
            vat_rate: product.vat_rate.percent().to_string(),
            pwyw: matches!(product.pricing, Pricing::PayWhatYouWant(_)),
            min_price: min,
            max_price: max,
            unit_weight: product.unit_weight_g.to_string(),
            dough_weight: product.dough_g_per_piece.to_string(),
            sold_online: product.sold_online,
            sliceable: product.sliceable,
            active: product.active,
            allergens: boxes("allergen", |a| info.allergens.contains(&a)),
            ingredient_text: info.ingredient_text.clone(),
            recipe: None,
        }
    }

    /// Replaces `field` with what was posted for it, as typed.
    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::Name => self.name = fields.text("name").to_owned(),
            Field::Description => self.description = fields.raw("description").to_owned(),
            Field::Price => {
                self.price = fields.text("price").to_owned();
                self.pwyw = fields.checked("pwyw");
                self.min_price = fields.text("min_price").to_owned();
                self.max_price = fields.text("max_price").to_owned();
            }
            Field::VatRate => self.vat_rate = fields.text("vat_rate").to_owned(),
            Field::UnitWeight => self.unit_weight = fields.text("unit_weight").to_owned(),
            Field::DoughWeight => self.dough_weight = fields.text("dough_weight").to_owned(),
            Field::SoldOnline => self.sold_online = fields.checked("sold_online"),
            Field::Sliceable => self.sliceable = fields.checked("sliceable"),
            Field::Active => self.active = fields.checked("active"),
            Field::Allergens => {
                self.allergens = boxes("allergen", |a| {
                    fields.checked(&format!("allergen_{}", a.code()))
                });
            }
            Field::IngredientText => {
                self.ingredient_text = one_newline(fields.raw("ingredient_text"));
            }
            Field::Recipe => self.recipe = Some(fields.text("recipe").to_owned()),
        }
    }

    fn vat_options(&self) -> Vec<SelectOption> {
        VatRate::ALL
            .into_iter()
            .map(|rate| {
                let value = rate.percent().to_string();
                SelectOption {
                    label: format!("{value}%"),
                    selected: value == self.vat_rate,
                    value,
                }
            })
            .collect()
    }

    fn checked_allergens(&self) -> BTreeSet<Allergen> {
        self.allergens
            .iter()
            .filter(|b| b.checked)
            .filter_map(|b| b.code.parse().ok())
            .collect()
    }

    fn unit_weight(&self, state: &AppState, errors: &mut Errors) -> i32 {
        let grams = self.unit_weight.parse::<i32>().ok().filter(|g| *g > 0);
        if grams.is_none() {
            errors.add("unit_weight", t(state, "product-error-weight"));
        }
        grams.unwrap_or_default()
    }

    fn dough_weight(&self, state: &AppState, errors: &mut Errors) -> i32 {
        let grams = if self.dough_weight.is_empty() {
            Some(0)
        } else {
            self.dough_weight
                .parse::<i32>()
                .ok()
                .filter(|g| (0..=1_000_000).contains(g))
        };
        if grams.is_none() {
            errors.add("dough_weight", t(state, "product-error-dough-weight"));
        }
        grams.unwrap_or_default()
    }

    /// `field` checked, as the change it makes.
    fn change(&self, field: Field, state: &AppState) -> Result<Change, Errors> {
        let mut errors = Errors::default();
        let money = |errors: &mut Errors, field: &str, value: &str| {
            let cents = parse_money(value);
            match cents {
                None => errors.add(field, t(state, "form-error-money")),
                Some(c) if c > MAX_PRICE_CENTS => errors.add(
                    field,
                    t_with(
                        state,
                        "product-error-price-high",
                        &[("max", crate::backoffice::money(MAX_PRICE_CENTS))],
                    ),
                ),
                Some(_) => {}
            }
            cents.map(Money::from_cents)
        };
        let change = match field {
            Field::Name => {
                if self.name.is_empty() {
                    errors.add("name", t(state, "product-error-name"));
                }
                Change::Name(self.name.clone())
            }
            Field::Description => Change::Description(self.description.trim().to_owned()),
            Field::Price => {
                let price = money(&mut errors, "price", &self.price);
                let bounds = if self.pwyw {
                    let min = money(&mut errors, "min_price", &self.min_price);
                    let max = money(&mut errors, "max_price", &self.max_price);
                    match (price, min, max) {
                        (Some(price), Some(min), Some(max)) => {
                            if PayWhatYouWant::new(price, min, max).is_err() {
                                errors.add("min_price", t(state, "product-error-pwyw"));
                            }
                            Some((min, max))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                Change::Price(price.unwrap_or(Money::ZERO), bounds)
            }
            Field::VatRate => {
                let rate = VatRate::ALL
                    .into_iter()
                    .find(|rate| rate.percent().to_string() == self.vat_rate);
                if rate.is_none() {
                    errors.add("vat_rate", t(state, "product-error-vat"));
                }
                Change::VatRate(rate.unwrap_or(VatRate::Nine))
            }
            Field::UnitWeight => Change::UnitWeight(self.unit_weight(state, &mut errors)),
            Field::DoughWeight => Change::DoughWeight(self.dough_weight(state, &mut errors)),
            Field::SoldOnline => Change::SoldOnline(self.sold_online),
            Field::Sliceable => Change::Sliceable(self.sliceable),
            Field::Active => Change::Active(self.active),
            Field::Allergens => Change::Allergens(self.checked_allergens()),
            Field::IngredientText => Change::IngredientText(self.ingredient_text.trim().to_owned()),
            Field::Recipe => match self.recipe.as_deref().unwrap_or_default() {
                "" => Change::Recipe(None),
                typed => {
                    let id = typed.parse::<i64>().ok();
                    if id.is_none() {
                        errors.add("recipe", t(state, "product-error-recipe"));
                    }
                    Change::Recipe(id.map(RecipeId::new))
                }
            },
        };
        if errors.is_empty() {
            Ok(change)
        } else {
            Err(errors)
        }
    }

    /// Nieuw: the name and the weight, which has no default, and from a recipe the dough
    /// per piece. The price starts at €0, so the product starts outside the webshop.
    fn validate_new(&self, state: &AppState) -> Result<ProductInput, Errors> {
        let mut errors = Errors::default();
        if self.name.is_empty() {
            errors.add("name", t(state, "product-error-name"));
        }
        let unit_weight_g = self.unit_weight(state, &mut errors);
        let dough_g_per_piece = self.dough_weight(state, &mut errors);
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(ProductInput {
            name_nl: self.name.clone(),
            description_nl: String::new(),
            photo_path: None,
            price_incl: Money::ZERO,
            vat_rate: VatRate::Nine,
            pay_what_you_want: None,
            unit_weight_g,
            dough_g_per_piece,
            freezer_days: None,
            allergen_info: AllergenInfo::default(),
            packaged: false,
            sold_online: false,
            estimated_cost: None,
            active: true,
            sliceable: false,
        })
    }

    /// The id of the input that gets `autofocus` after Nieuw: the price, while it is €0.
    fn first_empty(&self) -> String {
        if parse_money(&self.price) == Some(0) {
            "price".to_owned()
        } else {
            String::new()
        }
    }
}

/// What the field macros in templates/staff/product_fields.html read.
pub struct FieldsView {
    path: String,
    pub form: ProductForm,
    pub errors: Errors,
    pub vat_options: Vec<SelectOption>,
    /// The id of the input that gets `autofocus`, or empty.
    pub focus: String,
    pub recipe_options: Vec<SelectOption>,
    /// The recipe as stored.
    pub linked: Option<Linked>,
    /// "Bake loss 11%" from the stored dough per piece and weight each, or empty.
    pub bake_loss: String,
    /// A recipe without a dough per piece: ingredient needs and costing skip the product.
    pub dough_missing: bool,
}

pub struct Linked {
    pub href: String,
    /// "Version 3 in use", or empty when the recipe has no version in use.
    pub version: String,
}

impl FieldsView {
    /// `form` as stored or as typed, with the recipes to choose from and what the stored
    /// recipe and weights mean.
    async fn new(
        state: &AppState,
        product: &Product,
        form: ProductForm,
        errors: Errors,
    ) -> Step<Self> {
        let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
        let all = recipe_store::list(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        let stored = recipes::needs::product_recipes(&mut conn, &[product.id])
            .await
            .map_err(|e| fail(state, &e))?
            .into_iter()
            .next()
            .and_then(|p| p.recipe);
        drop(conn);
        let stored_id = stored
            .as_ref()
            .map(|r| r.recipe_id.get().to_string())
            .unwrap_or_default();
        let selected = form.recipe.clone().unwrap_or(stored_id);
        let recipe_options = all
            .iter()
            .map(|summary| {
                let value = summary.recipe.id.get().to_string();
                SelectOption {
                    label: summary.recipe.name.clone(),
                    selected: value == selected,
                    value,
                }
            })
            .collect();
        Ok(Self {
            path: product_path(product.id),
            vat_options: form.vat_options(),
            form,
            errors,
            focus: String::new(),
            recipe_options,
            dough_missing: stored.is_some() && product.dough_g_per_piece == 0,
            linked: stored.map(|r| Linked {
                href: recipe_path(r.recipe_id),
                version: r.version.map_or_else(String::new, |(_, n)| {
                    t_with(state, "product-recipe-version", &[("n", n.to_string())])
                }),
            }),
            bake_loss: bake_loss_pct(product.dough_g_per_piece, product.unit_weight_g)
                .map(|pct| t_with(state, "product-bake-loss", &[("pct", pct.to_string())]))
                .unwrap_or_default(),
        })
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

/// (dough − weight) ÷ dough in whole percent, half up; `None` unless both are above 0 and
/// the piece weighs no more than its dough.
fn bake_loss_pct(dough: i32, weight: i32) -> Option<i64> {
    if dough <= 0 || weight <= 0 || weight > dough {
        return None;
    }
    let dough = i64::from(dough);
    let lost = 100 * (dough - i64::from(weight));
    Some((2 * lost + dough).div_euclid(2 * dough))
}

/// The approval as the detail page shows it.
pub struct ApprovalView {
    pub approved: bool,
    pub text: String,
}

/// The header of the detail page.
pub struct Head {
    pub title: String,
    pub subtitle: String,
    pub chips: Vec<Pill>,
}

/// The aside: the allergen approval with its button, and Berekend.
pub struct Aside {
    pub approval: ApprovalView,
    pub approve_href: String,
    pub derived: Vec<(String, String)>,
}

#[derive(Template)]
#[template(path = "staff/products.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    table: Table,
    saved: SavedRow,
    search: SearchBox,
    kitchen_unapproved: bool,
}

#[derive(Template)]
#[template(path = "staff/product_new.html")]
struct NewPage<'a> {
    layout: Layout<'a>,
    form: ProductForm,
    errors: Errors,
    /// Made from a recipe's page: the recipe's id, and the line that names it.
    recipe: Option<(String, String)>,
}

struct PhotoSlot {
    name: &'static str,
    label: String,
    edit: Option<PhotoEdit>,
    dialog: String,
    remove: String,
}

#[derive(Template)]
#[template(path = "staff/product.html")]
struct DetailPage<'a> {
    showcase: catalog::showcase::Showcase,
    photo_slots: [PhotoSlot; 2],
    showcase_error: String,
    layout: Layout<'a>,
    head: Head,
    v: FieldsView,
    aside: Aside,
    delete: InlineDelete,
    /// The quiet links at the bottom: label details, and the cost price for those who may
    /// see costs (else empty).
    labels_href: String,
    costing_href: String,
    saved: bool,
    /// Why the approval must be given again after a plain post, or empty.
    recheck: String,
}

/// One field after a save: the field, and on success the header, the approval and
/// Berekend out of band; on a refusal the field as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/product_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    saved: Option<(Head, Aside)>,
    toast: String,
    toast_tone: &'static str,
    toast_id: String,
    toast_href: String,
}

#[derive(Template)]
#[template(path = "staff/product_approve.html")]
struct ApprovePage<'a> {
    layout: Layout<'a>,
    name: String,
    action: String,
    back: String,
    allergens: Vec<&'static str>,
    ingredient_text: String,
    current_list: Option<Vec<Listed>>,
    revision: i64,
    changed: bool,
    computed: Option<ComputedView>,
    uncomputable: bool,
    computed_only: bool,
}

/// Values computed from a recipe or batch, with what their approval form sends back.
pub struct ComputedView {
    pub source: String,
    pub allergens: Vec<&'static str>,
    pub ingredients: Vec<Listed>,
    /// The list in pre-order for the form's hidden fields.
    pub entries: Vec<FlatEntry>,
    pub same: bool,
    pub action: String,
}

impl ComputedView {
    pub(super) fn new(
        source: String,
        computed: &ComputedAllergens,
        same: bool,
        action: String,
    ) -> Self {
        Self {
            source,
            allergens: codes(&computed.allergens),
            ingredients: listed(&computed.ingredients),
            entries: computed.ingredients.flat(),
            same,
            action,
        }
    }
}

/// The values an approval form sent back; `None` when the names, marks and depths do not
/// form a list.
pub(super) fn reviewed_computed(fields: &Fields) -> Option<ComputedAllergens> {
    let names: Vec<&str> = fields.all("ingredient").collect();
    let marks: Vec<&str> = fields.all("vet").collect();
    let depths: Vec<&str> = fields.all("diepte").collect();
    if names.len() != marks.len() || names.len() != depths.len() {
        return None;
    }
    let entries = names
        .into_iter()
        .zip(marks)
        .zip(depths)
        .map(|((name, mark), depth)| {
            Some(FlatEntry {
                name: name.to_owned(),
                emphasised: mark == "1",
                depth: depth.parse().ok()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ComputedAllergens {
        allergens: fields
            .all("allergens")
            .filter_map(|code| code.parse().ok())
            .collect(),
        ingredients: IngredientList::from_flat(entries)?,
    })
}

pub(super) fn product_path(id: ProductId) -> String {
    format!("/staff/products/{}", id.get())
}

async fn approval_view(state: &AppState, product: &Product) -> Step<ApprovalView> {
    let missing = match product.approval_cleared {
        None => "product-not-approved",
        Some(catalog::ApprovalCleared::Recipe) => "product-approval-cleared-recipe",
        Some(catalog::ApprovalCleared::Ingredient) => "product-approval-cleared-ingredient",
    };
    approval_text(state, product.approval, missing).await
}

/// Who approved and when, or `missing` when nobody has.
pub(super) async fn approval_text(
    state: &AppState,
    approval: Option<catalog::Approval>,
    missing: &str,
) -> Step<ApprovalView> {
    let Some(approval) = approval else {
        return Ok(ApprovalView {
            approved: false,
            text: t(state, missing),
        });
    };
    let by = auth::staff::find(&state.pool, approval.by)
        .await
        .map_err(|error| fail(state, &error))?
        .map_or_else(|| approval.by.get().to_string(), |staff| staff.name);
    let at = i18n::Amsterdam::new().local(approval.at);
    Ok(ApprovalView {
        approved: true,
        text: super::t_with(
            state,
            "product-approved-by",
            &[
                ("name", by),
                ("date", state.staff_i18n.long_date(at.date())),
                ("time", i18n::time(at.time())),
            ],
        ),
    })
}

fn catalog_error(state: &AppState, error: &catalog::Error) -> Response {
    match error {
        catalog::Error::NotFound => not_found(state),
        other => fail(state, other),
    }
}

async fn load(state: &AppState, raw_id: &str) -> Step<Product> {
    let id = ProductId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    products::get(&mut conn, id)
        .await
        .map_err(|e| catalog_error(state, &e).into())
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
    run_list(&state, &staff, &session, &flash, &deleted, &search)
        .await
        .unwrap_or_else(Rejection::into_response)
}

async fn run_list(
    state: &AppState,
    staff: &Staff,
    session: &Session,
    flash: &Flash,
    deleted: &ListFlash,
    search: &Search,
) -> Outcome {
    require(state, staff, Permission::EditAllergens)?;
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let all = products::list_all(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let kitchen = catalog::company::kitchen_may_contain(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let recipe_of = recipes::recipes::product_recipes(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let margins = if staff.0.role.can(Permission::Costing) {
        let threshold = catalog::company::margin_threshold(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        let today = recipes::prices::today(state.clock.as_ref());
        Some(
            recipes::margin::margins(&mut conn, &all, today, threshold)
                .await
                .map_err(|e| fail(state, &e))?,
        )
    } else {
        None
    };
    let margin_of = |id: ProductId| {
        margins
            .iter()
            .flatten()
            .find(|m| m.standard.product.product_id == id)
    };
    let yes_no = |b: bool| t(state, if b { "form-yes" } else { "form-no" });
    let mut head = vec![Cell::text(t(state, "product-name"))];
    if margins.is_some() {
        head.push(Cell::number(t(state, "costing-col-per-piece")));
    }
    head.extend(costing::sale_price_heads(state));
    head.extend([
        Cell::number(t(state, "product-vat")),
        Cell::text(t(state, "product-sold-online")),
        Cell::text(t(state, "product-active")),
        Cell::text(t(state, "product-allergen-status")),
        Cell::text(t(state, "product-recipe")).secondary(),
    ]);
    if margins.is_some() {
        head.extend(costing::margin_heads(state));
    }
    let table = Table {
        id: "producten".to_owned(),
        caption: t(state, "products-caption"),
        head,
        rows: all
            .iter()
            .filter(|p| search.matches(&[&p.name_nl]))
            .map(|p| {
                let costs = margin_of(p.id);
                let margin = costs.map(|m| &m.margin);
                let mut row = vec![costing::name_cell(
                    p.name_nl.clone(),
                    product_path(p.id),
                    margin,
                )];
                if margins.is_some() {
                    row.push(costs.map_or_else(
                        || Cell {
                            numeric: true,
                            ..Cell::muted(t(state, "margin-unknown"))
                        },
                        |m| costing::per_piece_cell(state, &m.standard),
                    ));
                }
                row.extend(costing::sale_price_cells(p));
                row.extend([
                    Cell::number(format!("{}%", p.vat_rate.percent())),
                    Cell::text(yes_no(p.sold_online)),
                    Cell::text(yes_no(p.active)),
                    Cell::text(t(
                        state,
                        if p.approval.is_some() {
                            "product-approved"
                        } else {
                            "product-not-approved"
                        },
                    )),
                    recipe_of.get(&p.id).map_or_else(
                        || Cell::text(String::new()),
                        |(id, name)| {
                            Cell::link(name.clone(), format!("/staff/recipes/{}", id.get()))
                        },
                    ),
                ]);
                if margins.is_some() {
                    match margin {
                        Some(m) => row.extend(costing::margin_cells(state, m)),
                        None => {
                            row.extend([Cell::number(String::new()), Cell::text(String::new())])
                        }
                    }
                }
                row
            })
            .collect(),
    };
    let saved = if deleted.verwijderd.is_some() {
        SavedRow {
            text: t(state, "product-deleted"),
            href: String::new(),
        }
    } else {
        flash.row(state, &table, |id| product_path(ProductId::new(id)))
    };
    Ok(pages::render(
        state,
        StatusCode::OK,
        &ListPage {
            layout: layout(state, session).await?,
            search: search.view(state, LIST, table.rows.len()),
            table,
            saved,
            kitchen_unapproved: kitchen.approval.is_none(),
        },
    ))
}

async fn render_new(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    form: ProductForm,
    errors: Errors,
    recipe: Option<(String, String)>,
) -> Outcome {
    Ok(pages::render(
        state,
        status,
        &NewPage {
            layout: layout(state, session).await?,
            form,
            errors,
            recipe,
        },
    ))
}

/// `?recept=<id>`: Nieuw from a recipe's page, which links the new product to it.
#[derive(Debug, Default, Deserialize)]
pub struct NewQuery {
    recept: Option<String>,
}

/// The recipe a new product is made from; `None` when there is no such recipe.
async fn source_recipe(state: &AppState, raw: &str) -> Step<Option<recipes::Recipe>> {
    let Ok(id) = raw.parse::<i64>() else {
        return Ok(None);
    };
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    match recipe_store::get(&mut conn, RecipeId::new(id)).await {
        Ok(recipe) => Ok(Some(recipe)),
        Err(recipes::Error::NotFound) => Ok(None),
        Err(error) => Err(fail(state, &error).into()),
    }
}

fn source_line(state: &AppState, raw: &str, recipe: &recipes::Recipe) -> (String, String) {
    let text = t_with(
        state,
        "product-new-from-recipe",
        &[("recipe", recipe.name.clone())],
    );
    (raw.to_owned(), text)
}

pub async fn new_form(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(query): Query<NewQuery>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let mut form = ProductForm::empty();
        let mut line = None;
        if let Some(raw) = query.recept.as_deref() {
            require(&state, &staff, Permission::Production)?;
            let recipe = source_recipe(&state, raw)
                .await?
                .ok_or_else(|| not_found(&state))?;
            form.name.clone_from(&recipe.name);
            form.dough_weight = recipe
                .dough_g_per_piece
                .map(|g| g.to_string())
                .unwrap_or_default();
            line = Some(source_line(&state, raw, &recipe));
        }
        render_new(
            &state,
            &session,
            StatusCode::OK,
            form,
            Errors::default(),
            line,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Nieuw: creates the product and opens its page, which focuses the price. From a recipe's
/// page it links the product to that recipe in the same transaction.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let raw = fields.text("recept");
        let source = if raw.is_empty() {
            None
        } else {
            require(&state, &staff, Permission::Production)?;
            Some(source_recipe(&state, raw).await?)
        };
        let line = source
            .as_ref()
            .and_then(Option::as_ref)
            .map(|recipe| source_line(&state, raw, recipe));
        let mut form = ProductForm::empty();
        form.take(Field::Name, &fields);
        form.take(Field::UnitWeight, &fields);
        if source.is_some() {
            form.take(Field::DoughWeight, &fields);
        }
        let mut checked = form.validate_new(&state);
        if matches!(source, Some(None)) {
            let mut errors = checked.err().unwrap_or_default();
            errors.add("recipe", t(&state, "product-error-recipe-gone"));
            checked = Err(errors);
        }
        let input = match checked {
            Ok(input) => input,
            Err(errors) => {
                return render_new(
                    &state,
                    &session,
                    invalid_status(&headers),
                    form,
                    errors,
                    line,
                )
                .await;
            }
        };
        let mut tx = state.pool.begin().await.map_err(|e| fail(&state, &e))?;
        let product = products::create(&mut tx, &input)
            .await
            .map_err(|e| fail(&state, &e))?;
        if let Some(Some(recipe)) = &source {
            match recipe_store::link_product(&mut tx, recipe.id, product.id).await {
                Ok(()) => {}
                Err(recipes::Error::NotFound) => {
                    drop(tx);
                    let mut errors = Errors::default();
                    errors.add("recipe", t(&state, "product-error-recipe-gone"));
                    return render_new(
                        &state,
                        &session,
                        invalid_status(&headers),
                        form,
                        errors,
                        line,
                    )
                    .await;
                }
                Err(error) => return Err(fail(&state, &error).into()),
            }
        }
        tx.commit().await.map_err(|e| fail(&state, &e))?;
        Ok(redirect(
            &headers,
            format!("{}?nieuw=1", product_path(product.id)),
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn head(state: &AppState, product: &Product) -> Head {
    let mut chips = vec![if product.approval.is_some() {
        Pill {
            text: t(state, "product-approved"),
            tone: "ok",
        }
    } else {
        Pill {
            text: t(state, "product-chip-not-approved"),
            tone: "warn",
        }
    }];
    if !product.active {
        chips.push(Pill {
            text: t(state, "product-chip-inactive"),
            tone: "",
        });
    } else if !product.sold_online {
        chips.push(Pill {
            text: t(state, "product-chip-offline"),
            tone: "",
        });
    }
    Head {
        title: product.name_nl.clone(),
        subtitle: [
            crate::backoffice::money(product.pricing.price_incl().cents()),
            format!("{}%", product.vat_rate.percent()),
            t_with(
                state,
                "product-subtitle-weight",
                &[("grams", product.unit_weight_g.to_string())],
            ),
        ]
        .join(" · "),
        chips,
    }
}

async fn aside(state: &AppState, staff: &Staff, product: &Product) -> Step<Aside> {
    let price_excl = product.vat_rate.net_part(product.pricing.price_incl());
    let mut derived = vec![(
        t(state, "margin-price-excl"),
        crate::backoffice::money(price_excl.cents()),
    )];
    if staff.0.role.can(Permission::Costing) {
        let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
        let threshold = catalog::company::margin_threshold(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?;
        let today = recipes::prices::today(state.clock.as_ref());
        let margins =
            recipes::margin::margins(&mut conn, std::slice::from_ref(product), today, threshold)
                .await
                .map_err(|e| fail(state, &e))?;
        if let Some(m) = margins.first() {
            derived.push((
                t(state, "margin-percent"),
                costing::margin_pct(&m.margin).unwrap_or_else(|| t(state, "margin-unknown")),
            ));
            derived.push((
                t(state, "margin-col-health"),
                t(state, costing::health_message(m.margin.health())),
            ));
        }
    }
    Ok(Aside {
        approval: approval_view(state, product).await?,
        approve_href: format!("{}/approve", product_path(product.id)),
        derived,
    })
}

async fn in_use(state: &AppState, id: ProductId) -> Step<bool> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    products::in_use(&mut conn, id)
        .await
        .map_err(|e| fail(state, &e).into())
}

/// `?herkeuren=recept`: a new recipe took the approval away.
const RECHECK_RECIPE: &str = "recept";

/// `?nieuw=1` after Nieuw, `?verwijderen=1` with the delete question open,
/// `?opgeslagen=1` after an approval, `?herkeuren=1` after a plain post that took the
/// approval away.
#[derive(Debug, Default, Deserialize)]
pub struct DetailQuery {
    photo_error: Option<String>,
    notes_error: Option<String>,
    nieuw: Option<String>,
    verwijderen: Option<String>,
    opgeslagen: Option<String>,
    herkeuren: Option<String>,
}

/// The detail page; `v` holds what the fields show (as stored, or as typed with errors).
async fn render_detail(
    state: &AppState,
    staff: &Staff,
    session: &Session,
    status: StatusCode,
    product: &Product,
    v: FieldsView,
    query: &DetailQuery,
) -> Outcome {
    let path = product_path(product.id);
    let refused = if in_use(state, product.id).await? {
        vec![t(state, "product-delete-in-use")]
    } else {
        Vec::new()
    };
    let (showcase, edits) = {
        let mut conn = state
            .pool
            .acquire()
            .await
            .map_err(|err| fail(state, &err))?;
        let showcase = showcase::for_products(&mut conn, &[product.id])
            .await
            .map_err(|err| catalog_error(state, &err))?
            .remove(&product.id)
            .unwrap_or_default();
        let edits = showcase::photo_edits(&mut conn, product.id)
            .await
            .map_err(|err| catalog_error(state, &err))?;
        (showcase, edits)
    };
    let photo_slots =
        [(Kind::Loaf, "product-loaf"), (Kind::Crumb, "product-crumb")].map(|(kind, label)| {
            let name = kind.slug();
            PhotoSlot {
                name,
                label: t(state, label),
                edit: edits.get(&kind).copied(),
                dialog: format!("remove-{name}"),
                remove: format!("{path}/photos/{name}/remove"),
            }
        });
    Ok(pages::render(
        state,
        status,
        &DetailPage {
            showcase,
            photo_slots,
            showcase_error: if query.photo_error.as_deref() == Some("changed") {
                t(state, "product-photo-changed")
            } else if query.photo_error.is_some() {
                t(state, "product-upload-error")
            } else if query.notes_error.is_some() {
                t(state, "product-tasting-error")
            } else {
                String::new()
            },
            layout: layout(state, session).await?,
            head: head(state, product),
            aside: aside(state, staff, product).await?,
            delete: InlineDelete {
                label: t(state, "product-delete"),
                action: format!("{path}/verwijderen"),
                ask_href: format!("{path}?verwijderen=1"),
                cancel_href: path.clone(),
                confirming: query.verwijderen.is_some(),
                refused,
            },
            labels_href: format!("{path}/etiket"),
            costing_href: if staff.0.role.can(Permission::Costing) {
                costing::product_path(product.id)
            } else {
                String::new()
            },
            saved: query.opgeslagen.is_some(),
            recheck: match query.herkeuren.as_deref() {
                None => String::new(),
                Some(RECHECK_RECIPE) => t(state, "product-recheck-recipe"),
                Some(_) => t(state, "product-recheck"),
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
        let product = load(&state, &id).await?;
        let mut v = FieldsView::new(
            &state,
            &product,
            ProductForm::of(&product),
            Errors::default(),
        )
        .await?;
        if query.nieuw.is_some() {
            v.focus = v.form.first_empty();
        }
        render_detail(
            &state,
            &staff,
            &session,
            StatusCode::OK,
            &product,
            v,
            &query,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The errors a store refusal means; anything else is a 404 or 500.
fn refused(state: &AppState, error: catalog::Error) -> Step<Errors> {
    let mut errors = Errors::default();
    match error {
        catalog::Error::Invalid("name") => errors.add("name", t(state, "product-error-name")),
        catalog::Error::Invalid("unit weight") => {
            errors.add("unit_weight", t(state, "product-error-weight"));
        }
        catalog::Error::Invalid("dough weight") => {
            errors.add("dough_weight", t(state, "product-error-dough-weight"));
        }
        catalog::Error::Invalid("price") => errors.add("price", t(state, "form-error-money")),
        catalog::Error::Price(_) => errors.add("min_price", t(state, "product-error-pwyw")),
        catalog::Error::NotFound => return Err(not_found(state).into()),
        other => return Err(fail(state, &other).into()),
    }
    Ok(errors)
}

/// Links the product to `recipe`, or takes its recipe off, with the rules of the recipe
/// page (ADR 0037): the database clears the allergen approval when the recipe changes.
async fn set_recipe(
    state: &AppState,
    id: ProductId,
    recipe: Option<RecipeId>,
) -> Step<Result<Product, Errors>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let done = match recipe {
        Some(recipe) => recipe_store::link_product(&mut conn, recipe, id).await,
        None => {
            let current = recipes::needs::product_recipes(&mut conn, &[id])
                .await
                .map_err(|e| fail(state, &e))?
                .into_iter()
                .find_map(|p| p.recipe);
            match current {
                Some(current) => {
                    recipe_store::unlink_product(&mut conn, current.recipe_id, id).await
                }
                None => Ok(()),
            }
        }
    };
    match done {
        Ok(()) => products::get(&mut conn, id)
            .await
            .map(Ok)
            .map_err(|e| catalog_error(state, &e).into()),
        Err(recipes::Error::NotFound) => {
            let mut errors = Errors::default();
            errors.add("recipe", t(state, "product-error-recipe"));
            Ok(Err(errors))
        }
        Err(error) => Err(fail(state, &error).into()),
    }
}

/// One field of the detail page (ADR 0056): checked with the same rules as before, then
/// stored on its own. htmx gets the field back, 200 or 422 with a toast; a plain post goes
/// back to the page, or shows it with the error. Approving the allergens is not a field: it
/// stays a button on its own page.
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
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        if field == Field::Recipe {
            require(&state, &staff, Permission::Production)?;
        }
        let before = load(&state, &id).await?;
        let mut form = ProductForm::of(&before);
        form.take(field, &fields);
        let outcome = match form.change(field, &state) {
            Err(errors) => Err(errors),
            Ok(Change::Recipe(recipe)) => set_recipe(&state, before.id, recipe).await?,
            Ok(change) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                match products::change(&mut conn, before.id, |current| change.apply(current)).await
                {
                    Ok(saved) => Ok(saved),
                    Err(error) => Err(refused(&state, error)?),
                }
            }
        };
        match (outcome, is_htmx(&headers)) {
            (Ok(after), false) => {
                let path = product_path(after.id);
                if before.approval.is_some() && after.approval.is_none() {
                    let why = if field == Field::Recipe {
                        RECHECK_RECIPE
                    } else {
                        "1"
                    };
                    return Ok(redirect(&headers, format!("{path}?herkeuren={why}")));
                }
                Ok(redirect(&headers, path))
            }
            (Ok(after), true) => {
                let recheck = before.approval.is_some() && after.approval.is_none();
                let mut shown = ProductForm::of(&after);
                // A long text saves while you type: answer with it as typed, so a space or
                // line break at the end is not taken away mid-word. It is stored trimmed.
                match field {
                    Field::Description => shown.description = form.description,
                    Field::IngredientText => shown.ingredient_text = form.ingredient_text,
                    _ => {}
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::new(&state, &after, shown, Errors::default()).await?,
                    saved: Some((head(&state, &after), aside(&state, &staff, &after).await?)),
                    toast: match (recheck, field) {
                        (false, _) => String::new(),
                        (true, Field::Recipe) => t(&state, "product-recheck-recipe"),
                        (true, _) => t(&state, "product-recheck"),
                    },
                    toast_tone: "",
                    toast_id: "toast-herkeuren".to_owned(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(errors), true) => {
                let error = field
                    .error_keys()
                    .iter()
                    .map(|key| errors.get(key))
                    .find(|message| !message.is_empty())
                    .unwrap_or_default()
                    .to_owned();
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: t_with(
                        &state,
                        "toast-not-saved",
                        &[("field", t(&state, field.label())), ("error", error)],
                    ),
                    toast_tone: "error",
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v: FieldsView::new(&state, &before, form, errors).await?,
                    saved: None,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView::new(&state, &before, form, errors).await?;
                render_detail(
                    &state,
                    &staff,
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

/// "Ja" of the inline delete: only a product nothing names; otherwise the page with the
/// reason (409).
pub async fn delete(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let product = load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let deleted = products::delete(&mut conn, product.id).await;
        drop(conn);
        match deleted {
            Ok(()) => Ok(redirect(&headers, format!("{LIST}?verwijderd=1"))),
            Err(catalog::Error::InUse) => {
                let v = FieldsView::new(
                    &state,
                    &product,
                    ProductForm::of(&product),
                    Errors::default(),
                )
                .await?;
                render_detail(
                    &state,
                    &staff,
                    &session,
                    StatusCode::CONFLICT,
                    &product,
                    v,
                    &DetailQuery::default(),
                )
                .await
            }
            Err(other) => Err(catalog_error(&state, &other).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub(super) fn codes(set: &BTreeSet<Allergen>) -> Vec<&'static str> {
    set.iter().map(|a| a.code()).collect()
}

async fn render_approve(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    product: &Product,
    changed: bool,
) -> Outcome {
    let info = &product.allergen_info;
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let rolled = recipes::rollup::for_product(&mut conn, product.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let uncomputable = rolled.as_ref().is_some_and(|r| r.computed.is_none());
    let computed = rolled.and_then(|rolled| {
        let computed = rolled.computed?;
        let same = computed.allergens == info.allergens
            && product.ingredient_list.as_ref() == Some(&computed.ingredients);
        Some(ComputedView::new(
            t_with(
                state,
                "rollup-source",
                &[
                    ("recipe", rolled.recipe_name),
                    ("n", rolled.version.to_string()),
                ],
            ),
            &computed,
            same,
            format!("{}/approve-computed", product_path(product.id)),
        ))
    });
    Ok(pages::render(
        state,
        status,
        &ApprovePage {
            layout: layout(state, session).await?,
            name: product.name_nl.clone(),
            action: format!("{}/approve", product_path(product.id)),
            back: product_path(product.id),
            allergens: codes(&info.allergens),
            ingredient_text: info.ingredient_text.clone(),
            current_list: product.ingredient_list.as_ref().map(listed),
            revision: product.allergen_revision,
            changed,
            computed,
            uncomputable,
            computed_only: product.has_recipe,
        },
    ))
}

/// Approves the values the recipe computes, when they are still what the page showed
/// (F17). They become the product's allergens and ingredient text.
pub async fn approve_computed(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let product = load(&state, &id).await?;
        let result = match reviewed_computed(&fields) {
            Some(reviewed) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                recipes::rollup::approve_product(
                    &mut conn,
                    product.id,
                    &reviewed,
                    revision(&fields),
                    staff.0.id,
                    state.clock.as_ref(),
                )
                .await
                .map(|_| ())
            }
            None => Err(recipes::Error::AllergensChanged),
        };
        match result {
            Ok(()) => Ok(saved(&headers, &product_path(product.id))),
            Err(recipes::Error::AllergensChanged | recipes::Error::NotFound) => {
                let product = load(&state, &id).await?;
                render_approve(&state, &session, StatusCode::CONFLICT, &product, true).await
            }
            Err(error) => Err(fail(&state, &error).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn approve_form(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let product = load(&state, &id).await?;
        render_approve(&state, &session, StatusCode::OK, &product, false).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Approves exactly the data the page showed: it comes back in hidden fields, and the
/// catalogue refuses it when the product changed in the meantime.
pub async fn approve(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::EditAllergens)?;
        let product = load(&state, &id).await?;
        let reviewed = reviewed(&fields);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result = products::approve_allergens(
            &mut conn,
            product.id,
            &reviewed,
            revision(&fields),
            staff.0.id,
            state.clock.as_ref(),
        )
        .await;
        drop(conn);
        match result {
            Ok(_) => Ok(saved(&headers, &product_path(product.id))),
            Err(catalog::Error::AllergensChanged) => {
                render_approve(&state, &session, StatusCode::CONFLICT, &product, true).await
            }
            Err(catalog::Error::ComputedOnly) => {
                let product = load(&state, &id).await?;
                render_approve(&state, &session, StatusCode::CONFLICT, &product, false).await
            }
            Err(error) => Err(catalog_error(&state, &error).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// A missing or broken revision never matches, so the approval is refused.
fn revision(fields: &Fields) -> i64 {
    fields.raw("revisie").parse().unwrap_or(-1)
}

fn reviewed(fields: &Fields) -> AllergenInfo {
    let set = |name: &str| -> BTreeSet<Allergen> {
        fields
            .all(name)
            .filter_map(|code| code.parse().ok())
            .collect()
    };
    AllergenInfo {
        allergens: set("allergens"),
        ingredient_text: one_newline(fields.raw("ingredient_text")),
    }
}

/// Browsers send line breaks as CRLF; the catalogue keeps LF, so an approval compares equal.
pub(super) fn one_newline(text: &str) -> String {
    text.replace("\r\n", "\n")
}
