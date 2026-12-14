//! The production list (F7), the ingredient needs (F15) and the pickup list (F8) of a bake
//! day, on screen and as PDF.
//! Ticking off on the pickup list uses the same action as the order page (ADR 0016).

use std::sync::Arc;

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::HeaderValue;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, HeaderName};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use bakedays::{BakeDay, Purpose};
use domain::OrderId;
use jiff::civil::Date;
use orders::manage;
use orders::{OrderStatus, PaymentMode};
use production::{IngredientNeeds, PickupList, PickupOrder, ProductionList};
use tower_sessions::Session;

use super::bake_days::{self, day_path};
use super::{
    Flash, Outcome, Rejection, Search, SearchBox, Step, fail, invalid_status, is_htmx, layout,
    not_found, path_id, require, t, t_with,
};
use crate::components::{ApprovedAllergens, Cell, ListedIngredient, Table, listed};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/staff/pickups", get(pickups_by_date))
        .route("/staff/bake-days/{id}/production", get(production_page))
        .route("/staff/bake-days/{id}/production/pdf", get(production_pdf))
        .route("/staff/bake-days/{id}/ingredients", get(needs_page))
        .route("/staff/bake-days/{id}/ingredients/pdf", get(needs_pdf))
        .route("/staff/bake-days/{id}/ingredients/csv", get(needs_csv))
        .route("/staff/bake-days/{id}/pickup-list", get(pickup_page))
        .route("/staff/bake-days/{id}/pickup-list/pdf", get(pickup_pdf))
        .route(
            "/staff/bake-days/{id}/pickup-list/{order}/picked-up",
            post(picked_up),
        )
        .route("/staff/bake-days/{id}/pickup-list/{order}/undo", post(undo))
}

fn production_path(day: &BakeDay) -> String {
    format!("{}/production", day_path(day.id))
}

fn needs_path(day: &BakeDay) -> String {
    format!("{}/ingredients", day_path(day.id))
}

fn pickup_path(day: &BakeDay) -> String {
    format!("{}/pickup-list", day_path(day.id))
}

fn orders_path(day: &BakeDay) -> String {
    format!("{}/orders", day_path(day.id))
}

fn production_error(state: &AppState, error: &production::Error) -> Rejection {
    match error {
        production::Error::BakeDays(bakedays::Error::NotFound) => not_found(state).into(),
        other => fail(state, other).into(),
    }
}

async fn load_production(state: &AppState, raw_id: &str) -> Step<ProductionList> {
    let day = bake_days::load(state, raw_id).await?;
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    production::production_list(&mut conn, day.id)
        .await
        .map_err(|e| production_error(state, &e))
}

async fn load_pickups(state: &AppState, day: &BakeDay) -> Step<PickupList> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    production::pickup_list(&mut conn, day.id)
        .await
        .map_err(|e| production_error(state, &e))
}

fn count(n: u64) -> String {
    crate::backoffice::decimal(i64::try_from(n).unwrap_or(i64::MAX), 0)
}

#[derive(Template)]
#[template(path = "staff/production.html")]
struct ProductionPage<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    pdf: String,
    needs: String,
    table: Table,
}

const fn purpose_text(purpose: Purpose) -> &'static str {
    match purpose {
        Purpose::Freezer => "production-extra-freezer",
        Purpose::SumUp => "production-extra-sumup",
        Purpose::Samples => "production-extra-samples",
        Purpose::Spare => "production-extra-spare",
        Purpose::Other => "production-extra-other",
    }
}

fn production_table(state: &AppState, list: &ProductionList) -> Table {
    let mut head = vec![
        Cell::text(t(state, "production-product")),
        Cell::number(t(state, "production-ordered")),
    ];
    head.extend(Purpose::ALL.map(|p| Cell::number(t(state, purpose_text(p)))));
    head.push(Cell::number(t(state, "production-to-bake")));

    let mut sum = production::Extras::default();
    let mut ordered = 0;
    let mut rows: Vec<Vec<Cell>> = list
        .products
        .iter()
        .map(|p| {
            ordered += p.ordered;
            sum.freezer += p.extras.freezer;
            sum.sumup += p.extras.sumup;
            sum.samples += p.extras.samples;
            sum.spare += p.extras.spare;
            sum.other += p.extras.other;
            let name = p.label(&state.staff_i18n).unwrap_or_else(|error| {
                tracing::error!(%error, "missing text");
                p.name.clone()
            });
            let mut row = vec![Cell::text(name), Cell::number(count(p.ordered))];
            row.extend(Purpose::ALL.map(|purpose| Cell::number(count(p.extras.get(purpose)))));
            row.push(Cell::number(count(p.to_bake())));
            row
        })
        .collect();
    if !rows.is_empty() {
        let mut row = vec![
            Cell::text(t(state, "production-sum")),
            Cell::number(count(ordered)),
        ];
        row.extend(Purpose::ALL.map(|purpose| Cell::number(count(sum.get(purpose)))));
        row.push(Cell::number(count(ordered + sum.total())));
        rows.push(row);
    }
    Table {
        id: "productie".to_owned(),
        caption: t(state, "production-title"),
        head,
        rows,
    }
}

pub async fn production_page(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let list = load_production(&state, &id).await?;
        let path = production_path(&list.day);
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &ProductionPage {
                layout: Layout::new(&state),
                heading: t_with(
                    &state,
                    "lists-production-heading",
                    &[("date", state.staff_i18n.long_date(list.day.date))],
                ),
                back: day_path(list.day.id),
                pdf: format!("{path}/pdf"),
                needs: needs_path(&list.day),
                table: production_table(&state, &list),
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Typst is CPU work, so it runs off the async workers. `i18n` is English for staff lists,
/// Dutch for what goes to customers (ADR 0060).
pub async fn pdf_response<T, E, F>(
    state: &AppState,
    i18n: &Arc<i18n::Translator>,
    list: T,
    file: String,
    render: F,
) -> Outcome
where
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
    F: FnOnce(&T, &i18n::Translator) -> Result<Vec<u8>, E> + Send + 'static,
{
    let i18n = Arc::clone(i18n);
    let bytes = tokio::task::spawn_blocking(move || render(&list, &i18n))
        .await
        .map_err(|e| fail(state, &e))?
        .map_err(|e| fail(state, &e))?;
    Ok((
        StatusCode::OK,
        [
            (CONTENT_TYPE, "application/pdf".to_owned()),
            (CONTENT_DISPOSITION, format!("inline; filename=\"{file}\"")),
            (CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

pub async fn production_pdf(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let list = load_production(&state, &id).await?;
        let file = format!("production-list-{}.pdf", list.day.date);
        pdf_response(
            &state,
            &state.staff_i18n,
            list,
            file,
            production::production_pdf,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

async fn load_needs(state: &AppState, raw_id: &str) -> Step<IngredientNeeds> {
    let day = bake_days::load(state, raw_id).await?;
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    production::ingredient_needs(&mut conn, day.id, state.clock.as_ref())
        .await
        .map_err(|e| production_error(state, &e))
}

#[derive(Template)]
#[template(path = "staff/ingredient_needs.html")]
struct NeedsPage<'a> {
    layout: Layout<'a>,
    heading: String,
    basis: String,
    back: String,
    production: String,
    pdf: String,
    csv: String,
    ingredients: Table,
    doughs: Table,
    builds: Table,
    missing: Table,
}

struct NeedsTables {
    ingredients: Table,
    doughs: Table,
    builds: Table,
    missing: Table,
}

fn needs_tables(
    state: &AppState,
    needs: &IngredientNeeds,
) -> Result<NeedsTables, production::Error> {
    let weight = |grams| production::weight(&state.staff_i18n, grams);
    let any_starter = needs
        .ingredients
        .iter()
        .any(|need| !need.starters.is_empty());
    let mut ingredients = Vec::with_capacity(needs.ingredients.len() + 1);
    for need in &needs.ingredients {
        let mut row = vec![Cell::text(production::needs::need_name(
            &state.staff_i18n,
            need,
        )?)];
        if any_starter {
            row.push(Cell::text(
                production::needs::need_note(&state.staff_i18n, need)?.unwrap_or_default(),
            ));
        }
        row.push(Cell::number(weight(need.grams)?));
        ingredients.push(row);
    }
    if !ingredients.is_empty() {
        let sum = needs.ingredients.iter().map(|need| need.grams).sum();
        let mut row = vec![Cell::text(t(state, "needs-sum"))];
        if any_starter {
            row.push(Cell::text(String::new()));
        }
        row.push(Cell::number(weight(sum)?));
        ingredients.push(row);
    }
    let mut ingredient_head = vec![Cell::text(t(state, "needs-ingredient"))];
    if any_starter {
        ingredient_head.push(Cell::text(t(state, "needs-starter-column")));
    }
    ingredient_head.push(Cell::number(t(state, "needs-amount")));
    let any_loss = needs.doughs.iter().any(|dough| !dough.loss.is_none());
    let mut doughs = Vec::with_capacity(needs.doughs.len());
    for dough in &needs.doughs {
        let products: Vec<String> = dough
            .products
            .iter()
            .map(|p| {
                t_with(
                    state,
                    "needs-dough-product",
                    &[("pieces", count(p.pieces)), ("product", p.name.clone())],
                )
            })
            .collect();
        let mut row = vec![
            Cell::text(production::needs::dough_name(&state.staff_i18n, dough)?),
            Cell::text(products.join(", ")),
        ];
        if any_loss {
            row.push(Cell::text(
                production::needs::loss_note(&state.staff_i18n, dough)?.unwrap_or_default(),
            ));
        }
        row.push(Cell::number(weight(dough.grams.total())?));
        doughs.push(row);
    }
    let mut dough_head = vec![
        Cell::text(t(state, "needs-recipe")),
        Cell::text(t(state, "needs-products")),
    ];
    if any_loss {
        dough_head.push(Cell::text(t(state, "needs-dough-loss-column")));
    }
    dough_head.push(Cell::number(t(state, "needs-amount")));
    let mut builds = Vec::with_capacity(needs.builds.len());
    for build in &needs.builds {
        builds.push(vec![
            Cell::text(production::needs::build_name(&state.staff_i18n, build)?),
            Cell::number(weight(build.build_g())?),
            Cell::number(weight(build.use_g)?),
            Cell::number(weight(build.keep_g())?),
        ]);
    }
    let missing = needs
        .missing
        .iter()
        .map(|m| {
            vec![
                Cell::text(m.name.clone()),
                Cell::number(count(m.pieces)),
                Cell::text(t(state, m.reason.message_id())),
            ]
        })
        .collect();
    Ok(NeedsTables {
        ingredients: Table {
            id: "boodschappen".to_owned(),
            caption: t(state, "needs-title"),
            head: ingredient_head,
            rows: ingredients,
        },
        doughs: Table {
            id: "degen".to_owned(),
            caption: t(state, "needs-doughs"),
            head: dough_head,
            rows: doughs,
        },
        builds: Table {
            id: "aanmaken".to_owned(),
            caption: t(state, "needs-builds"),
            head: vec![
                Cell::text(t(state, "needs-build-preferment")),
                Cell::number(t(state, "needs-build-build")),
                Cell::number(t(state, "needs-build-use")),
                Cell::number(t(state, "needs-build-keep")),
            ],
            rows: builds,
        },
        missing: Table {
            id: "geen-recept".to_owned(),
            caption: t(state, "needs-missing"),
            head: vec![
                Cell::text(t(state, "needs-product")),
                Cell::number(t(state, "needs-pieces")),
                Cell::text(t(state, "needs-reason")),
            ],
            rows: missing,
        },
    })
}

pub async fn needs_page(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let needs = load_needs(&state, &id).await?;
        let tables = needs_tables(&state, &needs).map_err(|e| fail(&state, &e))?;
        let path = needs_path(&needs.day);
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &NeedsPage {
                layout: Layout::new(&state),
                heading: t_with(
                    &state,
                    "lists-needs-heading",
                    &[("date", state.staff_i18n.long_date(needs.day.date))],
                ),
                basis: t(&state, needs.basis.message_id()),
                back: day_path(needs.day.id),
                production: production_path(&needs.day),
                pdf: format!("{path}/pdf"),
                csv: format!("{path}/csv"),
                ingredients: tables.ingredients,
                doughs: tables.doughs,
                builds: tables.builds,
                missing: tables.missing,
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn needs_pdf(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let needs = load_needs(&state, &id).await?;
        let file = format!("shopping-list-{}.pdf", needs.day.date);
        pdf_response(
            &state,
            &state.staff_i18n,
            needs,
            file,
            production::ingredient_needs_pdf,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn needs_csv(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let needs = load_needs(&state, &id).await?;
        let body = production::ingredient_needs_csv(&needs, &state.staff_i18n)
            .map_err(|e| fail(&state, &e))?;
        Ok(super::reports::csv_response(
            &format!("shopping-list-{}.csv", needs.day.date),
            body,
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub struct OrderCard {
    pub anchor: String,
    pub name: String,
    pub erased: bool,
    pub number: String,
    pub link: String,
    pub phone: String,
    pub phone_href: String,
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    /// "Note: …", the customer's note to the baker; empty for none.
    pub note: String,
    pub status: String,
    pub picked_up: bool,
    pub action: String,
    /// `hx-select-oob` of the tick form: the counts a tick changes.
    pub counts: String,
    pub saved: bool,
    pub error: String,
}

pub struct SlotSection {
    pub heading: String,
    /// "12 of 30 picked up", or empty for a slot without orders.
    pub progress: String,
    pub progress_id: String,
    pub orders: Vec<OrderCard>,
}

#[derive(Template)]
#[template(path = "staff/pickup_list.html")]
struct PickupPage<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    pdf: String,
    saved: bool,
    problem: String,
    progress: String,
    search: SearchBox,
    date: Option<String>,
    remaining: bool,
    clear: String,
    slots: Vec<SlotSection>,
    allergens: Vec<ProductAllergens>,
}

/// A product on the list with its approved allergens and ingredients (F17), or `None`
/// while they are not approved.
struct ProductAllergens {
    name: String,
    allergens: Option<ApprovedAllergens>,
    batches: Vec<BatchNotice>,
}

/// A batch of the day whose own allergen data differs from what the product shows.
struct BatchNotice {
    text: String,
    allergens: Vec<&'static str>,
    ingredients: Vec<ListedIngredient>,
}

fn batch_notices(
    state: &AppState,
    list: &PickupList,
    product: domain::ProductId,
) -> Vec<BatchNotice> {
    let mut notices = Vec::new();
    for batch in list.checks.differences.get(&product).into_iter().flatten() {
        let code = batch.code.to_string();
        notices.push(match &batch.computed {
            Some(computed) => BatchNotice {
                text: t_with(state, "pickup-list-batch-differs", &[("code", code)]),
                allergens: computed.allergens.iter().map(|a| a.code()).collect(),
                ingredients: listed(&computed.ingredients),
            },
            None => BatchNotice {
                text: t_with(state, "pickup-list-batch-unweighable", &[("code", code)]),
                allergens: Vec::new(),
                ingredients: Vec::new(),
            },
        });
    }
    notices
}

fn pickup_allergens(state: &AppState, list: &PickupList) -> Vec<ProductAllergens> {
    let mut seen = std::collections::BTreeSet::new();
    list.slots
        .iter()
        .flat_map(|s| &s.orders)
        .flat_map(|o| &o.lines)
        .filter(|line| seen.insert(line.product_id))
        .map(|line| ProductAllergens {
            batches: batch_notices(state, list, line.product_id),
            allergens: list
                .checks
                .approved(line.product_id)
                .and_then(|(product, kitchen)| ApprovedAllergens::from_catalog(product, kitchen)),
            name: line.name.clone(),
        })
        .collect()
}

/// The answer to a tick, shown on that order's card.
struct Answer {
    order: OrderId,
    saved: bool,
    error: String,
}

fn status_text(order: &PickupOrder) -> &'static str {
    match (order.status, order.payment_mode) {
        (OrderStatus::PickedUp, _) => "pickup-list-status-picked-up",
        (OrderStatus::Confirmed, PaymentMode::OnAccount) => "pickup-list-status-on-account",
        (OrderStatus::Paid, _) => "pickup-list-status-paid",
        _ => "pickup-list-status-confirmed",
    }
}

fn progress<'a>(state: &AppState, orders: impl IntoIterator<Item = &'a PickupOrder>) -> String {
    let (done, total) = orders.into_iter().fold((0_u64, 0_u64), |(done, total), o| {
        (done + u64::from(o.picked_up), total + 1)
    });
    if total == 0 {
        return String::new();
    }
    t_with(
        state,
        "pickup-list-progress",
        &[("done", count(done)), ("total", count(total))],
    )
}

fn progress_id(slot: &production::SlotPickups) -> String {
    format!("voortgang-{}", slot.slot.id.get())
}

fn card(
    state: &AppState,
    list: &PickupList,
    suffix: &str,
    counts: &str,
    order: &PickupOrder,
    answer: Option<&Answer>,
) -> Step<OrderCard> {
    let n = order.order_id.get();
    let answer = answer.filter(|a| a.order == order.order_id);
    let phone = order.customer_phone.clone().unwrap_or_default();
    let mut warnings = Vec::new();
    for line in &order.lines {
        warnings.extend(
            list.checks
                .warnings(line.product_id, &line.name, &state.staff_i18n)
                .map_err(|e| fail(state, &e))?,
        );
    }
    Ok(OrderCard {
        anchor: format!("bestelling-{n}"),
        name: super::orders::customer_name(state, order.customer_erased, &order.customer_name),
        erased: order.customer_erased,
        number: order.number.to_string(),
        link: super::orders::order_path(order.order_id),
        phone_href: phone
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '+')
            .collect(),
        phone,
        warnings,
        lines: order
            .lines
            .iter()
            .map(|line| {
                production::line_text(&state.staff_i18n, line).unwrap_or_else(|error| {
                    tracing::error!(%error, "missing text");
                    line.name.clone()
                })
            })
            .collect(),
        note: order
            .note
            .as_ref()
            .map(|note| t_with(state, "pickup-list-note", &[("note", note.clone())]))
            .unwrap_or_default(),
        status: t(state, status_text(order)),
        picked_up: order.picked_up,
        action: format!(
            "{}/{n}/{}{suffix}",
            pickup_path(&list.day),
            if order.picked_up { "undo" } else { "picked-up" }
        ),
        counts: counts.to_owned(),
        saved: answer.is_some_and(|a| a.saved),
        error: answer.map(|a| a.error.clone()).unwrap_or_default(),
    })
}

#[derive(serde::Deserialize, Default)]
pub struct PickupFilter {
    date: Option<String>,
    remaining: Option<String>,
    last: Option<i64>,
}

impl PickupFilter {
    fn date(&self, state: &AppState) -> Step<Option<Date>> {
        self.date
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| super::form::parse_date(s).ok_or_else(|| not_found(state).into()))
            .transpose()
    }

    fn remaining(&self) -> bool {
        self.remaining.as_deref() == Some("ja")
    }

    fn suffix(&self, date: Option<Date>) -> String {
        let mut query = Vec::new();
        if let Some(date) = date {
            query.push(format!("date={date}"));
        }
        if self.remaining() {
            query.push("remaining=ja".to_owned());
        }
        if query.is_empty() {
            String::new()
        } else {
            format!("?{}", query.join("&"))
        }
    }
}

enum Shown<'a> {
    Page { saved: bool, search: &'a Search },
    Tick { answer: Answer, htmx: bool },
}

async fn render_pickups(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    day: Option<&BakeDay>,
    filter: &PickupFilter,
    shown: Shown<'_>,
) -> Outcome {
    let unfiltered = Search::default();
    let (saved, search, answer, htmx) = match shown {
        Shown::Page { saved, search } => (saved, search, None, false),
        Shown::Tick { answer, htmx } => (false, &unfiltered, Some(answer), htmx),
    };
    let date = filter.date(state)?;
    let (lists, path, heading, back, pdf) = if let Some(day) = day {
        let path = pickup_path(day);
        let heading = t_with(
            state,
            "lists-pickup-heading",
            &[("date", state.staff_i18n.long_date(day.date))],
        );
        let pdf = format!("{path}/pdf");
        (
            vec![load_pickups(state, day).await?],
            path,
            heading,
            orders_path(day),
            pdf,
        )
    } else {
        let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
        let date = date.unwrap_or_else(|| state.clock.now_in_bakery().date());
        let lists = production::pickup::pickups_on(&mut conn, date)
            .await
            .map_err(|e| production_error(state, &e))?;
        (
            lists,
            "/staff/pickups".to_owned(),
            t(state, "pickup-list-title"),
            "/staff/orders".to_owned(),
            String::new(),
        )
    };
    let suffix = filter.suffix(date);
    let remaining = filter.remaining();
    let mut all_slots = lists
        .iter()
        .flat_map(|list| list.slots.iter().map(move |slot| (list, slot)))
        .collect::<Vec<_>>();
    all_slots.sort_by_key(|(_, slot)| (slot.slot.starts_at, slot.slot.id));
    let zone = i18n::Amsterdam::new();
    let searching = !search.text().is_empty();
    let mut found = 0;
    let mut slots = Vec::new();
    for (list, slot) in &all_slots {
        let id = progress_id(slot);
        let counts = format!("#voortgang, #{id}");
        let mut orders: Vec<&PickupOrder> = slot
            .orders
            .iter()
            .filter(|o| {
                if remaining
                    && o.picked_up
                    && !answer.as_ref().is_some_and(|a| a.order == o.order_id)
                    && filter.last != Some(o.order_id.get())
                {
                    return false;
                }
                let number = o.number.to_string();
                if o.customer_erased {
                    search.matches(&[&number])
                } else {
                    search.matches(&[&number, &o.customer_name])
                }
            })
            .collect();
        orders.sort_by_key(|o| o.picked_up);
        found += orders.len();
        if (searching || remaining) && orders.is_empty() {
            continue;
        }
        slots.push(SlotSection {
            heading: t_with(
                state,
                "pickup-list-slot",
                &[
                    (
                        "day",
                        state.staff_i18n.short_date(zone.date(slot.slot.starts_at)),
                    ),
                    (
                        "range",
                        zone.time_range(slot.slot.starts_at, slot.slot.ends_at)
                            .unwrap_or_default(),
                    ),
                    ("location", slot.location.clone()),
                ],
            ),
            progress: progress(state, &slot.orders),
            progress_id: id,
            orders: orders
                .into_iter()
                .map(|order| card(state, list, &suffix, &counts, order, answer.as_ref()))
                .collect::<Step<Vec<_>>>()?,
        });
    }
    let shown = |id: OrderId| {
        all_slots
            .iter()
            .flat_map(|(_, s)| &s.orders)
            .any(|o| o.order_id == id)
    };
    let problem = answer
        .filter(|a| !shown(a.order))
        .map(|a| a.error)
        .unwrap_or_default();
    let retarget = htmx && !problem.is_empty();
    let mut allergens = Vec::new();
    for list in &lists {
        allergens.extend(pickup_allergens(state, list));
    }
    let mut response = pages::render(
        state,
        status,
        &PickupPage {
            layout: layout(state, session).await?,
            heading,
            back,
            pdf,
            saved,
            problem,
            progress: progress(state, all_slots.iter().flat_map(|(_, s)| &s.orders)),
            search: search.view(state, &path, found),
            date: date.map(|d| d.to_string()),
            remaining,
            clear: format!("{path}{suffix}"),
            slots,
            allergens,
        },
    );
    if retarget {
        // The order left the list meanwhile, so its card cannot show the refusal.
        let headers = response.headers_mut();
        for name in ["hx-retarget", "hx-reselect"] {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_static("#status"),
            );
        }
        headers.insert(
            HeaderName::from_static("hx-reswap"),
            HeaderValue::from_static("outerHTML"),
        );
    }
    Ok(response)
}

async fn pickups_by_date(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(flash): Query<Flash>,
    Query(search): Query<Search>,
    Query(mut filter): Query<PickupFilter>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::PickupList)?;
        if filter.date.as_deref().is_none_or(str::is_empty) {
            filter.date = Some(state.clock.now_in_bakery().date().to_string());
        }
        render_pickups(
            &state,
            &session,
            StatusCode::OK,
            None,
            &filter,
            Shown::Page {
                saved: flash.saved(),
                search: &search,
            },
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn pickup_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(flash): Query<Flash>,
    Query(search): Query<Search>,
    Query(mut filter): Query<PickupFilter>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::PickupList)?;
        let day = bake_days::load(&state, &id).await?;
        filter.date = None;
        render_pickups(
            &state,
            &session,
            StatusCode::OK,
            Some(&day),
            &filter,
            Shown::Page {
                saved: flash.saved(),
                search: &search,
            },
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn pickup_pdf(
    State(state): State<AppState>,
    staff: Staff,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::PickupList)?;
        let day = bake_days::load(&state, &id).await?;
        let list = load_pickups(&state, &day).await?;
        let file = format!("pickup-list-{}.pdf", day.date);
        pdf_response(
            &state,
            &state.staff_i18n,
            list,
            file,
            production::pickup_pdf,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

#[derive(Clone, Copy)]
enum Tick {
    PickedUp,
    Undo,
}

/// The order, if it belongs to `day`; anything else is a 404.
async fn day_order(state: &AppState, day: &BakeDay, raw_id: &str) -> Step<OrderId> {
    let id = OrderId::new(path_id(state, raw_id)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    match orders::order::get(&mut conn, id).await {
        Ok(order) if order.bake_day_id == day.id => Ok(id),
        Ok(_) | Err(orders::Error::NotFound) => Err(not_found(state).into()),
        Err(error) => Err(fail(state, &error).into()),
    }
}

async fn tick(
    state: AppState,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    (id, order): (String, String),
    what: Tick,
    filter: PickupFilter,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::PickupList)?;
        let day = bake_days::load(&state, &id).await?;
        let order = day_order(&state, &day, &order).await?;
        let date = filter.date(&state)?;
        let scope = date.is_none().then_some(&day);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let clock = state.clock.as_ref();
        let result = match what {
            Tick::PickedUp => manage::mark_picked_up(&mut conn, clock, order, staff.0.id)
                .await
                .map(drop),
            Tick::Undo => orders::undo_picked_up(&mut conn, clock, order, staff.0.id)
                .await
                .map(drop),
        };
        drop(conn);
        let error = match result {
            Ok(()) | Err(orders::Error::WrongStatus(OrderStatus::PickedUp)) => None,
            Err(orders::Error::DayFinal) => Some(t(&state, "staff-order-error-day")),
            Err(orders::Error::WrongStatus(_) | orders::Error::NotPickable(_)) => {
                Some(t(&state, "staff-order-error-status"))
            }
            Err(orders::Error::NotFound) => return Err(not_found(&state).into()),
            Err(error) => return Err(fail(&state, &error).into()),
        };
        match error {
            None if !is_htmx(&headers) => {
                let path = scope.map_or_else(|| "/staff/pickups".to_owned(), pickup_path);
                let suffix = filter.suffix(date);
                let sep = if suffix.is_empty() { '?' } else { '&' };
                let last = if filter.remaining() {
                    format!("&last={}", order.get())
                } else {
                    String::new()
                };
                Ok(Redirect::to(&format!(
                    "{path}{suffix}{sep}opgeslagen=1{last}#bestelling-{}",
                    order.get()
                ))
                .into_response())
            }
            None => {
                let answer = Answer {
                    order,
                    saved: true,
                    error: String::new(),
                };
                render_pickups(
                    &state,
                    &session,
                    StatusCode::OK,
                    scope,
                    &filter,
                    Shown::Tick { answer, htmx: true },
                )
                .await
            }
            Some(error) => {
                let answer = Answer {
                    order,
                    saved: false,
                    error,
                };
                let status = invalid_status(&headers);
                render_pickups(
                    &state,
                    &session,
                    status,
                    scope,
                    &filter,
                    Shown::Tick {
                        answer,
                        htmx: is_htmx(&headers),
                    },
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn picked_up(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(ids): Path<(String, String)>,
    Query(filter): Query<PickupFilter>,
) -> Response {
    tick(state, staff, session, headers, ids, Tick::PickedUp, filter).await
}

pub async fn undo(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(ids): Path<(String, String)>,
    Query(filter): Query<PickupFilter>,
) -> Response {
    tick(state, staff, session, headers, ids, Tick::Undo, filter).await
}
