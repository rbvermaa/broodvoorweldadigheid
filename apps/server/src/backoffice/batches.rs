//! Batches per bake day (F14a, ADR 0042): batches started by hand, adjusting a batch with grams that recalculate on the server, the lock at mixing and
//! the pieces after baking.

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::BakeDay;
use domain::{BatchId, BatchLineId, IngredientId, ProductId, in_bakery_time};
use i18n::FluentArgs;
use orders::audit::Actor;
use production::batches::{self, Actual, Adjustment, Batch, FlourFrom, LineRef, MixGroup, Status};
use recipes::fine::{self, Exact, Weight};
use recipes::health::{self, Health};
use recipes::schedule::default_start;
use recipes::{Base, Part, Pct, ScaleError, Scaled, ingredient_totals, ingredients};
use tower_sessions::Session;

use super::bake_days::{self, day_path};
use super::form::{
    Errors, Fields, line_kept_or_rounded, line_pct_value, parse_count, parse_pct, pct_text,
};
use super::recipes::method::{MethodView, Shown, load_view};
use super::recipes::{Link, Message, off_text, version_path, weight_text};
use super::{
    Flash, Outcome, Rejection, Step, fail, invalid_status, is_htmx, layout, not_found, path_id,
    require, saved, t, t_with,
};
use crate::components::{Cell, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

mod record;
mod water;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/staff/bake-days/{id}/batches", get(page))
        .route("/staff/bake-days/{id}/batches/new", post(start))
        .route("/staff/bake-days/{id}/batches/mix", post(start_mix))
        .route(
            "/staff/bake-days/{id}/batches/{batch}",
            get(batch_page).post(save),
        )
        .route(
            "/staff/bake-days/{id}/batches/{batch}/preview",
            post(preview),
        )
        .route(
            "/staff/bake-days/{id}/batches/{batch}/lines",
            post(add_line),
        )
        .route("/staff/bake-days/{id}/batches/{batch}/flour", post(flour))
        .route("/staff/bake-days/{id}/batches/{batch}/mixed", post(mixed))
        .route(
            "/staff/bake-days/{id}/batches/{batch}/actuals",
            post(actuals),
        )
        .route(
            "/staff/bake-days/{id}/batches/{batch}/promote",
            post(promote),
        )
        .route(
            "/staff/bake-days/{id}/batches/{batch}/veld/{field}",
            post(record::save_field),
        )
}

fn list_path(day: &BakeDay) -> String {
    format!("{}/batches", day_path(day.id))
}

fn batch_path(day: &BakeDay, id: BatchId) -> String {
    format!("{}/batches/{}", day_path(day.id), id.get())
}

/// Grams as kilograms with up to three decimals: `12.5`.
fn kg_text(grams: u64) -> String {
    let whole = grams / 1000;
    let fraction = format!("{:03}", grams % 1000);
    let fraction = fraction.trim_end_matches('0');
    let whole = crate::backoffice::decimal(i64::try_from(whole).unwrap_or(i64::MAX), 0);
    if fraction.is_empty() {
        whole
    } else {
        format!("{whole}.{fraction}")
    }
}

fn grams_text(grams: u64) -> String {
    crate::backoffice::decimal(i64::try_from(grams).unwrap_or(i64::MAX), 0)
}

const fn status_message(status: Status) -> &'static str {
    match status {
        Status::Planned => "batch-status-planned",
        Status::Adjusted => "batch-status-adjusted",
        Status::Mixed => "batch-status-mixed",
        Status::Baked => "batch-status-baked",
    }
}

fn actor(staff: &Staff) -> Actor {
    Actor::Staff(staff.0.id)
}

fn production_error(state: &AppState, error: &production::Error) -> Rejection {
    match error {
        production::Error::NotFound | production::Error::BakeDays(bakedays::Error::NotFound) => {
            not_found(state).into()
        }
        other => fail(state, other).into(),
    }
}

pub struct ManualForm {
    pub product_id: String,
    pub pieces: String,
}

struct MixForm {
    version_id: i64,
    seen: String,
    heading: String,
    total: String,
    fields: Vec<LineField>,
}

fn mix_stamp(group: &MixGroup) -> String {
    group
        .products
        .iter()
        .map(|p| {
            format!(
                "{}:{}:{}",
                p.product_id.get(),
                p.pieces,
                p.dough_g_per_piece
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn mix_quantities(stamp: &str) -> impl Iterator<Item = &str> {
    stamp
        .split(',')
        .filter_map(|line| line.rsplit_once(':').map(|(id_and_count, _)| id_and_count))
}

fn mix_form(state: &AppState, group: &MixGroup, posted: &Fields, errors: &Errors) -> MixForm {
    let seen = mix_stamp(group);
    let submitted = posted.text("version_id") == group.version_id.get().to_string()
        && mix_quantities(posted.text("seen")).eq(mix_quantities(&seen));
    let mut grams = 0;
    let fields = group
        .products
        .iter()
        .map(|product| {
            grams += u64::from(product.pieces) * u64::from(product.dough_g_per_piece);
            let name = pieces_field(product.product_id);
            let label = t_with(
                state,
                "batches-mix-size",
                &[
                    ("product", product.name.clone()),
                    ("grams", grams_text(u64::from(product.dough_g_per_piece))),
                    ("n", product.pieces.to_string()),
                ],
            );
            LineField {
                label,
                value: if submitted && posted.checked(&name) {
                    posted.text(&name).to_owned()
                } else {
                    product.pieces.to_string()
                },
                error: errors.get(&name).to_owned(),
                name,
            }
        })
        .collect();
    MixForm {
        version_id: group.version_id.get(),
        seen,
        heading: t_with(
            state,
            "batches-mix-heading",
            &[("recipe", group.recipe.clone())],
        ),
        total: t_with(state, "batches-mix-total", &[("kg", kg_text(grams))]),
        fields,
    }
}

#[derive(Template)]
#[template(path = "staff/batches.html")]
struct ListPage<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    saved: bool,
    editable: bool,
    messages: Vec<Message>,
    batches: Option<Table>,
    mixes: Vec<MixForm>,
    mix_action: String,
    mix_error: String,
    products: Vec<SelectOption>,
    manual: ManualForm,
    errors: Errors,
    manual_action: String,
}

#[derive(serde::Deserialize)]
pub struct Prefill {
    product_id: Option<i64>,
}

enum ListAnswer {
    Plain { saved: bool, prefill: Prefill },
    Manual { form: ManualForm, errors: Errors },
    Mix { fields: Fields, errors: Errors },
}

async fn render_list(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    day: &BakeDay,
    answer: ListAnswer,
) -> Outcome {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let list = batches::list(&mut conn, day.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let startable = batches::startable_products(&mut conn, day.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let mut unbatched = batches::unbatched(&mut conn, day.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let groups = batches::mix_groups(&mut conn, day.id)
        .await
        .map_err(|e| production_error(state, &e))?;
    drop(conn);
    let path = list_path(day);
    let mut messages = Vec::new();
    let (mut posted, mut mix_errors) = (Fields::default(), Errors::default());
    let (mut manual, mut errors, mut saved) = (
        ManualForm {
            product_id: String::new(),
            pieces: String::new(),
        },
        Errors::default(),
        false,
    );
    match answer {
        ListAnswer::Plain { saved: s, prefill } => {
            saved = s;
            if let Some((id, _, left)) = unbatched.iter().find(|(id, _, _)| {
                Some(id.get()) == prefill.product_id && startable.iter().any(|(p, _)| p == id)
            }) {
                manual.product_id = id.get().to_string();
                manual.pieces = left.to_string();
            }
        }
        ListAnswer::Manual { form, errors: e } => {
            manual = form;
            errors = e;
        }
        ListAnswer::Mix { fields, errors: e } => {
            posted = fields;
            mix_errors = e;
        }
    }
    let mixes = groups
        .iter()
        .map(|group| mix_form(state, group, &posted, &mix_errors))
        .collect();
    unbatched.retain(|(id, _, _)| {
        !groups
            .iter()
            .any(|g| g.products.iter().any(|p| p.product_id == *id))
    });
    messages.extend(unbatched.into_iter().map(|(id, name, n)| Message {
        kind: "warning",
        text: t_with(
            state,
            "batches-unbatched",
            &[("product", name), ("n", n.to_string())],
        ),
        link: (!day.status.is_final() && startable.iter().any(|(p, _)| *p == id)).then(|| Link {
            href: format!("{path}?product_id={}#start-batch", id.get()),
            label: t(state, "batches-prefill"),
        }),
    }));
    let batches = (!list.is_empty()).then(|| Table {
        id: "batches".to_owned(),
        caption: t(state, "batches-caption"),
        head: vec![
            Cell::text(t(state, "batch-code")),
            Cell::text(t(state, "batch-recipe")),
            Cell::number(t(state, "batch-pieces")),
            Cell::number(t(state, "batch-dough")),
            Cell::text(t(state, "batch-status")),
        ],
        rows: list
            .iter()
            .map(|batch| {
                let pieces: u64 = batch
                    .outputs
                    .iter()
                    .map(|o| u64::from(o.planned_pieces))
                    .sum();
                vec![
                    Cell::link(batch.code.to_string(), batch_path(day, batch.id)),
                    Cell::text(t_with(
                        state,
                        "batch-recipe-version",
                        &[
                            ("name", batch.recipe_name.clone()),
                            ("n", batch.version.to_string()),
                        ],
                    )),
                    Cell::number(pieces.to_string()),
                    Cell::number(t_with(
                        state,
                        "batch-kg",
                        &[("kg", kg_text(batch.dough_g()))],
                    )),
                    Cell::text(t(state, status_message(batch.status))),
                ]
            })
            .collect(),
    });
    let products = startable
        .into_iter()
        .map(|(id, name)| SelectOption {
            value: id.get().to_string(),
            label: name,
            selected: id.get().to_string() == manual.product_id,
        })
        .collect();
    Ok(pages::render(
        state,
        status,
        &ListPage {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "batches-heading",
                &[("date", state.staff_i18n.long_date(day.date))],
            ),
            back: day_path(day.id),
            saved,
            editable: !day.status.is_final(),
            messages,
            batches,
            mixes,
            mix_action: format!("{path}/mix"),
            mix_error: mix_errors.get("mix").to_owned(),
            products,
            manual,
            errors,
            manual_action: format!("{path}/new"),
        },
    ))
}

pub async fn page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(id): Path<String>,
    Query(flash): Query<Flash>,
    Query(prefill): Query<Prefill>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = bake_days::load(&state, &id).await?;
        let answer = ListAnswer::Plain {
            saved: flash.saved(),
            prefill,
        };
        render_list(&state, &session, StatusCode::OK, &day, answer).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn start(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = bake_days::load(&state, &id).await?;
        let form = ManualForm {
            product_id: fields.text("product_id").to_owned(),
            pieces: fields.text("pieces").to_owned(),
        };
        let mut errors = Errors::default();
        let product = form.product_id.parse::<i64>().ok().map(ProductId::new);
        if product.is_none() {
            errors.add("product_id", t(&state, "batches-manual-error-product"));
        }
        let pieces = parse_count(&form.pieces).filter(|n| (1..=batches::MAX_PIECES).contains(n));
        if pieces.is_none() {
            errors.add("pieces", t(&state, "batches-manual-error-pieces"));
        }
        let refuse = |form, errors| ListAnswer::Manual { form, errors };
        let (Some(product), Some(pieces)) = (product, pieces) else {
            let status = invalid_status(&headers);
            return render_list(&state, &session, status, &day, refuse(form, errors)).await;
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result = batches::start_manual(
            &mut conn,
            day.id,
            product,
            pieces,
            actor(&staff),
            state.clock.as_ref(),
        )
        .await;
        drop(conn);
        match result {
            Ok(batch) => Ok(saved(&headers, &batch_path(&day, batch))),
            Err(
                error @ (production::Error::NotFound
                | production::Error::Invalid(_)
                | production::Error::DayFinal),
            ) => {
                let (field, text) = match error {
                    production::Error::DayFinal => ("product_id", "day-final"),
                    production::Error::Invalid("pieces") => {
                        ("pieces", "batches-manual-error-pieces")
                    }
                    _ => ("product_id", "batches-manual-error-recipe"),
                };
                errors.add(field, t(&state, text));
                let status = invalid_status(&headers);
                render_list(&state, &session, status, &day, refuse(form, errors)).await
            }
            Err(error) => Err(production_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn mix_counts(
    state: &AppState,
    group: &MixGroup,
    fields: &Fields,
) -> Result<Vec<(ProductId, u32)>, Errors> {
    let mut errors = Errors::default();
    let mut counts = Vec::new();
    for product in &group.products {
        let name = pieces_field(product.product_id);
        let max = product.pieces.min(batches::MAX_PIECES);
        match parse_count(fields.text(&name)) {
            Some(n) if n <= max && fields.all(&name).count() == 1 => {
                counts.push((product.product_id, n));
            }
            _ => errors.add(
                &name,
                t_with(state, "batches-mix-count", &[("max", max.to_string())]),
            ),
        }
    }
    if !errors.is_empty() {
        errors.add("mix", t(state, "form-has-errors"));
    } else if counts.iter().all(|(_, n)| *n == 0) {
        errors.add("mix", t(state, "batches-mix-empty"));
    } else {
        return Ok(counts);
    }
    Err(errors)
}

pub async fn start_mix(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let day = bake_days::load(&state, &id).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let groups = batches::mix_groups(&mut conn, day.id)
            .await
            .map_err(|e| production_error(&state, &e))?;
        let status = invalid_status(&headers);
        let group = groups.iter().find(|group| {
            fields.all("version_id").count() == 1
                && fields.all("seen").count() == 1
                && fields.text("version_id") == group.version_id.get().to_string()
                && fields.text("seen") == mix_stamp(group)
        });
        let result = if let Some(group) = group {
            let counts = match mix_counts(&state, group, &fields) {
                Ok(counts) => counts,
                Err(errors) => {
                    drop(conn);
                    let answer = ListAnswer::Mix { fields, errors };
                    return render_list(&state, &session, status, &day, answer).await;
                }
            };
            batches::start_mix(
                &mut conn,
                day.id,
                group,
                &counts,
                actor(&staff),
                state.clock.as_ref(),
            )
            .await
        } else {
            Err(production::Error::Invalid("stale"))
        };
        drop(conn);
        match result {
            Ok(batch) => Ok(saved(&headers, &batch_path(&day, batch))),
            Err(
                error @ (production::Error::DayFinal
                | production::Error::NotFound
                | production::Error::Invalid(_)),
            ) => {
                let day = bake_days::load(&state, &id).await?;
                let mut errors = Errors::default();
                let message = match error {
                    production::Error::DayFinal => "day-final",
                    production::Error::Invalid("pieces") => "form-has-errors",
                    _ => "batches-mix-stale",
                };
                errors.add("mix", t(&state, message));
                let answer = ListAnswer::Mix { fields, errors };
                render_list(&state, &session, status, &day, answer).await
            }
            Err(error) => Err(production_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub struct LineField {
    pub name: String,
    pub label: String,
    pub value: String,
    pub error: String,
}

pub struct ActualField {
    pub pieces_name: String,
    pub pieces_label: String,
    pub pieces: String,
    pub waste_name: String,
    pub waste_label: String,
    pub waste: String,
}

pub struct AddForm {
    pub ingredient: String,
    pub pct: String,
    pub reason: String,
    /// The flour line the added flour takes its share from; empty for none.
    pub take_from: String,
}

#[derive(Template)]
#[template(path = "staff/batch.html")]
struct BatchPage<'a> {
    outputs_stamp: Option<String>,
    layout: Layout<'a>,
    heading: String,
    back: String,
    journal: String,
    saved: bool,
    locked: bool,
    editable: bool,
    facts: Table,
    shaping: Table,
    health: Option<Table>,
    flour_warning: String,
    /// The flour lines "Bring flour to 100%" can change; empty when it is not offered.
    flour_lines: Vec<SelectOption>,
    flour_action: String,
    fine: bool,
    lines: Option<Table>,
    totals: Option<Table>,
    builds: Option<Table>,
    dough_note: String,
    messages: Vec<Message>,
    action: String,
    preview: String,
    line_fields: Vec<LineField>,
    piece_fields: Vec<LineField>,
    reason: String,
    reason_error: String,
    has_errors: bool,
    ingredients: Vec<SelectOption>,
    take_from: Vec<SelectOption>,
    add: AddForm,
    add_errors: Errors,
    add_action: String,
    mix_text: String,
    mix_action: String,
    actual_fields: Vec<ActualField>,
    actuals_error: String,
    actuals_action: String,
    promotable: bool,
    promoted: Option<(String, String)>,
    promote_action: String,
    label_links: Vec<(String, String)>,
    method: MethodView,
    /// The bake record (ADR 0072); `v` for its field macros.
    v: record::RecordView,
    last: Option<record::LastTime>,
    /// The water temperature helper (ADR 0072).
    w: water::WaterView,
}

/// What the baker posted, applied to the batch as far as it reads; with the errors of the
/// fields that did not.
struct Posted {
    batch: Batch,
    raw: Vec<(String, String)>,
    errors: Errors,
    reason: String,
}

fn line_field(id: domain::BatchLineId) -> String {
    format!("pct-{}", id.get())
}

fn pieces_field(product: ProductId) -> String {
    format!("pieces-{}", product.get())
}

fn apply(state: &AppState, mut batch: Batch, fields: &Fields) -> Posted {
    let mut raw = Vec::new();
    let mut errors = Errors::default();
    for line in &mut batch.lines {
        let name = line_field(line.id);
        let value = fields.text(&name);
        match parse_pct(value).filter(|p| *p <= recipes::recipes::MAX_LINE_PCT) {
            Some(pct) => line.actual_pct = line_kept_or_rounded(pct, share(line)),
            None => errors.add(&name, t(state, "batch-error-pct")),
        }
        raw.push((name, value.to_owned()));
    }
    for output in &mut batch.outputs {
        let name = pieces_field(output.product_id);
        let value = fields.text(&name);
        match parse_count(value).filter(|n| *n <= batches::MAX_PIECES) {
            Some(n) => output.planned_pieces = n,
            None => errors.add(&name, t(state, "batch-error-pieces")),
        }
        raw.push((name, value.to_owned()));
    }
    let reason = fields.text("reason").to_owned();
    if reason.chars().count() > batches::MAX_REASON_CHARS {
        errors.add("reason", t(state, "batch-error-reason"));
    }
    Posted {
        batch,
        raw,
        errors,
        reason,
    }
}

fn line_name(state: &AppState, line: &Part) -> String {
    match line {
        Part::Ingredient(ingredient) => ingredient.name.clone(),
        Part::Sub(sub) => t_with(
            state,
            "batch-sub",
            &[("name", sub.name.clone()), ("n", sub.version.to_string())],
        ),
    }
}

/// The line as the rounding rules see it (ADR 0053, "Rounding").
fn share(line: &batches::BatchLine) -> recipes::Share {
    recipes::Share {
        pct: line.actual_pct,
        flour: matches!(
            &line.part,
            LineRef::Ingredient(i) if i.role == recipes::IngredientRole::Flour
        ),
    }
}

fn ref_name(state: &AppState, part: &LineRef) -> String {
    match part {
        LineRef::Ingredient(ingredient) => ingredient.name.clone(),
        LineRef::Sub { name, version, .. } => t_with(
            state,
            "batch-sub",
            &[("name", name.clone()), ("n", version.to_string())],
        ),
    }
}

fn sub_rows(
    state: &AppState,
    scaled: &[Scaled<'_>],
    exact: &[Exact],
    depth: usize,
    rows: &mut Vec<Vec<Cell>>,
    fine_shown: &mut bool,
) {
    for (line, exact) in scaled.iter().zip(exact) {
        *fine_shown |= !matches!(fine::weight(line.grams, exact.micrograms), Weight::Grams(_));
        rows.push(vec![
            Cell::text(format!(
                "{}{}",
                "↳ ".repeat(depth),
                line_name(state, &line.line.part)
            )),
            Cell::text(t(state, "batch-line-none")),
            Cell::number(pct_text(line.line.pct)),
            Cell::number(weight_text(state, line.grams, exact.micrograms)),
        ]);
        sub_rows(
            state,
            &line.lines,
            &exact.lines,
            depth + 1,
            rows,
            fine_shown,
        );
    }
}

/// A figure of the formula check, with the recipe's own when it differs.
fn health_row(state: &AppState, label: &str, own: String, recipe: Option<String>) -> Vec<Cell> {
    let recipe = match recipe {
        Some(recipe) if recipe == own => t(state, "batch-health-same"),
        Some(recipe) => recipe,
        None => t(state, "batch-line-none"),
    };
    vec![
        Cell::text(t(state, label)),
        Cell::number(own),
        Cell::number(recipe),
    ]
}

/// Main flour, all flour, hydration and salt of the batch next to its recipe's (ADR 0042,
/// "Formula check"), from the same analysis as the recipe table's footer.
fn health_table(
    state: &AppState,
    own: &Health,
    recipe: Option<&Health>,
    flour_lines: bool,
) -> Table {
    let none = || t(state, "batch-line-none");
    let opt = |pct: Option<Pct>| pct.map_or_else(none, pct_text);
    let mut rows = Vec::new();
    if flour_lines || own.analysis.base == Base::MainFlour {
        rows.push(health_row(
            state,
            "batch-health-main-flour",
            off_text(own.analysis.main_flour),
            recipe.map(|r| off_text(r.analysis.main_flour)),
        ));
    }
    let starter_flour = |h: &Health| h.analysis.total_flour != h.analysis.main_flour;
    let any_starter = starter_flour(own) || recipe.is_some_and(starter_flour);
    if any_starter || own.analysis.base == Base::AllFlour {
        rows.push(health_row(
            state,
            "batch-health-total-flour",
            pct_text(own.analysis.total_flour),
            recipe.map(|r| pct_text(r.analysis.total_flour)),
        ));
    }
    rows.push(health_row(
        state,
        "batch-health-hydration",
        opt(own.analysis.hydration),
        recipe.map(|r| opt(r.analysis.hydration)),
    ));
    if own.salt_of_main.is_some() || recipe.is_some_and(|r| r.salt_of_main.is_some()) {
        rows.push(health_row(
            state,
            "batch-health-salt-main",
            opt(own.salt_of_main),
            recipe.map(|r| opt(r.salt_of_main)),
        ));
    }
    if any_starter && (own.salt_of_all.is_some() || recipe.is_some_and(|r| r.salt_of_all.is_some()))
    {
        rows.push(health_row(
            state,
            "batch-health-salt-all",
            opt(own.salt_of_all),
            recipe.map(|r| opt(r.salt_of_all)),
        ));
    }
    Table {
        id: "deegcontrole".to_owned(),
        caption: t(state, "batch-health-caption"),
        head: vec![
            Cell::text(t(state, "batch-health-figure")),
            Cell::number(t(state, "batch-line-actual")),
            Cell::number(t(state, "batch-line-base")),
        ],
        rows,
    }
}

/// The warning when the batch's own flour is not 100%; empty when it is or the batch has
/// no flour lines of its own, not even at 0%.
fn flour_warning(state: &AppState, health: &Health, flour_lines: bool) -> String {
    let main = health.analysis.main_flour;
    if !(flour_lines || health.analysis.base == Base::MainFlour) || main == Pct::HUNDRED {
        return String::new();
    }
    let id = if main > Pct::HUNDRED {
        "batch-flour-over"
    } else {
        "batch-flour-under"
    };
    t_with(state, id, &[("pct", off_text(main))])
}

/// What the batch page shows of a batch's weights.
#[derive(Default)]
struct Weighed {
    health: Option<Table>,
    /// Main flour is not 100%: what that means; else empty.
    flour_warning: String,
    /// A line shows in tenths of a gram.
    fine: bool,
    lines: Option<Table>,
    totals: Option<Table>,
    /// The preferments with a build extra: build, use in this dough, keep (ADR 0071).
    builds: Option<Table>,
    /// How the dough weight comes about when the batch has a dough loss; else empty.
    dough_note: String,
    messages: Vec<Message>,
}

/// `10,800 g for 12 pieces + 1.5% loss = 10,962 g`; empty for a batch without dough loss.
fn dough_note(state: &AppState, batch: &Batch) -> String {
    if batch.dough_loss.is_none() {
        return String::new();
    }
    let pieces: i64 = batch
        .outputs
        .iter()
        .map(|o| i64::from(o.planned_pieces))
        .sum();
    let mut args = FluentArgs::new();
    args.set("net", grams_text(batch.net_dough_g()));
    args.set("n", pieces);
    args.set("pieces", crate::backoffice::decimal(pieces, 0));
    args.set(
        "pct",
        production::needs::loss_text(&state.staff_i18n, batch.dough_loss),
    );
    args.set("total", grams_text(batch.dough_g()));
    state
        .staff_i18n
        .t("batch-dough-loss", Some(&args))
        .unwrap_or_else(|error| {
            tracing::error!(%error, "missing text");
            "batch-dough-loss".to_owned()
        })
}

fn builds_table(state: &AppState, builds: &[recipes::Build]) -> Option<Table> {
    (!builds.is_empty()).then(|| Table {
        id: "aanmaken".to_owned(),
        caption: t(state, "batch-builds-caption"),
        head: vec![
            Cell::text(t(state, "batch-build-preferment")),
            Cell::number(t(state, "batch-build-build")),
            Cell::number(t(state, "batch-build-use")),
            Cell::number(t(state, "batch-build-keep")),
        ],
        rows: builds
            .iter()
            .map(|build| {
                vec![
                    Cell::text(t_with(
                        state,
                        "batch-sub",
                        &[
                            ("name", build.name.clone()),
                            ("n", build.version.to_string()),
                        ],
                    )),
                    Cell::number(grams_text(build.build_g())),
                    Cell::number(grams_text(build.use_g)),
                    Cell::number(grams_text(build.keep_g())),
                ]
            })
            .collect(),
    })
}

/// The grams table, the totals per ingredient, the preferments to build and any message,
/// for the batch as given.
async fn grams(state: &AppState, batch: &Batch) -> Step<Weighed> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let formula = batches::formula(&mut conn, batch)
        .await
        .map_err(|e| fail(state, &e))?;
    let dough = batch.dough_g();
    let scaled = match formula.scale(dough) {
        Ok(scaled) => scaled,
        Err(ScaleError::Empty(_)) => {
            let message = Message {
                kind: "info",
                text: t(state, "batch-no-lines"),
                link: None,
            };
            return Ok(Weighed {
                messages: vec![message],
                ..Weighed::default()
            });
        }
    };
    let preferments = recipes::build::uses(&scaled);
    let builds = production::needs::builds(&mut conn, [preferments.as_slice()])
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let exact = fine::exact(&formula, dough).unwrap_or_default();
    let own = health::of(&formula).ok();
    let flour_lines = batch.lines.iter().any(|line| share(line).flour);
    let recipe = health::of(&batches::base_formula(batch, &formula)).ok();
    let mut rows = Vec::new();
    let mut fine_shown = false;
    for ((line, scaled), exact) in batch.lines.iter().zip(&scaled).zip(&exact) {
        fine_shown |= !matches!(
            fine::weight(scaled.grams, exact.micrograms),
            Weight::Grams(_)
        );
        let name = ref_name(state, &line.part);
        let name = match line.base_pct {
            None => t_with(state, "batch-line-added", &[("name", name)]),
            Some(_) if line.is_changed() => t_with(state, "batch-line-changed", &[("name", name)]),
            Some(_) => name,
        };
        rows.push(vec![
            Cell::text(name),
            Cell::number(
                line.base_pct
                    .map_or_else(|| t(state, "batch-line-none"), pct_text),
            ),
            Cell::number(pct_text(line.actual_pct)),
            Cell::number(weight_text(state, scaled.grams, exact.micrograms)),
        ]);
        sub_rows(
            state,
            &scaled.lines,
            &exact.lines,
            1,
            &mut rows,
            &mut fine_shown,
        );
    }
    let exact_totals = fine::totals(&formula, &exact);
    let totals = ingredient_totals(&scaled)
        .into_iter()
        .zip(&exact_totals)
        .map(|((ingredient, grams), (_, micrograms))| {
            fine_shown |= !matches!(fine::weight(grams, *micrograms), Weight::Grams(_));
            vec![
                Cell::text(ingredient.name.clone()),
                Cell::number(weight_text(state, grams, *micrograms)),
            ]
        })
        .collect();
    Ok(Weighed {
        health: own
            .as_ref()
            .map(|own| health_table(state, own, recipe.as_ref(), flour_lines)),
        flour_warning: own
            .as_ref()
            .map(|own| flour_warning(state, own, flour_lines))
            .unwrap_or_default(),
        fine: fine_shown,
        lines: Some(Table {
            id: "regels".to_owned(),
            caption: t_with(
                state,
                "batch-lines-caption",
                &[("grams", grams_text(dough))],
            ),
            head: vec![
                Cell::text(t(state, "batch-line")),
                Cell::number(t(state, "batch-line-base")).secondary(),
                Cell::number(t(state, "batch-line-actual")),
                Cell::number(t(state, "batch-line-grams")),
            ],
            rows,
        }),
        totals: Some(Table {
            id: "totalen".to_owned(),
            caption: t(state, "batch-totals-caption"),
            head: vec![
                Cell::text(t(state, "batch-line")),
                Cell::number(t(state, "batch-line-grams")),
            ],
            rows: totals,
        }),
        builds: builds_table(state, &builds),
        dough_note: dough_note(state, batch),
        messages: Vec::new(),
    })
}

enum BatchAnswer {
    Plain {
        saved: bool,
        /// The page's query, for the start time of the instructions.
        query: Fields,
    },
    Adjust(Posted),
    Add {
        form: AddForm,
        errors: Errors,
    },
    Actuals {
        raw: Vec<(String, String)>,
        error: String,
    },
    /// A change the batch refused as it is; the text says why.
    Refused(String),
    /// A bake record field that did not save, without htmx.
    Record {
        form: record::RecordForm,
        errors: Errors,
    },
}

fn posted_or(raw: &[(String, String)], name: &str, fallback: String) -> String {
    raw.iter()
        .find(|(n, _)| n == name)
        .map_or(fallback, |(_, v)| v.clone())
}

/// The percentage and pieces fields, showing what was posted where there is a post.
fn adjust_fields(
    state: &AppState,
    batch: &Batch,
    raw: &[(String, String)],
    errors: Option<&Errors>,
) -> (Vec<LineField>, Vec<LineField>) {
    let error = |name: &str| errors.map(|e| e.get(name).to_owned()).unwrap_or_default();
    let lines = batch
        .lines
        .iter()
        .map(|line| {
            let name = line_field(line.id);
            LineField {
                label: t_with(
                    state,
                    "batch-line-pct",
                    &[("name", ref_name(state, &line.part))],
                ),
                value: posted_or(raw, &name, line_pct_value(share(line))),
                error: error(&name),
                name,
            }
        })
        .collect();
    let pieces = batch
        .outputs
        .iter()
        .map(|output| {
            let name = pieces_field(output.product_id);
            LineField {
                label: t_with(
                    state,
                    "batch-output-pieces",
                    &[("product", size_name(state, output))],
                ),
                value: posted_or(raw, &name, output.planned_pieces.to_string()),
                error: error(&name),
                name,
            }
        })
        .collect();
    (lines, pieces)
}

/// Pieces and waste per product; before anything is recorded the planned pieces and no
/// waste.
fn actual_fields(state: &AppState, batch: &Batch, raw: &[(String, String)]) -> Vec<ActualField> {
    batch
        .outputs
        .iter()
        .map(|output| {
            let id = output.product_id.get();
            let (pieces_name, waste_name) = (format!("actual-{id}"), format!("waste-{id}"));
            let pieces = output.actual_pieces.unwrap_or(output.planned_pieces);
            let waste = output.waste_pieces.unwrap_or(0);
            ActualField {
                pieces_label: t_with(
                    state,
                    "batch-actual-pieces",
                    &[("product", size_name(state, output))],
                ),
                pieces: posted_or(raw, &pieces_name, pieces.to_string()),
                waste_label: t_with(
                    state,
                    "batch-actual-waste",
                    &[("product", size_name(state, output))],
                ),
                waste: posted_or(raw, &waste_name, waste.to_string()),
                pieces_name,
                waste_name,
            }
        })
        .collect()
}

fn size_name(state: &AppState, output: &batches::Output) -> String {
    t_with(
        state,
        "batch-output-size",
        &[
            ("product", output.name.clone()),
            ("grams", grams_text(u64::from(output.dough_g_per_piece))),
        ],
    )
}

fn shaping(state: &AppState, batch: &Batch) -> Table {
    Table {
        id: "batch-shaping".to_owned(),
        caption: t(state, "batch-shaping"),
        head: vec![
            Cell::text(t(state, "batches-manual-product")),
            Cell::number(t(state, "batch-pieces")),
            Cell::number(t(state, "batch-net-dough")),
        ],
        rows: batch
            .outputs
            .iter()
            .map(|output| {
                let net = u64::from(output.dough_g_per_piece) * u64::from(output.planned_pieces);
                vec![
                    Cell::text(size_name(state, output)),
                    Cell::number(output.planned_pieces.to_string()),
                    Cell::number(t_with(state, "batch-kg", &[("kg", kg_text(net))])),
                ]
            })
            .collect(),
    }
}

fn facts(state: &AppState, batch: &Batch, recipe: &recipes::Recipe) -> Table {
    let row = |label: &str, value: String| vec![Cell::text(t(state, label)), Cell::text(value)];
    let mut facts = Table {
        id: "batch".to_owned(),
        caption: t(state, "batch-facts"),
        head: vec![
            Cell::text(t(state, "batch-status")),
            Cell::text(t(state, status_message(batch.status))),
        ],
        rows: vec![
            row(
                "batch-recipe",
                t_with(
                    state,
                    "batch-recipe-version",
                    &[
                        ("name", batch.recipe_name.clone()),
                        ("n", batch.version.to_string()),
                    ],
                ),
            ),
            row(
                "batch-dough",
                t_with(state, "batch-kg", &[("kg", kg_text(batch.dough_g()))]),
            ),
        ],
    };
    if let Some(temperatures) = super::recipes::oven_guidance(state, recipe) {
        facts.rows.push(row("batch-recipe-oven", temperatures));
    }
    facts
}

fn empty_add() -> AddForm {
    AddForm {
        ingredient: String::new(),
        pct: String::new(),
        reason: String::new(),
        take_from: String::new(),
    }
}

/// The batch's flour lines as choices, `selected` chosen; with `zero`, also those at 0%.
fn flour_options(state: &AppState, batch: &Batch, selected: &str, zero: bool) -> Vec<SelectOption> {
    batch
        .lines
        .iter()
        .filter(|line| share(line).flour && (zero || line.actual_pct.thousandths() > 0))
        .map(|line| SelectOption {
            value: line.id.get().to_string(),
            label: t_with(
                state,
                "batch-flour-option",
                &[
                    ("name", ref_name(state, &line.part)),
                    ("pct", pct_text(line.actual_pct)),
                ],
            ),
            selected: line.id.get().to_string() == selected,
        })
        .collect()
}

async fn render_batch(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    day: &BakeDay,
    stored: Batch,
    answer: BatchAnswer,
) -> Outcome {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let all_ingredients = ingredients::list(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let recipe = recipes::recipes::get(&mut conn, stored.recipe_id)
        .await
        .map_err(|e| fail(state, &e))?;
    let promoted = batches::promoted_version(&mut conn, stored.id)
        .await
        .map_err(|e| fail(state, &e))?
        .map(|v| {
            let text = t_with(state, "batch-promoted", &[("n", v.version.to_string())]);
            (text, version_path(v.recipe_id, v.id))
        });
    drop(conn);
    let path = batch_path(day, stored.id);
    let mut saved = false;
    let mut add = (empty_add(), Errors::default());
    let mut actuals = (Vec::new(), String::new());
    let mut adjusting = None;
    let mut refused = None;
    let mut query = Fields::default();
    let mut record_form = None;
    match answer {
        BatchAnswer::Plain { saved: s, query: q } => {
            saved = s;
            query = q;
        }
        BatchAnswer::Adjust(posted) => adjusting = Some(posted),
        BatchAnswer::Add { form, errors } => add = (form, errors),
        BatchAnswer::Actuals { raw, error } => actuals = (raw, error),
        BatchAnswer::Refused(text) => refused = Some(text),
        BatchAnswer::Record { form, errors } => record_form = Some((form, errors)),
    }
    let batch = adjusting.as_ref().map_or(&stored, |p| &p.batch);
    let Weighed {
        health,
        flour_warning,
        fine,
        lines,
        totals,
        builds,
        dough_note,
        mut messages,
    } = grams(state, batch).await?;
    let locked = stored.status.is_locked();
    if locked {
        let text = t(state, "batch-locked");
        messages.insert(
            0,
            Message {
                kind: "info",
                text,
                link: None,
            },
        );
    }
    if let Some(text) = refused {
        messages.insert(
            0,
            Message {
                kind: "error",
                text,
                link: None,
            },
        );
    }
    let (line_fields, piece_fields) = adjust_fields(
        state,
        batch,
        adjusting.as_ref().map_or(&[], |p| p.raw.as_slice()),
        adjusting.as_ref().map(|p| &p.errors),
    );
    let (add, add_errors) = add;
    let editable = !locked && !day.status.is_final();
    let flour_lines = if editable && adjusting.is_none() && !flour_warning.is_empty() {
        flour_options(state, &stored, "", true)
    } else {
        Vec::new()
    };
    let take_from = std::iter::once(SelectOption {
        value: String::new(),
        label: t(state, "batch-add-from-none"),
        selected: add.take_from.is_empty(),
    })
    .chain(flour_options(state, &stored, &add.take_from, false))
    .collect();
    let ingredients = all_ingredients
        .iter()
        .map(|i| SelectOption {
            value: i.id.get().to_string(),
            label: i.name.clone(),
            selected: i.id.get().to_string() == add.ingredient,
        })
        .collect();
    let base = stored.mixed_at.map_or_else(
        || default_start(&state.clock.now_in_bakery()),
        in_bakery_time,
    );
    let method = load_view(
        state,
        stored.recipe_version_id,
        &query,
        &Shown {
            page: path.clone(),
            form: "",
            base: &base,
        },
    )
    .await?;
    let v = record::view(state, day, stored.id, record_form).await?;
    let last = record::last_time(state, stored.id).await?;
    let w = water::view(state, day, &stored, &query, recipe.dough_target).await?;
    let code = stored.code.to_string();
    Ok(pages::render(
        state,
        status,
        &BatchPage {
            outputs_stamp: outputs_stamp(&stored),
            layout: layout(state, session).await?,
            heading: t_with(state, "batch-heading", &[("code", code.clone())]),
            back: list_path(day),
            journal: super::journal::day_path(day.date),
            saved,
            locked,
            editable,
            facts: facts(state, &stored, &recipe),
            shaping: shaping(state, batch),
            health,
            flour_warning,
            flour_lines,
            flour_action: format!("{path}/flour"),
            fine,
            lines,
            totals,
            builds,
            dough_note,
            messages,
            action: path.clone(),
            preview: format!("{path}/preview"),
            line_fields,
            piece_fields,
            reason_error: adjusting
                .as_ref()
                .map(|p| p.errors.get("reason").to_owned())
                .unwrap_or_default(),
            has_errors: adjusting.as_ref().is_some_and(|p| !p.errors.is_empty()),
            reason: adjusting.map(|p| p.reason).unwrap_or_default(),
            ingredients,
            take_from,
            add,
            add_errors,
            add_action: format!("{path}/lines"),
            mix_text: mix_confirmation(state, &stored, code),
            mix_action: format!("{path}/mixed"),
            actual_fields: actual_fields(state, &stored, &actuals.0),
            actuals_error: actuals.1,
            actuals_action: format!("{path}/actuals"),
            promotable: promoted.is_none()
                && stored.lines.iter().any(|l| {
                    l.is_changed() && (l.base_pct.is_some() || l.actual_pct.thousandths() > 0)
                }),
            promoted,
            promote_action: format!("{path}/promote"),
            v,
            last,
            w,
            method,
            label_links: stored
                .outputs
                .iter()
                .map(|o| {
                    (
                        super::batch_labels::path(&path, o.product_id),
                        t_with(state, "label-check-link", &[("product", o.name.clone())]),
                    )
                })
                .chain([(
                    super::label_files::path(&path),
                    t(state, "batch-labels-link"),
                )])
                .collect(),
        },
    ))
}

async fn load_batch(state: &AppState, raw_day: &str, raw_batch: &str) -> Step<(BakeDay, Batch)> {
    let day = bake_days::load(state, raw_day).await?;
    let id = BatchId::new(path_id(state, raw_batch)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let batch = batches::get(&mut conn, id)
        .await
        .map_err(|e| production_error(state, &e))?;
    if batch.bake_day_id != day.id {
        return Err(not_found(state).into());
    }
    Ok((day, batch))
}

pub async fn batch_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path((id, batch)): Path<(String, String)>,
    Query(flash): Query<Flash>,
    Query(query): Query<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch) = load_batch(&state, &id, &batch).await?;
        let answer = if query.checked("stale") {
            BatchAnswer::Refused(t(&state, "batch-error-stale-counts"))
        } else {
            BatchAnswer::Plain {
                saved: flash.saved(),
                query,
            }
        };
        render_batch(&state, &session, StatusCode::OK, &day, batch, answer).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The grams for what is in the form, without saving: htmx swaps in the grams table.
pub async fn preview(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path((id, batch)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch) = load_batch(&state, &id, &batch).await?;
        let posted = apply(&state, batch.clone(), &fields);
        render_batch(
            &state,
            &session,
            StatusCode::OK,
            &day,
            batch,
            BatchAnswer::Adjust(posted),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// A refused change to a mixed batch, or on a finished day: the page with its lock notice.
async fn locked_answer(
    state: &AppState,
    session: &Session,
    headers: &HeaderMap,
    day: &BakeDay,
    raw_batch: BatchId,
) -> Outcome {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let batch = batches::get(&mut conn, raw_batch)
        .await
        .map_err(|e| production_error(state, &e))?;
    drop(conn);
    let status = if headers.contains_key("hx-request") {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };
    render_batch(
        state,
        session,
        status,
        day,
        batch,
        BatchAnswer::Plain {
            saved: false,
            query: Fields::default(),
        },
    )
    .await
}

fn mix_confirmation(state: &AppState, batch: &Batch, code: String) -> String {
    let text = t_with(state, "batch-mix-text", &[("code", code)]);
    if batch.outputs.len() < 2 {
        return text;
    }
    let pieces = batch
        .outputs
        .iter()
        .map(|output| format!("{} × {}", output.planned_pieces, size_name(state, output)))
        .collect::<Vec<_>>()
        .join(", ");
    let saved = t_with(state, "batch-mix-saved", &[("pieces", pieces)]);
    format!("{saved} {text}")
}

fn outputs_stamp(batch: &Batch) -> Option<String> {
    if batch.outputs.len() < 2 {
        return None;
    }
    let outputs = batch.outputs.iter().map(|o| {
        format!(
            "{}:{}:{:?}:{:?}",
            o.product_id.get(),
            o.planned_pieces,
            o.actual_pieces,
            o.waste_pieces
        )
    });
    let lines = batch
        .lines
        .iter()
        .map(|l| format!("{}:{}", l.id.get(), l.actual_pct.thousandths()));
    Some(outputs.chain(lines).collect::<Vec<_>>().join(","))
}

async fn edit_batch(
    state: &AppState,
    session: &Session,
    headers: &HeaderMap,
    raw_day: &str,
    raw_batch: &str,
    fields: &Fields,
) -> Step<(BakeDay, Batch, sqlx::Transaction<'static, sqlx::Postgres>)> {
    let day = bake_days::load(state, raw_day).await?;
    let id = BatchId::new(path_id(state, raw_batch)?);
    let mut tx = state.pool.begin().await.map_err(|e| fail(state, &e))?;
    batches::lock(&mut tx, id)
        .await
        .map_err(|e| production_error(state, &e))?;
    let batch = batches::get(&mut tx, id)
        .await
        .map_err(|e| production_error(state, &e))?;
    if batch.bake_day_id != day.id {
        return Err(not_found(state).into());
    }
    if let Some(stamp) = outputs_stamp(&batch)
        && fields.text("outputs") != stamp
    {
        drop(tx);
        if is_htmx(headers) {
            return Err(
                super::redirect(headers, format!("{}?stale=1", batch_path(&day, id))).into(),
            );
        }
        let answer = BatchAnswer::Refused(t(state, "batch-error-stale-counts"));
        return Err(
            render_batch(state, session, invalid_status(headers), &day, batch, answer)
                .await?
                .into(),
        );
    }
    Ok((day, batch, tx))
}

pub async fn save(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch, mut tx) =
            edit_batch(&state, &session, &headers, &id, &batch, &fields).await?;
        if batch.status.is_locked() || day.status.is_final() {
            drop(tx);
            return locked_answer(&state, &session, &headers, &day, batch.id).await;
        }
        let posted = apply(&state, batch.clone(), &fields);
        if !posted.errors.is_empty() {
            drop(tx);
            let status = invalid_status(&headers);
            return render_batch(
                &state,
                &session,
                status,
                &day,
                batch,
                BatchAnswer::Adjust(posted),
            )
            .await;
        }
        let adjustment = Adjustment {
            lines: posted
                .batch
                .lines
                .iter()
                .map(|l| (l.id, l.actual_pct))
                .collect(),
            pieces: posted
                .batch
                .outputs
                .iter()
                .map(|o| (o.product_id, o.planned_pieces))
                .collect(),
            reason: Some(posted.reason.clone()),
        };
        let result = batches::adjust(
            &mut tx,
            batch.id,
            &adjustment,
            actor(&staff),
            state.clock.as_ref(),
        )
        .await;
        if result.is_ok() {
            tx.commit().await.map_err(|e| fail(&state, &e))?;
        } else {
            drop(tx);
        }
        match result {
            Ok(()) => Ok(saved(&headers, &batch_path(&day, batch.id))),
            Err(production::Error::Invalid("empty")) => {
                let mut posted = posted;
                if let Some(first) = posted.batch.lines.first() {
                    posted
                        .errors
                        .add(&line_field(first.id), t(&state, "batch-error-empty"));
                }
                let status = invalid_status(&headers);
                render_batch(
                    &state,
                    &session,
                    status,
                    &day,
                    batch,
                    BatchAnswer::Adjust(posted),
                )
                .await
            }
            Err(production::Error::Locked) => {
                locked_answer(&state, &session, &headers, &day, batch.id).await
            }
            Err(error) => Err(production_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn add_line(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch) = load_batch(&state, &id, &batch).await?;
        if batch.status.is_locked() || day.status.is_final() {
            return locked_answer(&state, &session, &headers, &day, batch.id).await;
        }
        let form = AddForm {
            ingredient: fields.text("ingredient").to_owned(),
            pct: fields.text("add_pct").to_owned(),
            reason: fields.text("add_reason").to_owned(),
            take_from: fields.text("take_from").to_owned(),
        };
        let mut errors = Errors::default();
        let from = if form.take_from.is_empty() {
            None
        } else {
            let line = form
                .take_from
                .parse::<i64>()
                .ok()
                .map(BatchLineId::new)
                .and_then(|id| batch.lines.iter().find(|line| line.id == id));
            if line.is_none() {
                errors.add("take_from", t(&state, "batch-flour-choose"));
            }
            line
        };
        let ingredient = form.ingredient.parse::<i64>().ok().map(IngredientId::new);
        if ingredient.is_none() {
            errors.add("ingredient", t(&state, "batch-add-error-ingredient"));
        }
        let pct = parse_pct(&form.pct)
            .filter(|p| p.thousandths() > 0 && *p <= recipes::recipes::MAX_LINE_PCT);
        if pct.is_none() {
            errors.add("add_pct", t(&state, "batch-add-error-pct"));
        }
        if form.reason.chars().count() > batches::MAX_REASON_CHARS {
            errors.add("add_reason", t(&state, "batch-error-reason"));
        }
        let (Some(ingredient), Some(pct), true) = (ingredient, pct, errors.is_empty()) else {
            let status = invalid_status(&headers);
            let answer = BatchAnswer::Add { form, errors };
            return render_batch(&state, &session, status, &day, batch, answer).await;
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let flour = ingredients::get(&mut conn, ingredient)
            .await
            .is_ok_and(|found| found.role == recipes::IngredientRole::Flour);
        let pct = recipes::flour::step_for(recipes::Share { pct, flour });
        let result = match from {
            Some(from) => {
                let added = FlourFrom {
                    ingredient,
                    pct,
                    from: from.id,
                };
                let reason = Some(form.reason.as_str());
                batches::add_line_from(
                    &mut conn,
                    batch.id,
                    added,
                    reason,
                    actor(&staff),
                    state.clock.as_ref(),
                )
                .await
            }
            None => {
                batches::add_line(
                    &mut conn,
                    batch.id,
                    ingredient,
                    pct,
                    Some(&form.reason),
                    actor(&staff),
                    state.clock.as_ref(),
                )
                .await
            }
        };
        drop(conn);
        let refused = |errors: Errors, form| {
            let status = invalid_status(&headers);
            let answer = BatchAnswer::Add { form, errors };
            render_batch(&state, &session, status, &day, batch.clone(), answer)
        };
        match result {
            Ok(()) => Ok(saved(&headers, &batch_path(&day, batch.id))),
            Err(production::Error::Invalid("take_from")) => {
                errors.add("take_from", t(&state, "batch-add-error-from"));
                refused(errors, form).await
            }
            Err(production::Error::Invalid("short")) => {
                if let Some(from) = from {
                    let args = [
                        ("name", ref_name(&state, &from.part)),
                        ("pct", pct_text(from.actual_pct)),
                    ];
                    errors.add("add_pct", t_with(&state, "batch-add-error-short", &args));
                }
                refused(errors, form).await
            }
            Err(production::Error::Locked) => {
                locked_answer(&state, &session, &headers, &day, batch.id).await
            }
            Err(production::Error::Invalid("lines")) => {
                errors.add("ingredient", t(&state, "batch-add-error-full"));
                refused(errors, form).await
            }
            Err(production::Error::Recipes(recipes::Error::NotFound)) => {
                errors.add("ingredient", t(&state, "batch-add-error-ingredient"));
                refused(errors, form).await
            }
            Err(error) => Err(production_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Bring flour to 100%": the chosen flour line takes or gives the difference.
pub async fn flour(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch) = load_batch(&state, &id, &batch).await?;
        if batch.status.is_locked() || day.status.is_final() {
            return locked_answer(&state, &session, &headers, &day, batch.id).await;
        }
        let from = fields
            .text("from")
            .parse::<i64>()
            .ok()
            .map(BatchLineId::new)
            .and_then(|id| batch.lines.iter().find(|line| line.id == id));
        let refusal = match from {
            None => t(&state, "batch-flour-choose"),
            Some(from) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                let result = batches::flour_to_hundred(
                    &mut conn,
                    batch.id,
                    from.id,
                    None,
                    actor(&staff),
                    state.clock.as_ref(),
                )
                .await;
                drop(conn);
                match result {
                    Ok(()) => return Ok(saved(&headers, &batch_path(&day, batch.id))),
                    Err(production::Error::Locked) => {
                        return locked_answer(&state, &session, &headers, &day, batch.id).await;
                    }
                    Err(production::Error::Invalid("short")) => t_with(
                        &state,
                        "batch-flour-short",
                        &[
                            ("name", ref_name(&state, &from.part)),
                            ("pct", pct_text(from.actual_pct)),
                        ],
                    ),
                    Err(production::Error::Invalid("take_from")) => t(&state, "batch-flour-choose"),
                    Err(error) => return Err(production_error(&state, &error)),
                }
            }
        };
        let status = invalid_status(&headers);
        let answer = BatchAnswer::Refused(refusal);
        render_batch(&state, &session, status, &day, batch.clone(), answer).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn mixed(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch, mut tx) =
            edit_batch(&state, &session, &headers, &id, &batch, &fields).await?;
        if batch.status.is_locked() || day.status.is_final() {
            drop(tx);
            return locked_answer(&state, &session, &headers, &day, batch.id).await;
        }
        let result =
            batches::mark_mixed(&mut tx, batch.id, actor(&staff), state.clock.as_ref()).await;
        if result.is_ok() {
            tx.commit().await.map_err(|e| fail(&state, &e))?;
        } else {
            drop(tx);
        }
        match result {
            Ok(()) => Ok(saved(&headers, &batch_path(&day, batch.id))),
            Err(production::Error::Invalid("empty")) => {
                let answer = BatchAnswer::Refused(t(&state, "batch-error-empty"));
                let status = invalid_status(&headers);
                render_batch(&state, &session, status, &day, batch, answer).await
            }
            Err(production::Error::Locked) => {
                locked_answer(&state, &session, &headers, &day, batch.id).await
            }
            Err(error) => Err(production_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn actuals(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch, mut tx) =
            edit_batch(&state, &session, &headers, &id, &batch, &fields).await?;
        let mut raw = Vec::new();
        let mut values = Vec::new();
        let mut error = String::new();
        for output in &batch.outputs {
            let id = output.product_id.get();
            let (pieces_name, waste_name) = (format!("actual-{id}"), format!("waste-{id}"));
            let pieces = fields.text(&pieces_name).to_owned();
            let waste = fields.text(&waste_name).to_owned();
            match (
                parse_count(&pieces).filter(|n| *n <= batches::MAX_PIECES),
                parse_count(&waste),
            ) {
                (Some(p), Some(w)) if w <= p => values.push(Actual {
                    product_id: output.product_id,
                    pieces: p,
                    waste: w,
                }),
                (Some(_), Some(_)) => error = t(&state, "batch-error-waste"),
                _ => error = t(&state, "batch-error-pieces"),
            }
            raw.push((pieces_name, pieces));
            raw.push((waste_name, waste));
        }
        if !batch.status.is_locked() {
            drop(tx);
            let answer = BatchAnswer::Refused(t(&state, "batch-error-not-mixed"));
            let status = invalid_status(&headers);
            return render_batch(&state, &session, status, &day, batch, answer).await;
        }
        if !error.is_empty() {
            drop(tx);
            let status = invalid_status(&headers);
            let answer = BatchAnswer::Actuals { raw, error };
            return render_batch(&state, &session, status, &day, batch, answer).await;
        }
        let result = batches::record_actuals(
            &mut tx,
            batch.id,
            &values,
            actor(&staff),
            state.clock.as_ref(),
        )
        .await;
        if result.is_ok() {
            tx.commit().await.map_err(|e| fail(&state, &e))?;
        } else {
            drop(tx);
        }
        match result {
            Ok(()) => Ok(saved(&headers, &batch_path(&day, batch.id))),
            Err(production::Error::Invalid("frozen pieces")) => {
                let error = t(&state, "batch-labels-error-fewer-than-frozen");
                let answer = BatchAnswer::Actuals { raw, error };
                let status = invalid_status(&headers);
                render_batch(&state, &session, status, &day, batch, answer).await
            }
            Err(error) => Err(production_error(&state, &error)),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// Saves the batch's formula as the next version of its recipe (F14b) and opens it.
pub async fn promote(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch)): Path<(String, String)>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch) = load_batch(&state, &id, &batch).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result = batches::promote(
            &mut conn,
            batch.id,
            &state.staff_i18n,
            actor(&staff),
            state.clock.as_ref(),
        )
        .await;
        let (status, text) = match result {
            Ok(version) => {
                return Ok(saved(
                    &headers,
                    &version_path(version.recipe_id, version.id),
                ));
            }
            Err(production::Error::Invalid("unchanged")) => (
                invalid_status(&headers),
                t(&state, "batch-promote-unchanged"),
            ),
            Err(production::Error::Recipes(recipes::Error::DraftExists(draft))) => {
                let draft = recipes::recipes::version(&mut conn, batch.recipe_id, draft)
                    .await
                    .map_err(|e| fail(&state, &e))?;
                let status = if is_htmx(&headers) {
                    StatusCode::OK
                } else {
                    StatusCode::CONFLICT
                };
                let n = draft.version.to_string();
                (
                    status,
                    t_with(&state, "batch-promote-draft-exists", &[("n", n)]),
                )
            }
            Err(error) => return Err(production_error(&state, &error)),
        };
        drop(conn);
        render_batch(
            &state,
            &session,
            status,
            &day,
            batch,
            BatchAnswer::Refused(text),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kilograms_show_the_english_way() {
        assert_eq!(kg_text(12_500), "12.5");
        assert_eq!(kg_text(9_000), "9");
        assert_eq!(kg_text(1_250_125), "1,250.125");
    }

    #[test]
    fn every_status_has_a_text() {
        let translator = i18n::Translator::dutch().expect("Dutch texts");
        for status in [
            Status::Planned,
            Status::Adjusted,
            Status::Mixed,
            Status::Baked,
        ] {
            translator.t(status_message(status), None).expect("text");
        }
    }
}
