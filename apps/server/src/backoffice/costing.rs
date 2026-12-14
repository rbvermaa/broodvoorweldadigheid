//! Costing (F16, ADR 0045): ingredient prices with their history, the standard cost per
//! product and the cost and variance of baked batches. Owner only.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use catalog::{Product, products};
use domain::{BatchId, IngredientId, Money, ProductId};
use jiff::ToSpan;
use production::costing::{self, BatchCost};
use recipes::IngredientRole;
use recipes::cost::{
    CostError, CostLine, DoughCost, PieceCost, PriceSource, STANDARD_PIECES, UnitPrice, Variance,
    round_div,
};
use recipes::history::{self, CostChange, CostEvent};
use recipes::margin::{self, Health, Margin, ProductMargin};
use recipes::prices::{self, NewPrice, NoCost, StandardCost};
use recipes::{Ingredient, ingredients};
use serde::Deserialize;
use tower_sessions::Session;

use super::form::{Errors, Fields, parse_date, parse_grams, parse_money};
use super::reports::money;
use super::{
    Outcome, Rejection, Step, fail, is_htmx, layout, not_found, path_id, redirect, require, t,
    t_with,
};
use crate::components::{Cell, Pill, StackedBar, Table, Tone};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

/// How far back the overview lists baked batches.
const BATCH_DAYS: i32 = 60;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/staff/costing", get(overview))
        .route("/staff/costing/ingredients/{id}", get(ingredient_page))
        .route(
            "/staff/costing/ingredients/{id}/veld/{field}",
            post(save_field),
        )
        .route(
            "/staff/costing/ingredients/{id}/preview",
            post(preview_price),
        )
        .route("/staff/costing/products/{id}", get(product_page))
        .route("/staff/costing/batches/{id}", get(batch_page))
}

pub(super) fn ingredient_path(id: IngredientId) -> String {
    format!("/staff/costing/ingredients/{}", id.get())
}

pub(super) fn product_path(id: ProductId) -> String {
    format!("/staff/costing/products/{}", id.get())
}

fn batch_path(id: BatchId) -> String {
    format!("/staff/costing/batches/{}", id.get())
}

/// `€21.37 per 25 kg`, `€3.99 per 750 g`, `€0.95 per kg`.
pub(super) fn as_entered(state: &AppState, price: UnitPrice) -> String {
    let grams = price.weight_g();
    let weight = match grams {
        1000 => t(state, "costing-weight-one-kg"),
        _ if grams.is_multiple_of(1000) => t_with(
            state,
            "costing-weight-kg",
            &[("kg", crate::backoffice::decimal(i64::from(grams / 1000), 0))],
        ),
        _ => t_with(
            state,
            "costing-weight-g",
            &[("grams", crate::backoffice::decimal(i64::from(grams), 0))],
        ),
    };
    t_with(
        state,
        "costing-price-for",
        &[("price", money(price.price())), ("weight", weight)],
    )
}

/// One gram to a thousandth of a cent, `€0.00085`, so cheap ingredients still show.
pub(super) fn per_gram(price: UnitPrice) -> String {
    let millicents = i64::try_from(price.per_gram().get()).unwrap_or(i64::MAX);
    format!("€{}", crate::backoffice::decimal(millicents, 5))
}

/// The price as entered, or where a filled-in price comes from, then per kilo and per gram;
/// "no price" and two empty cells without.
fn price_cells(state: &AppState, price: Option<UnitPrice>) -> [Cell; 3] {
    price.map_or_else(
        || {
            [
                Cell::text(String::new()),
                Cell {
                    numeric: true,
                    ..Cell::muted(t(state, "costing-no-price"))
                },
                Cell::text(String::new()),
            ]
        },
        |p| {
            [
                Cell::text(match p.source() {
                    PriceSource::Entered => as_entered(state, p),
                    PriceSource::Water => t(state, "costing-price-water"),
                    PriceSource::Flour(_) => t(state, "costing-price-from-flour"),
                }),
                Cell::number(money(p.per_kg_cents())),
                Cell::number(per_gram(p)),
            ]
        },
    )
}

fn price_heads(state: &AppState) -> [Cell; 3] {
    [
        Cell::text(t(state, "costing-col-price")).secondary(),
        Cell::number(t(state, "costing-col-per-kg")),
        Cell::number(t(state, "costing-col-per-gram")),
    ]
}

fn grams(value: u64) -> String {
    crate::backoffice::decimal(i64::try_from(value).unwrap_or(i64::MAX), 0)
}

/// Thousandths of a gram as grams with one decimal: `457.6`.
fn milligrams(value: u64) -> String {
    crate::backoffice::decimal(round_div(i128::from(value), 100), 1)
}

/// Millicents ÷ `pieces` as euros to a hundredth of a cent, `€0.4347`, so small lines
/// still show.
fn fine_money(millicents: i128, pieces: i128) -> String {
    format!(
        "€{}",
        crate::backoffice::decimal(round_div(millicents, 10 * pieces), 4)
    )
}

fn missing_text(state: &AppState, cost: &DoughCost) -> Option<String> {
    let names: Vec<&str> = cost.missing().map(|i| i.name.as_str()).collect();
    (!names.is_empty()).then(|| {
        t_with(
            state,
            "costing-missing",
            &[("ingredients", names.join(", "))],
        )
    })
}

const fn no_cost_message(why: NoCost) -> &'static str {
    match why {
        NoCost::NoRecipe => "costing-why-no-recipe",
        NoCost::NoVersion => "costing-why-no-version",
        NoCost::NoLines => "costing-why-no-lines",
        NoCost::NoDough => "costing-why-no-dough",
    }
}

fn recipe_text(state: &AppState, cost: &StandardCost) -> String {
    cost.product
        .recipe
        .as_ref()
        .map_or_else(String::new, |recipe| match recipe.version {
            Some((_, n)) => t_with(
                state,
                "costing-recipe-version",
                &[("recipe", recipe.name.clone()), ("n", n.to_string())],
            ),
            None => recipe.name.clone(),
        })
}

pub(super) fn per_piece_cell(state: &AppState, cost: &StandardCost) -> Cell {
    match (&cost.cost, cost.per_piece()) {
        (_, Some(amount)) => Cell::number(money(amount)),
        (Err(why), None) => Cell {
            numeric: true,
            ..Cell::muted(t(state, no_cost_message(*why)))
        },
        (Ok(_), None) => Cell {
            numeric: true,
            ..Cell::muted(t(state, "costing-why-no-price"))
        },
    }
}

/// The health filters of the overview, with their value in `?marge=`.
const HEALTHS: [(Health, &str); 4] = [
    (Health::Healthy, "gezond"),
    (Health::Thin, "dun"),
    (Health::Negative, "negatief"),
    (Health::Unknown, "onbekend"),
];

/// The overview filtered on one health.
pub(super) fn filtered_path(health: Health) -> String {
    let slug = HEALTHS
        .iter()
        .find(|(h, _)| *h == health)
        .map_or("", |(_, slug)| slug);
    format!("/staff/costing?marge={slug}#marges")
}

pub(super) const fn health_tone(health: Health) -> Option<Tone> {
    match health {
        Health::Healthy => Some(Tone::Ok),
        Health::Thin => Some(Tone::Warn),
        Health::Negative => Some(Tone::Alert),
        Health::Unknown => None,
    }
}

pub(super) const fn health_message(health: Health) -> &'static str {
    match health {
        Health::Healthy => "margin-health-healthy",
        Health::Thin => "margin-health-thin",
        Health::Negative => "margin-health-negative",
        Health::Unknown => "margin-health-unknown",
    }
}

const fn filter_message(health: Health) -> &'static str {
    match health {
        Health::Healthy => "margin-filter-healthy",
        Health::Thin => "margin-filter-thin",
        Health::Negative => "margin-filter-negative",
        Health::Unknown => "margin-filter-unknown",
    }
}

/// `91.6%`; `None` without a cost or for a price of 0.
pub(super) fn margin_pct(margin: &Margin) -> Option<String> {
    margin
        .tenths_pct()
        .map(|tenths| format!("{}%", crate::backoffice::decimal(tenths, 1)))
}

fn health_pill(state: &AppState, health: Health) -> Pill {
    Pill {
        text: t(state, health_message(health)),
        tone: health_tone(health).map_or("", Tone::name),
    }
}

pub(super) fn sale_price_heads(state: &AppState) -> [Cell; 2] {
    [
        Cell::number(t(state, "margin-price-excl")),
        Cell::number(t(state, "costing-col-sale-price")),
    ]
}

pub(super) fn sale_price_cells(product: &Product) -> [Cell; 2] {
    let gross = product.pricing.price_incl();
    [
        Cell::number(money(product.vat_rate.net_part(gross))),
        Cell::number(money(gross)),
    ]
}

pub(super) fn margin_heads(state: &AppState) -> [Cell; 2] {
    [
        Cell::number(t(state, "margin-col-margin")),
        Cell::text(t(state, "margin-col-health")),
    ]
}

/// The margin as a percentage, and its health as a pill.
pub(super) fn margin_cells(state: &AppState, margin: &Margin) -> [Cell; 2] {
    let health = margin.health();
    [
        margin_pct(margin).map_or_else(|| Cell::number(String::new()), Cell::number),
        Cell::pill(t(state, health_message(health)), health_tone(health)),
    ]
}

/// A product's name linking to `href`, with the row edge of its health.
pub(super) fn name_cell(name: String, href: String, margin: Option<&Margin>) -> Cell {
    let cell = Cell::link(name, href);
    match margin.and_then(|m| health_tone(m.health())) {
        Some(tone) => cell.with_edge(tone),
        None => cell,
    }
}

/// One chip per health and "Alle", each with its count.
pub struct Chip {
    pub text: String,
    pub href: String,
    pub on: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct MarginFilter {
    marge: Option<String>,
}

impl MarginFilter {
    /// The health asked for; `None` for all, also for a value it does not know.
    fn health(&self) -> Option<Health> {
        let asked = self.marge.as_deref()?;
        HEALTHS
            .iter()
            .find(|(_, slug)| *slug == asked)
            .map(|(health, _)| *health)
    }
}

/// `rows`: whether each product is active, and its health. A health filter lists only active
/// products, like the Vandaag tile (ADR 0057).
fn chips(state: &AppState, rows: &[(bool, Health)], on: Option<Health>) -> Vec<Chip> {
    let count = |health: Option<Health>| {
        rows.iter()
            .filter(|(active, h)| health.is_none_or(|wanted| *active && *h == wanted))
            .count()
            .to_string()
    };
    [(None, "margin-filter-all")]
        .into_iter()
        .chain(HEALTHS.iter().map(|(h, _)| (Some(*h), filter_message(*h))))
        .map(|(health, message)| Chip {
            text: t_with(state, message, &[("n", count(health))]),
            href: health.map_or_else(|| "/staff/costing#marges".to_owned(), filtered_path),
            on: health == on,
        })
        .collect()
}

#[derive(Template)]
#[template(path = "staff/costing.html")]
struct OverviewPage<'a> {
    layout: Layout<'a>,
    standard_date: String,
    prices: Table,
    chips: Vec<Chip>,
    products: Table,
    filtered: bool,
    batches: Table,
}

async fn overview(
    State(state): State<AppState>,
    staff: Staff,
    Query(filter): Query<MarginFilter>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Costing)?;
        let today = prices::today(state.clock.as_ref());
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = ingredients::list(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let valid = prices::valid_on(&mut conn, today)
            .await
            .map_err(|e| fail(&state, &e))?;
        let filled = prices::prices_on(&mut conn, today)
            .await
            .map_err(|e| fail(&state, &e))?;
        let products = products::list_all(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let threshold = catalog::company::margin_threshold(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let margins = margin::margins(&mut conn, &products, today, threshold)
            .await
            .map_err(|e| fail(&state, &e))?;
        let health = filter.health();
        let health_rows: Vec<(bool, Health)> = margins
            .iter()
            .map(|m| {
                let active = products
                    .iter()
                    .any(|p| p.id == m.standard.product.product_id && p.active);
                (active, m.margin.health())
            })
            .collect();
        let since = today.saturating_sub(BATCH_DAYS.days());
        let baked = costing::baked_since(&mut conn, since)
            .await
            .map_err(|e| fail(&state, &e))?;
        drop(conn);
        let prices = Table {
            id: "prijzen".to_owned(),
            caption: t(&state, "costing-prices-caption"),
            head: [Cell::text(t(&state, "costing-col-ingredient"))]
                .into_iter()
                .chain(price_heads(&state))
                .chain([Cell::text(t(&state, "costing-col-valid-from")).secondary()])
                .collect(),
            rows: all
                .iter()
                .map(|i| {
                    let price = valid.get(&i.id);
                    [Cell::link(i.name.clone(), ingredient_path(i.id))]
                        .into_iter()
                        .chain(price_cells(&state, filled.get(&i.id).copied()))
                        .chain([Cell::date(price.map_or_else(String::new, |p| {
                            state.staff_i18n.compact_date(p.valid_from)
                        }))])
                        .collect()
                })
                .collect(),
        };
        let products = Table {
            id: "producten".to_owned(),
            caption: t(&state, "costing-products-caption"),
            head: vec![
                Cell::text(t(&state, "costing-col-product")),
                Cell::text(t(&state, "costing-col-recipe")).secondary(),
                Cell::number(t(&state, "costing-col-dough")).secondary(),
                Cell::number(t(&state, "costing-col-per-piece")),
            ]
            .into_iter()
            .chain(sale_price_heads(&state))
            .chain(margin_heads(&state))
            .collect(),
            rows: products
                .iter()
                .filter_map(|p| {
                    let m = margins
                        .iter()
                        .find(|m| m.standard.product.product_id == p.id)?;
                    if health.is_some_and(|h| !p.active || m.margin.health() != h) {
                        return None;
                    }
                    let cost = &m.standard;
                    Some(
                        [
                            name_cell(p.name_nl.clone(), product_path(p.id), Some(&m.margin)),
                            Cell::text(recipe_text(&state, cost)),
                            Cell::number(grams(u64::from(cost.product.dough_g_per_piece))),
                            per_piece_cell(&state, cost),
                        ]
                        .into_iter()
                        .chain(sale_price_cells(p))
                        .chain(margin_cells(&state, &m.margin))
                        .collect(),
                    )
                })
                .collect(),
        };
        let batches = Table {
            id: "batches".to_owned(),
            caption: t_with(
                &state,
                "costing-batches-caption",
                &[("days", BATCH_DAYS.to_string())],
            ),
            head: vec![
                Cell::text(t(&state, "costing-col-code")),
                Cell::text(t(&state, "costing-col-bake-date")),
                Cell::text(t(&state, "costing-col-recipe")),
            ],
            rows: baked
                .iter()
                .map(|b| {
                    vec![
                        Cell::link(b.code.to_string(), batch_path(b.id)),
                        Cell::date(state.staff_i18n.compact_date(b.bake_date)),
                        Cell::text(t_with(
                            &state,
                            "costing-recipe-version",
                            &[
                                ("recipe", b.recipe_name.clone()),
                                ("n", b.version.to_string()),
                            ],
                        )),
                    ]
                })
                .collect(),
        };
        Ok::<_, Rejection>(pages::render(
            &state,
            StatusCode::OK,
            &OverviewPage {
                layout: Layout::new(&state),
                standard_date: t_with(
                    &state,
                    "costing-standard-date",
                    &[("date", state.staff_i18n.compact_date(today))],
                ),
                prices,
                chips: chips(&state, &health_rows, health),
                filtered: health.is_some(),
                products,
                batches,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub struct PriceForm {
    pub price: String,
    pub weight_g: String,
    pub valid_from: String,
}

impl PriceForm {
    fn from_fields(fields: &Fields) -> Self {
        Self {
            price: fields.text("price").to_owned(),
            weight_g: fields.text("weight_g").to_owned(),
            valid_from: fields.text("valid_from").to_owned(),
        }
    }

    /// The price and weight in the form; on a problem, its Dutch text per field in
    /// `errors`.
    fn unit_price(&self, state: &AppState, errors: &mut Errors) -> Option<UnitPrice> {
        let cents = parse_money(&self.price).filter(|c| *c <= prices::MAX_PRICE_CENTS);
        if cents.is_none() {
            errors.add("price", t(state, "costing-error-price"));
        }
        let weight = parse_grams(&self.weight_g).filter(|g| (1..=prices::MAX_WEIGHT_G).contains(g));
        if weight.is_none() {
            errors.add("weight_g", t(state, "costing-error-weight"));
        }
        let price = UnitPrice::new(Money::from_cents(cents?), weight?)?;
        if prices::problem(price).is_some() {
            errors.add("weight_g", t(state, "costing-error-per-kg-high"));
            return None;
        }
        Some(price)
    }

    /// What the price comes to per kilo and per gram; else the problem with a field the
    /// owner filled in, or how to get there.
    fn conversion(&self, state: &AppState) -> String {
        let mut errors = Errors::default();
        let price = self.unit_price(state, &mut errors);
        let filled = |field: &str, value: &str| {
            (!value.trim().is_empty() && !errors.get(field).is_empty())
                .then(|| errors.get(field).to_owned())
        };
        match price {
            Some(price) => t_with(
                state,
                "costing-conversion",
                &[
                    ("per_kg", money(price.per_kg_cents())),
                    ("per_gram", per_gram(price)),
                ],
            ),
            None => filled("price", &self.price)
                .or_else(|| filled("weight_g", &self.weight_g))
                .unwrap_or_else(|| t(state, "costing-conversion-empty")),
        }
    }
}

/// What the price field in templates/staff/costing_price_fields.html reads.
pub struct PriceView {
    pub action: String,
    pub preview: String,
    pub form: PriceForm,
    pub errors: Errors,
    pub conversion: String,
}

impl PriceView {
    fn new(state: &AppState, ingredient: IngredientId, form: PriceForm, errors: Errors) -> Self {
        let path = ingredient_path(ingredient);
        Self {
            action: format!("{path}/veld/price"),
            preview: format!("{path}/preview"),
            conversion: if errors.get("price").is_empty() && errors.get("weight_g").is_empty() {
                form.conversion(state)
            } else {
                t(state, "costing-conversion-empty")
            },
            form,
            errors,
        }
    }
}

#[derive(Template)]
#[template(path = "staff/costing_ingredient.html")]
struct IngredientPage<'a> {
    layout: Layout<'a>,
    heading: String,
    history: Table,
    v: PriceView,
}

/// The price field after a save: emptied for the next price, with the history out of
/// band; after a refusal as typed with its error and a toast.
#[derive(Template)]
#[template(path = "staff/costing_price_field.html")]
struct PriceFieldPage<'a> {
    layout: Layout<'a>,
    v: PriceView,
    history: Option<Table>,
    toast: String,
}

async fn load_ingredient(state: &AppState, raw_id: &str) -> Step<Ingredient> {
    let id = IngredientId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    ingredients::get(&mut conn, id).await.map_err(|e| match e {
        recipes::Error::NotFound => not_found(state).into(),
        other => fail(state, &other).into(),
    })
}

async fn price_history(state: &AppState, ingredient: IngredientId) -> Step<Table> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let history = prices::history(&mut conn, ingredient)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    Ok(Table {
        id: "prijshistorie".to_owned(),
        caption: t(state, "costing-history-caption"),
        head: [Cell::text(t(state, "costing-col-valid-from"))]
            .into_iter()
            .chain(price_heads(state))
            .chain([Cell::text(t(state, "costing-col-entered"))])
            .collect(),
        rows: history
            .iter()
            .map(|p| {
                [Cell::date(state.staff_i18n.compact_date(p.valid_from))]
                    .into_iter()
                    .chain(price_cells(state, Some(p.price)))
                    .chain([Cell::text(
                        state
                            .staff_i18n
                            .compact_date(domain::in_bakery_time(p.created_at).date()),
                    )])
                    .collect()
            })
            .collect(),
    })
}

async fn render_ingredient(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    ingredient: &Ingredient,
    form: PriceForm,
    errors: Errors,
) -> Outcome {
    let history = price_history(state, ingredient.id).await?;
    Ok(pages::render(
        state,
        status,
        &IngredientPage {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "costing-ingredient-heading",
                &[("name", ingredient.name.clone())],
            ),
            history,
            v: PriceView::new(state, ingredient.id, form, errors),
        },
    ))
}

async fn ingredient_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Costing)?;
        let ingredient = load_ingredient(&state, &id).await?;
        let today = prices::today(state.clock.as_ref());
        let form = PriceForm {
            price: String::new(),
            weight_g: String::new(),
            valid_from: today.to_string(),
        };
        render_ingredient(
            &state,
            &session,
            StatusCode::OK,
            &ingredient,
            form,
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The page for what is in the form, without saving: htmx swaps in the price per kilo and
/// per gram as the owner types.
async fn preview_price(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Costing)?;
        let ingredient = load_ingredient(&state, &id).await?;
        render_ingredient(
            &state,
            &session,
            StatusCode::OK,
            &ingredient,
            PriceForm::from_fields(&fields),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The price field (ADR 0056): the price, the weight it is for and the date it counts
/// from, which only make sense together. A save appends a price to the history; it never
/// changes one (ADR 0045). htmx gets the field back, emptied for the next price, or 422
/// with a toast; while the price or the weight is still empty there is nothing to save
/// yet (204). A plain post goes back to the page, or shows it with the errors.
async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Costing)?;
        let ingredient = load_ingredient(&state, &id).await?;
        if field != "price" {
            return Err(not_found(&state).into());
        }
        let form = PriceForm::from_fields(&fields);
        let htmx = is_htmx(&headers);
        if htmx && (form.price.is_empty() || form.weight_g.is_empty()) {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let mut errors = Errors::default();
        let price = form.unit_price(&state, &mut errors);
        let valid_from = parse_date(&form.valid_from);
        if valid_from.is_none() {
            errors.add("valid_from", t(&state, "costing-error-valid-from"));
        }
        let (Some(price), Some(valid_from)) = (price, valid_from) else {
            if !htmx {
                return render_ingredient(
                    &state,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &ingredient,
                    form,
                    errors,
                )
                .await;
            }
            let error = ["price", "weight_g", "valid_from"]
                .into_iter()
                .map(|key| errors.get(key))
                .find(|message| !message.is_empty())
                .unwrap_or_default()
                .to_owned();
            let page = PriceFieldPage {
                layout: layout(&state, &session).await?,
                toast: t_with(
                    &state,
                    "toast-not-saved",
                    &[("field", t(&state, "costing-new-price")), ("error", error)],
                ),
                v: PriceView::new(&state, ingredient.id, form, errors),
                history: None,
            };
            return Ok(pages::render(
                &state,
                StatusCode::UNPROCESSABLE_ENTITY,
                &page,
            ));
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        // Enter fires change and then submit; the second sends the same price again.
        let same = prices::history(&mut conn, ingredient.id)
            .await
            .map_err(|e| fail(&state, &e))?
            .into_iter()
            .find(|p| p.valid_from == valid_from)
            .is_some_and(|p| p.price == price);
        if !same {
            prices::add(
                &mut conn,
                state.clock.as_ref(),
                &NewPrice {
                    ingredient_id: ingredient.id,
                    price,
                    valid_from,
                    by: Some(staff.0.id),
                },
            )
            .await
            .map_err(|e| fail(&state, &e))?;
            tracing::info!(
                staff = staff.0.id.get(),
                ingredient = ingredient.id.get(),
                "ingredient price added"
            );
        }
        drop(conn);
        if !htmx {
            return Ok(redirect(&headers, ingredient_path(ingredient.id)));
        }
        let next = PriceForm {
            price: String::new(),
            weight_g: String::new(),
            valid_from: form.valid_from,
        };
        let page = PriceFieldPage {
            layout: layout(&state, &session).await?,
            v: PriceView::new(&state, ingredient.id, next, Errors::default()),
            history: Some(price_history(&state, ingredient.id).await?),
            toast: String::new(),
        };
        Ok(pages::render(&state, StatusCode::OK, &page))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

#[derive(Template)]
#[template(path = "staff/costing_product.html")]
struct ProductPage<'a> {
    layout: Layout<'a>,
    heading: String,
    standard_date: String,
    chips: Vec<Pill>,
    recipe: String,
    why: String,
    missing: Option<String>,
    lines: Option<Table>,
    price_excl: String,
    cost: String,
    amount: String,
    pct: String,
    threshold: String,
    breakdown: Option<StackedBar>,
    /// The cost is known but for missing prices, so the breakdown waits for them.
    priced: bool,
    history: Option<Table>,
    /// A version event in the history has an approximate date (ADR 0059).
    approximate: bool,
}

fn product_lines(state: &AppState, cost: &DoughCost) -> Table {
    let pieces = i128::from(STANDARD_PIECES);
    let mut rows: Vec<Vec<Cell>> = cost
        .lines
        .iter()
        .map(|line: &CostLine| {
            let mut row = vec![
                Cell::text(line.ingredient.name.clone()),
                Cell::number(milligrams(line.grams)),
            ];
            row.extend(price_cells(state, line.price));
            row.push(Cell::number(fine_money(line.cost.get(), pieces)));
            row
        })
        .collect();
    if let Some(total) = cost.total() {
        rows.push(vec![
            Cell::text(t(state, "costing-total")),
            Cell::text(String::new()),
            Cell::text(String::new()),
            Cell::text(String::new()),
            Cell::text(String::new()),
            Cell::number(money(Money::from_cents(round_div(
                total.get(),
                1000 * pieces,
            )))),
        ]);
    }
    Table {
        id: "kostprijs".to_owned(),
        caption: t(state, "costing-product-caption"),
        head: [
            Cell::text(t(state, "costing-col-ingredient")),
            Cell::number(t(state, "costing-col-grams")),
        ]
        .into_iter()
        .chain(price_heads(state))
        .chain([Cell::number(t(state, "costing-col-cost"))])
        .collect(),
        rows,
    }
}

async fn product_page(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Costing)?;
        let id = ProductId::new(path_id(&state, &id)?);
        let today = prices::today(state.clock.as_ref());
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let product = products::get(&mut conn, id).await.map_err(|e| match e {
            catalog::Error::NotFound => Rejection::from(not_found(&state)),
            other => fail(&state, &other).into(),
        })?;
        let threshold = catalog::company::margin_threshold(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let ProductMargin {
            standard: cost,
            margin,
        } = margin::margins(&mut conn, std::slice::from_ref(&product), today, threshold)
            .await
            .map_err(|e| fail(&state, &e))?
            .pop()
            .ok_or_else(|| Rejection::from(not_found(&state)))?;
        let events = history::cost_history(
            &mut conn,
            id,
            today
                .saturating_sub(HISTORY_YEARS.years())
                .tomorrow()
                .unwrap_or(today),
            today,
        )
        .await
        .map_err(|e| fail(&state, &e))?;
        drop(conn);
        let (why, missing, lines, parts) = match &cost.cost {
            Err(why) => (t(&state, no_cost_message(*why)), None, None, None),
            Ok(piece) => (
                String::new(),
                missing_text(&state, &piece.dough),
                Some(product_lines(&state, &piece.dough)),
                breakdown(&state, piece),
            ),
        };
        let approximate = events.iter().flat_map(|e| &e.changes).any(|c| {
            matches!(
                c,
                CostChange::Version {
                    approximate: true,
                    ..
                }
            )
        });
        let unknown = || t(&state, "margin-unknown");
        Ok::<_, Rejection>(pages::render(
            &state,
            StatusCode::OK,
            &ProductPage {
                layout: Layout::new(&state),
                heading: t_with(
                    &state,
                    "costing-product-heading",
                    &[("name", product.name_nl.clone())],
                ),
                standard_date: t_with(
                    &state,
                    "costing-standard-date",
                    &[("date", state.staff_i18n.compact_date(today))],
                ),
                chips: vec![health_pill(&state, margin.health())],
                recipe: recipe_text(&state, &cost),
                why,
                missing,
                lines,
                price_excl: money(margin.price_excl),
                cost: margin.cost.map_or_else(unknown, money),
                amount: margin.amount().map_or_else(unknown, money),
                pct: margin_pct(&margin).unwrap_or_else(|| {
                    if margin.cost.is_some() {
                        t(&state, "margin-percent-none")
                    } else {
                        unknown()
                    }
                }),
                threshold: t_with(
                    &state,
                    "margin-threshold-note",
                    &[("pct", threshold.percent().to_string())],
                ),
                breakdown: parts,
                priced: cost.cost.is_ok(),
                history: (!events.is_empty()).then(|| history_table(&state, &events)),
                approximate,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// How far back the cost history goes.
const HISTORY_YEARS: i64 = 1;

const fn group_message(role: IngredientRole) -> (&'static str, &'static str) {
    match role {
        IngredientRole::Flour => ("flour", "margin-group-flour"),
        IngredientRole::Water => ("water", "margin-group-water"),
        IngredientRole::Starter => ("starter", "margin-group-starter"),
        IngredientRole::Other => ("other", "margin-group-other"),
    }
}

/// The cost of a piece by ingredient group; `None` while an ingredient has no price.
fn breakdown(state: &AppState, piece: &PieceCost) -> Option<StackedBar> {
    let groups = margin::breakdown(piece)?;
    Some(StackedBar::new(
        groups
            .iter()
            .map(|group| {
                let (key, message) = group_message(group.role);
                let text = t_with(
                    state,
                    "margin-breakdown-part",
                    &[
                        ("group", t(state, message)),
                        ("amount", money(group.per_piece)),
                    ],
                );
                (key, group.per_piece.cents(), text)
            })
            .collect(),
    ))
}

fn change_text(state: &AppState, change: &CostChange) -> String {
    match change {
        CostChange::Version { version, .. } => t_with(
            state,
            "margin-history-version",
            &[("n", version.to_string())],
        ),
        CostChange::Price {
            ingredient,
            old,
            new,
        } => t_with(
            state,
            "margin-history-price",
            &[
                ("ingredient", ingredient.name.clone()),
                (
                    "old",
                    old.map_or_else(
                        || t(state, "margin-history-no-price"),
                        |p| money(p.per_kg_cents()),
                    ),
                ),
                ("new", money(new.per_kg_cents())),
            ],
        ),
    }
}

fn amount_cell(state: &AppState, amount: Option<Money>) -> Cell {
    amount.map_or_else(
        || Cell {
            numeric: true,
            ..Cell::muted(t(state, "margin-history-unknown"))
        },
        |a| Cell::number(money(a)),
    )
}

fn difference_cell(state: &AppState, event: &CostEvent) -> Cell {
    Cell::number(event.difference().map_or_else(String::new, |d| {
        let (message, size) = if d.cents() < 0 {
            (
                "margin-history-down",
                Money::from_cents(d.cents().saturating_neg()),
            )
        } else {
            ("margin-history-up", d)
        };
        t_with(state, message, &[("amount", money(size))])
    }))
}

/// The events newest first.
fn history_table(state: &AppState, events: &[CostEvent]) -> Table {
    Table {
        id: "kostprijsgeschiedenis".to_owned(),
        caption: t(state, "margin-history-caption"),
        head: vec![
            Cell::text(t(state, "margin-history-col-date")),
            Cell::text(t(state, "margin-history-col-change")),
            Cell::number(t(state, "margin-history-col-before")),
            Cell::number(t(state, "margin-history-col-after")),
            Cell::number(t(state, "margin-history-col-difference")),
        ],
        rows: events
            .iter()
            .rev()
            .map(|event| {
                vec![
                    Cell::date(state.staff_i18n.compact_date(event.date)),
                    Cell::text(
                        event
                            .changes
                            .iter()
                            .map(|c| change_text(state, c))
                            .collect::<Vec<_>>()
                            .join("; "),
                    ),
                    amount_cell(state, event.before),
                    amount_cell(state, event.after),
                    difference_cell(state, event),
                ]
            })
            .collect(),
    }
}

#[derive(Template)]
#[template(path = "staff/costing_batch.html")]
struct BatchPage<'a> {
    layout: Layout<'a>,
    heading: String,
    facts: String,
    standard_date: String,
    unweighable: bool,
    missing: Option<String>,
    lines: Option<Table>,
    pieces: Table,
    /// Before the actuals: the text saying so; after: the variance or why there is none.
    variance_note: String,
    variance: Option<Table>,
}

fn batch_lines(state: &AppState, cost: &DoughCost, actual: Option<Money>) -> Table {
    let mut rows: Vec<Vec<Cell>> = cost
        .lines
        .iter()
        .map(|line| {
            let mut row = vec![
                Cell::text(line.ingredient.name.clone()),
                Cell::number(grams(line.grams)),
            ];
            row.extend(price_cells(state, line.price));
            row.push(Cell::number(fine_money(line.cost.get(), 1)));
            row
        })
        .collect();
    if let Some(actual) = actual {
        rows.push(vec![
            Cell::text(t(state, "costing-batch-total")),
            Cell::text(String::new()),
            Cell::text(String::new()),
            Cell::text(String::new()),
            Cell::text(String::new()),
            Cell::number(money(actual)),
        ]);
    }
    Table {
        id: "batchkosten".to_owned(),
        caption: t(state, "costing-batch-caption"),
        head: [
            Cell::text(t(state, "costing-col-ingredient")),
            Cell::number(t(state, "costing-col-batch-grams")),
        ]
        .into_iter()
        .chain(price_heads(state))
        .chain([Cell::number(t(state, "costing-col-cost"))])
        .collect(),
        rows,
    }
}

fn variance_table(state: &AppState, v: &Variance) -> Table {
    let rows = [
        ("costing-variance-standard", v.standard),
        ("costing-variance-recipe", v.recipe),
        ("costing-variance-price", v.price),
        ("costing-variance-yield", v.yield_loss),
        ("costing-variance-actual", v.actual),
        ("costing-variance-total", v.total()),
    ]
    .into_iter()
    .map(|(id, amount)| vec![Cell::text(t(state, id)), Cell::number(money(amount))])
    .collect();
    Table {
        id: "afwijking".to_owned(),
        caption: t(state, "costing-variance-caption"),
        head: vec![
            Cell::text(t(state, "costing-col-part")),
            Cell::number(t(state, "costing-col-amount")),
        ],
        rows,
    }
}

fn pieces_table(state: &AppState, cost: &BatchCost) -> Table {
    Table {
        id: "stuks".to_owned(),
        caption: t(state, "costing-batch-per-piece-caption"),
        head: vec![
            Cell::text(t(state, "costing-col-product")),
            Cell::number(t(state, "costing-col-planned")),
            Cell::number(t(state, "costing-col-good")),
            Cell::number(t(state, "costing-col-per-piece")),
        ],
        rows: cost
            .batch
            .outputs
            .iter()
            .map(|o| {
                let good = o
                    .actual_pieces
                    .zip(o.waste_pieces)
                    .map(|(pieces, waste)| pieces.saturating_sub(waste));
                let per_piece = cost
                    .per_piece
                    .iter()
                    .find(|(id, _)| *id == o.product_id)
                    .and_then(|(_, c)| *c);
                vec![
                    Cell::text(o.name.clone()),
                    Cell::number(o.planned_pieces.to_string()),
                    good.map_or_else(|| Cell::muted("–"), |g| Cell::number(g.to_string())),
                    per_piece.map_or_else(|| Cell::muted("–"), |c| Cell::number(money(c))),
                ]
            })
            .collect(),
    }
}

async fn batch_page(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Costing)?;
        let id = BatchId::new(path_id(&state, &id)?);
        let today = prices::today(state.clock.as_ref());
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let cost = costing::batch_cost(&mut conn, id, today)
            .await
            .map_err(|e| match e {
                production::Error::NotFound => Rejection::from(not_found(&state)),
                other => fail(&state, &other).into(),
            })?;
        drop(conn);
        let (variance_note, variance) = match &cost.variance {
            None => (t(&state, "costing-not-baked"), None),
            Some(Ok(v)) => (String::new(), Some(variance_table(&state, v))),
            Some(Err(CostError::MissingPrices(list))) => {
                let names: Vec<&str> = list.iter().map(|i| i.name.as_str()).collect();
                (
                    t_with(
                        &state,
                        "costing-missing",
                        &[("ingredients", names.join(", "))],
                    ),
                    None,
                )
            }
            Some(Err(CostError::NoDough)) => (t(&state, "costing-variance-no-dough"), None),
            Some(Err(CostError::Scale(_))) => (t(&state, "costing-batch-unweighable"), None),
        };
        let b = &cost.batch;
        Ok::<_, Rejection>(pages::render(
            &state,
            StatusCode::OK,
            &BatchPage {
                layout: Layout::new(&state),
                heading: t_with(
                    &state,
                    "costing-batch-heading",
                    &[("code", b.code.to_string())],
                ),
                facts: t_with(
                    &state,
                    "costing-batch-facts",
                    &[
                        ("recipe", b.recipe_name.clone()),
                        ("n", b.version.to_string()),
                        ("date", state.staff_i18n.compact_date(cost.bake_date)),
                    ],
                ),
                standard_date: t_with(
                    &state,
                    "costing-standard-date",
                    &[("date", state.staff_i18n.compact_date(cost.standard_date))],
                ),
                unweighable: cost.dough.is_err(),
                missing: cost
                    .dough
                    .as_ref()
                    .ok()
                    .and_then(|d| missing_text(&state, d)),
                lines: cost
                    .dough
                    .as_ref()
                    .ok()
                    .map(|d| batch_lines(&state, d, cost.actual())),
                pieces: pieces_table(&state, &cost),
                variance_note,
                variance,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_amounts_keep_their_detail() {
        assert_eq!(milligrams(457_627), "457.6");
        assert_eq!(fine_money(43_474, 1), "€0.4347");
        assert_eq!(fine_money(1_072_900, 1), "€10.7290");
        assert_eq!(grams(10_453), "10,453");
    }
}
