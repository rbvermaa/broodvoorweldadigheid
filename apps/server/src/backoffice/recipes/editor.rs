//! The recipe table of one version (F14): grams, name and baker's percentage per line at a
//! dough weight, and on a draft, line edits that save one line at a time through htmx.
//!
//! Every line edit keeps the grams per percent, so the other lines keep their grams and
//! the dough weight follows the change. A flour line is the exception: the flour lines
//! stay at 100% together, and grams typed on one keep the other flour lines' grams
//! (ADR 0053).

use std::collections::{BTreeSet, HashMap};

use askama::Template;
use auth::Permission;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use catalog::products as catalog_products;
use domain::{Allergen, IngredientId, ProductId, RecipeVersionId};
use recipes::fine::{self, Exact, Weight};
use recipes::flour::{self, Edit};
use recipes::recipes::{self as store, MAX_LEAD_TIME_HOURS, MAX_LINE_PCT};
use recipes::schedule::default_start;
use recipes::{
    Amount, Base, FlourWater, Formula, Ingredient, IngredientInput, IngredientRole, Line, LineEdit,
    LineInput, LinePart, Part, Pct, Recipe, ScaleError, Scaled, Share, SubChoice, SubRecipe,
    Version, ingredients, leaf_grams,
};
use tower_sessions::Session;

use super::super::form::{Fields, line_pct_value, parse_pct, pct_value};
use super::super::ingredients::{parse_hydration, role_label};
use super::super::products::AllergenBox;
use super::super::{
    Outcome, Rejection, RowChange, Step, fail, invalid_status, is_htmx, layout, list_after_save,
    not_found, path_id, redirect, require, saved, t, t_with,
};
use super::fields::{Field, VersionFields, toast_text};
use super::method::{
    MethodEditor, MethodState, MethodView, Shown, editor as method_editor,
    error_text as method_error_text, load_view, start_on_page,
};
use super::{
    Link, Message, grams_text, info_text, load_version, off_text, pct_text, recipe_error,
    recipe_path, status_text, sub_label, version_path, weight_text, wholegrain_text,
};
use crate::components::{Cell, SelectOption, Table};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

const DEFAULT_WEIGHT_G: u64 = 700;
const MAX_WEIGHT_G: u64 = 1_000_000;
const MAX_PIECES: u64 = 10_000;
/// Suggestions the type-ahead shows at most.
const MAX_SUGGESTIONS: usize = 8;

/// Where a version opens without a weight in the URL: the recipe's dough per piece, or
/// [`DEFAULT_WEIGHT_G`].
fn opening_grams(recipe: &Recipe) -> u64 {
    recipe.dough_g_per_piece.map_or(DEFAULT_WEIGHT_G, u64::from)
}

/// A product made from the recipe, for scaling by pieces.
struct PieceProduct {
    id: ProductId,
    name: String,
    dough_g: u64,
}

/// The dough weight to show, as asked in the URL or form.
struct Scale {
    grams: u64,
    weight: String,
    weight_error: String,
    pieces: String,
    pieces_error: String,
    product: Option<ProductId>,
    /// The sub-recipe lines shown with their own lines, by position.
    open: BTreeSet<usize>,
}

impl Scale {
    fn weight(grams: u64, open: BTreeSet<usize>) -> Self {
        Self {
            grams,
            weight: grams.to_string(),
            weight_error: String::new(),
            pieces: String::new(),
            pieces_error: String::new(),
            product: None,
            open,
        }
    }

    fn read(state: &AppState, fields: &Fields, loaded: &Loaded) -> Self {
        let products = &loaded.products;
        let open = fields.all("open").filter_map(|v| v.parse().ok()).collect();
        let product = fields
            .text("product")
            .parse::<i64>()
            .ok()
            .and_then(|id| products.iter().find(|p| p.id.get() == id))
            .or_else(|| products.first());
        let raw_pieces = fields.text("stuks").to_owned();
        let mut pieces_error = String::new();
        if !raw_pieces.is_empty() {
            let grams = raw_pieces
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=MAX_PIECES).contains(n))
                .zip(product)
                .map(|(n, p)| n * p.dough_g)
                .filter(|g| (1..=MAX_WEIGHT_G).contains(g));
            if let Some(grams) = grams {
                return Self {
                    pieces: raw_pieces,
                    product: product.map(|p| p.id),
                    ..Self::weight(grams, open)
                };
            }
            pieces_error = t(state, "recipe-pieces-error");
        }
        let raw = fields.text("gewicht");
        let parsed = raw
            .parse::<u64>()
            .ok()
            .filter(|g| (1..=MAX_WEIGHT_G).contains(g));
        let mut scale = Self::weight(
            parsed.unwrap_or_else(|| opening_grams(&loaded.recipe)),
            open,
        );
        scale.pieces = raw_pieces;
        scale.pieces_error = pieces_error;
        if parsed.is_none() && !raw.is_empty() {
            raw.clone_into(&mut scale.weight);
            scale.weight_error = t(state, "recipe-weight-error");
        }
        scale
    }

    /// The query that shows this scale again.
    fn query(&self) -> String {
        let mut parts = if self.pieces.is_empty() || !self.pieces_error.is_empty() {
            vec![format!("gewicht={}", self.grams)]
        } else {
            let mut parts = vec![format!("stuks={}", self.pieces)];
            parts.extend(self.product.map(|p| format!("product={}", p.get())));
            parts
        };
        parts.extend(self.open.iter().map(|i| format!("open={i}")));
        parts.join("&")
    }
}

/// A line inside a sub-recipe line; read-only, its own recipe page edits it.
pub struct Child {
    pub depth: usize,
    pub name: String,
    pub icon: &'static str,
    pub icon_label: String,
    pub grams: String,
    pub pct: String,
}

/// One line of the version's own formula.
pub struct Row {
    pub index: usize,
    pub part: String,
    pub name: String,
    pub link: String,
    pub icon: &'static str,
    pub icon_label: String,
    /// A starter's hydration or a sub-recipe's; empty for none.
    pub detail: String,
    pub grams: String,
    pub grams_value: String,
    pub pct: String,
    pub pct_value: String,
    pub warning: String,
    pub open: bool,
    pub children: Vec<Child>,
    pub action: String,
    pub remove: String,
    pub gram_label: String,
    pub pct_label: String,
    pub remove_label: String,
    pub toggle_label: String,
    pub swap: Swap,
}

/// Replacing what a draft line holds, in place.
pub struct Swap {
    /// The id of its search input; the hint and matches add to it.
    pub id: String,
    pub action: String,
    pub search: String,
    pub summary: String,
    pub label: String,
    pub q: String,
    pub open: bool,
    pub matches: Vec<Suggestion>,
}

/// A swap as typed, shown open again when it was refused.
pub(super) struct SwapState {
    position: usize,
    q: String,
    matches: Vec<Suggestion>,
}

/// A flour row of the footer: grams, percentage and a warning when it should be 100%.
pub struct FlourRow {
    pub grams: String,
    pub pct: String,
    pub warning: String,
    /// Where "Bloem herverdelen naar 100%" posts; empty for none.
    pub rebalance: String,
    /// The recipe's draft, offered instead of rebalancing a frozen version.
    pub draft: Option<Link>,
}

pub struct Footer {
    /// The recipe's own flour lines; `None` without any (ADR 0053).
    pub main_flour: Option<FlourRow>,
    /// All flour with starters and sub-recipes; `None` when it is the main flour or there
    /// is no flour.
    pub all_flour: Option<FlourRow>,
    pub water: String,
    /// The flour and water from starters; empty without a starter.
    pub starter: String,
    pub hydration: String,
    pub dough: String,
    pub total_pct: String,
}

pub struct Suggestion {
    pub value: String,
    pub label: String,
}

/// What the type-ahead offers for the name typed so far.
pub struct Suggestions {
    pub matches: Vec<Suggestion>,
    /// The name for "Nieuw ingrediënt …"; empty when an ingredient has this name or the
    /// staff member may not set allergens.
    pub new_name: String,
    pub new_label: String,
    pub new_open: bool,
    pub roles: Vec<SelectOption>,
    pub role_error: String,
    pub hydration: String,
    pub hydration_error: String,
    pub allergens: Vec<AllergenBox>,
}

pub struct AddRow {
    pub action: String,
    pub search: String,
    pub q: String,
    pub pct: String,
    pub gram: String,
    pub suggestions: Suggestions,
}

pub struct Editor {
    pub editable: bool,
    pub page: String,
    /// A link to the other mode at the same scale; empty for none.
    pub switch_href: String,
    pub switch_label: String,
    pub caption: String,
    pub rows: Vec<Row>,
    pub footer: Option<Footer>,
    pub notice: Option<Message>,
    pub saved: bool,
    pub grams: String,
    /// The [`store::stamp`] of the lines shown, posted back with every line change.
    pub stamp: String,
    pub weight: String,
    pub weight_error: String,
    pub pieces: String,
    pub pieces_error: String,
    pub pieces_hint: String,
    pub can_scale_pieces: bool,
    pub products: Vec<SelectOption>,
    pub add: Option<AddRow>,
}

fn part_value(part: LinePart) -> String {
    match part {
        LinePart::Ingredient(id) => format!("i{}", id.get()),
        LinePart::Sub(id) => format!("v{}", id.get()),
    }
}

fn parse_part(value: &str) -> Option<LinePart> {
    let id = |s: &str| s.parse::<i64>().ok().filter(|id| *id > 0);
    if let Some(rest) = value.strip_prefix('i') {
        id(rest).map(|id| LinePart::Ingredient(IngredientId::new(id)))
    } else {
        value
            .strip_prefix('v')
            .and_then(id)
            .map(|id| LinePart::Sub(RecipeVersionId::new(id)))
    }
}

fn line_part(line: &Line) -> LinePart {
    match &line.part {
        Part::Ingredient(i) => LinePart::Ingredient(i.id),
        Part::Sub(s) => LinePart::Sub(s.version_id),
    }
}

fn role_icon(state: &AppState, role: IngredientRole) -> (&'static str, String) {
    match role {
        IngredientRole::Flour => ("wheat", t(state, role_label(role))),
        IngredientRole::Water => ("droplet", t(state, role_label(role))),
        IngredientRole::Other | IngredientRole::Starter => ("", String::new()),
    }
}

/// Everything a recipe table needs from the database.
pub(super) struct Loaded {
    pub(super) recipe: Recipe,
    pub(super) version: Version,
    formula: Formula,
    frozen_subs: HashMap<RecipeVersionId, bool>,
    subs: Vec<SubChoice>,
    products: Vec<PieceProduct>,
    /// The recipe's draft when this version is frozen.
    draft: Option<Version>,
}

pub(super) async fn load(state: &AppState, raw_id: &str, raw_version: &str) -> Step<Loaded> {
    let (recipe, version) = load_version(state, raw_id, raw_version).await?;
    load_for(state, recipe, version).await
}

pub(super) async fn load_for(state: &AppState, recipe: Recipe, version: Version) -> Step<Loaded> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let formula = store::formula(&mut conn, version.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let subs = store::sub_choices(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let linked = store::products(&mut conn, recipe.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let draft = if version.is_frozen() {
        store::versions(&mut conn, recipe.id)
            .await
            .map_err(|e| fail(state, &e))?
            .into_iter()
            .find(|v| !v.is_frozen())
    } else {
        None
    };
    let all = catalog_products::list_all(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let products = linked
        .iter()
        .filter_map(|l| all.iter().find(|p| p.id == l.id))
        .filter_map(|p| {
            u64::try_from(p.dough_g_per_piece)
                .ok()
                .filter(|g| *g > 0)
                .map(|dough_g| PieceProduct {
                    id: p.id,
                    name: p.name_nl.clone(),
                    dough_g,
                })
        })
        .collect();
    Ok(Loaded {
        frozen_subs: subs.iter().map(|s| (s.version_id, s.frozen)).collect(),
        subs,
        recipe,
        version,
        formula,
        products,
        draft,
    })
}

fn contains_version(formula: &Formula, id: RecipeVersionId) -> bool {
    formula.lines.iter().any(|line| match &line.part {
        Part::Sub(sub) => sub.version_id == id || contains_version(&sub.formula, id),
        Part::Ingredient(_) => false,
    })
}

/// A line's weight, or "none" when the formula cannot be weighed.
fn shown_grams(state: &AppState, scaled: Option<&Scaled<'_>>, exact: Option<&Exact>) -> String {
    match (scaled, exact) {
        (Some(s), Some(e)) => weight_text(state, s.grams, e.micrograms),
        (Some(s), None) => grams_text(s.grams),
        _ => t(state, "recipe-none"),
    }
}

fn children(
    state: &AppState,
    lines: &[Line],
    scaled: Option<&[Scaled<'_>]>,
    exact: Option<&[Exact]>,
    depth: usize,
    out: &mut Vec<Child>,
) {
    for (index, line) in lines.iter().enumerate() {
        let scaled_line = scaled.and_then(|s| s.get(index));
        let exact_line = exact.and_then(|e| e.get(index));
        let (name, (icon, icon_label)) = match &line.part {
            Part::Ingredient(i) => (i.name.clone(), role_icon(state, i.role)),
            Part::Sub(s) => (sub_label(state, &s.name, s.version), ("", String::new())),
        };
        out.push(Child {
            depth,
            name,
            icon,
            icon_label,
            grams: shown_grams(state, scaled_line, exact_line),
            pct: pct_text(line.pct),
        });
        if let Part::Sub(sub) = &line.part {
            children(
                state,
                &sub.formula.lines,
                scaled_line.map(|s| s.lines.as_slice()),
                exact_line.map(|e| e.lines.as_slice()),
                depth + 1,
                out,
            );
        }
    }
}

fn sub_warning(
    state: &AppState,
    loaded: &Loaded,
    empty_sub: Option<RecipeVersionId>,
    sub: &recipes::SubRecipe,
) -> String {
    if empty_sub.is_some_and(|id| id == sub.version_id || contains_version(&sub.formula, id)) {
        t(state, "recipe-empty-sub")
    } else if loaded.frozen_subs.get(&sub.version_id) == Some(&false) {
        t_with(
            state,
            "recipe-warning-sub-draft",
            &[("name", sub.name.clone()), ("n", sub.version.to_string())],
        )
    } else {
        String::new()
    }
}

/// "Desem 100%" for a starter, "Hydratatie 75%" for a sub-recipe with flour.
fn line_detail(state: &AppState, line: &Line) -> String {
    let pct = match &line.part {
        Part::Ingredient(i) if i.role == IngredientRole::Starter => {
            i.hydration.map(|h| ("recipe-starter-detail", h))
        }
        Part::Ingredient(_) => None,
        Part::Sub(sub) => sub
            .formula
            .analysis()
            .ok()
            .and_then(|a| a.hydration)
            .map(|h| ("recipe-sub-hydration", h)),
    };
    pct.map(|(id, h)| t_with(state, id, &[("pct", pct_text(h))]))
        .unwrap_or_default()
}

fn rows(
    state: &AppState,
    loaded: &Loaded,
    scale: &Scale,
    editable: bool,
    mut swap: Option<SwapState>,
) -> Vec<Row> {
    let formula = &loaded.formula;
    let base = version_path(loaded.recipe.id, loaded.version.id);
    let scaled = formula.scale(scale.grams);
    let empty_sub = match &scaled {
        Err(ScaleError::Empty(Some(id))) => Some(*id),
        _ => None,
    };
    let top = scaled.as_deref().ok();
    let exact = fine::exact(formula, scale.grams).ok();
    formula
        .lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let scaled_line = top.and_then(|s| s.get(index));
            let exact_line = exact.as_deref().and_then(|e| e.get(index));
            let mut kids = Vec::new();
            let (name, link, (icon, icon_label), warning) = match &line.part {
                Part::Ingredient(i) => (
                    i.name.clone(),
                    String::new(),
                    role_icon(state, i.role),
                    if i.role == IngredientRole::Starter && i.hydration.is_none() {
                        t(state, "recipe-warning-starter-hydration")
                    } else {
                        String::new()
                    },
                ),
                Part::Sub(sub) => {
                    children(
                        state,
                        &sub.formula.lines,
                        scaled_line.map(|s| s.lines.as_slice()),
                        exact_line.map(|e| e.lines.as_slice()),
                        1,
                        &mut kids,
                    );
                    (
                        sub_label(state, &sub.name, sub.version),
                        version_path(sub.recipe_id, sub.version_id),
                        ("", String::new()),
                        sub_warning(state, loaded, empty_sub, sub),
                    )
                }
            };
            let tiny = if editable {
                scaled_line
                    .is_some_and(|s| s.grams == 0)
                    .then_some("recipe-warning-zero")
            } else {
                exact_line
                    .is_some_and(|e| fine::weight(0, e.micrograms) == Weight::UnderTenth)
                    .then_some("recipe-warning-under-tenth")
            };
            let warning = match tiny {
                Some(id) if warning.is_empty() => t(state, id),
                _ => warning,
            };
            let named = |id: &str| t_with(state, id, &[("name", name.clone())]);
            let typed = swap.take_if(|s| s.position == index);
            let swap = Swap {
                id: format!("wissel-{index}"),
                action: format!("{base}/lines/{index}/swap"),
                search: format!("{base}/search?wissel=1"),
                summary: named("recipe-swap"),
                label: named("recipe-swap-label"),
                open: typed.is_some(),
                q: typed.as_ref().map(|s| s.q.clone()).unwrap_or_default(),
                matches: typed.map(|s| s.matches).unwrap_or_default(),
            };
            Row {
                index,
                part: part_value(line_part(line)),
                gram_label: named("recipe-cell-grams"),
                pct_label: named("recipe-cell-pct"),
                remove_label: named("recipe-remove"),
                toggle_label: named("recipe-toggle"),
                name,
                link,
                icon,
                icon_label,
                detail: line_detail(state, line),
                grams: shown_grams(state, scaled_line, exact_line),
                grams_value: scaled_line.map(|s| s.grams.to_string()).unwrap_or_default(),
                pct: pct_text(line.pct),
                pct_value: line_pct_value(Share {
                    pct: line.pct,
                    flour: is_flour(line),
                }),
                warning,
                open: scale.open.contains(&index),
                children: kids,
                action: format!("{base}/lines/{index}"),
                remove: format!("{base}/lines/{index}/remove"),
                swap,
            }
        })
        .collect()
}

/// The version's own lines as the flour rules see them (ADR 0053).
fn shares(formula: &Formula) -> Vec<Share> {
    formula
        .lines
        .iter()
        .map(|line| Share {
            pct: line.pct,
            flour: is_flour(line),
        })
        .collect()
}

fn is_flour(line: &Line) -> bool {
    matches!(&line.part, Part::Ingredient(i) if i.role == IngredientRole::Flour)
}

/// The refusal of "Vastzetten" for `off`, this version or a draft sub-recipe in its formula,
/// with a link to where its flour can be fixed.
fn flour_off_notice(state: &AppState, loaded: &Loaded, off: RecipeVersionId, sum: Pct) -> Message {
    let found = if off == loaded.version.id {
        Some((
            loaded.recipe.id,
            loaded.recipe.name.as_str(),
            loaded.version.version,
        ))
    } else {
        find_sub(&loaded.formula, off).map(|sub| (sub.recipe_id, sub.name.as_str(), sub.version))
    };
    let Some((recipe_id, name, n)) = found else {
        return Message {
            kind: "error",
            text: t_with(
                state,
                "recipe-freeze-flour-off-sub",
                &[("pct", off_text(sum))],
            ),
            link: None,
        };
    };
    let args = [("name", name.to_owned()), ("n", n.to_string())];
    Message {
        kind: "error",
        text: t_with(
            state,
            "recipe-freeze-flour-off",
            &[args[0].clone(), args[1].clone(), ("pct", off_text(sum))],
        ),
        link: Some(Link {
            href: format!("{}/edit", version_path(recipe_id, off)),
            label: t_with(state, "recipe-freeze-flour-open", &args),
        }),
    }
}

fn find_sub(formula: &Formula, id: RecipeVersionId) -> Option<&SubRecipe> {
    formula.lines.iter().find_map(|line| match &line.part {
        Part::Sub(sub) if sub.version_id == id => Some(sub),
        Part::Sub(sub) => find_sub(&sub.formula, id),
        Part::Ingredient(_) => None,
    })
}

/// What the main-flour warning offers: where "Bloem herverdelen naar 100%" posts, or, for a
/// frozen version whose recipe has a draft, a link to that draft.
enum FlourFix {
    Rebalance(String),
    Draft(Link),
}

fn footer(state: &AppState, formula: &Formula, grams: u64, fix: FlourFix) -> Option<Footer> {
    let scaled = formula.scale(grams).ok()?;
    let analysis = formula.analysis().ok()?;
    let leaves = leaf_grams(&scaled);
    let main_grams: u64 = scaled
        .iter()
        .filter(|s| is_flour(s.line))
        .map(|s| s.grams)
        .sum();
    let main_off = analysis.main_flour != Pct::HUNDRED;
    let main_flour = (analysis.base == Base::MainFlour).then(|| FlourRow {
        grams: grams_text(main_grams),
        pct: pct_text(analysis.main_flour),
        warning: if main_off {
            t_with(
                state,
                "recipe-main-flour-off",
                &[("pct", off_text(analysis.main_flour))],
            )
        } else {
            String::new()
        },
        rebalance: match &fix {
            FlourFix::Rebalance(path) if main_off => path.clone(),
            _ => String::new(),
        },
        draft: match fix {
            FlourFix::Draft(link) if main_off => Some(link),
            _ => None,
        },
    });
    // Off by less than what the screen shows is not off: a version without own flour can
    // be a thousandth away from 100% (ADR 0053).
    let warning = |id: &str, pct: Pct| {
        if pct.tenths() == Pct::HUNDRED.tenths() {
            String::new()
        } else {
            t_with(state, id, &[("pct", pct_text(pct))])
        }
    };
    let all_flour = (analysis.base == Base::AllFlour
        || (analysis.base == Base::MainFlour && analysis.total_flour != analysis.main_flour))
        .then(|| FlourRow {
            grams: grams_text(leaves.flour),
            pct: pct_text(analysis.total_flour),
            warning: if analysis.base == Base::AllFlour {
                warning("recipe-flour-off", analysis.total_flour)
            } else {
                String::new()
            },
            rebalance: String::new(),
            draft: None,
        });
    Some(Footer {
        main_flour,
        all_flour,
        water: grams_text(leaves.water),
        starter: if leaves.starter == FlourWater::default() {
            String::new()
        } else {
            t_with(
                state,
                "recipe-starter-split",
                &[
                    ("flour", grams_text(leaves.starter.flour)),
                    ("water", grams_text(leaves.starter.water)),
                ],
            )
        },
        hydration: analysis
            .hydration
            .map_or_else(|| t(state, "recipe-none"), pct_text),
        dough: grams_text(grams),
        total_pct: pct_text(Pct::from_thousandths(
            u32::try_from(formula.line_sum()).unwrap_or(u32::MAX),
        )),
    })
}

fn flour_fix(state: &AppState, loaded: &Loaded, scale: &Scale) -> FlourFix {
    loaded.draft.as_ref().map_or_else(
        || {
            FlourFix::Rebalance(format!(
                "{}/flour",
                version_path(loaded.recipe.id, loaded.version.id)
            ))
        },
        |draft| {
            FlourFix::Draft(Link {
                href: format!(
                    "{}/edit?{}",
                    version_path(loaded.recipe.id, draft.id),
                    scale.query()
                ),
                label: t_with(
                    state,
                    "recipe-flour-open-draft",
                    &[("n", draft.version.to_string())],
                ),
            })
        },
    )
}

/// What an editor shows besides the formula.
struct EditorInput<'a> {
    scale: &'a Scale,
    page: String,
    /// The link out of this mode of the page and its text.
    switch: Option<(String, String)>,
    notice: Option<Message>,
    saved: bool,
    add: Option<AddRow>,
    /// A refused swap, shown open with what was typed.
    swap: Option<SwapState>,
}

fn editor(state: &AppState, loaded: &Loaded, input: EditorInput<'_>) -> Editor {
    let EditorInput {
        scale,
        page,
        switch,
        mut notice,
        saved,
        add,
        swap,
    } = input;
    let scale_error = [&scale.weight_error, &scale.pieces_error]
        .into_iter()
        .find(|e| !e.is_empty());
    if let (None, Some(error)) = (&notice, scale_error) {
        notice = Some(Message {
            kind: "error",
            text: error.clone(),
            link: None,
        });
    }
    if loaded.formula.lines.is_empty() && notice.is_none() {
        notice = Some(Message {
            kind: "info",
            text: t(state, "recipe-no-lines"),
            link: None,
        });
    }
    let (switch_href, switch_label) = switch.unwrap_or_default();
    Editor {
        editable: add.is_some(),
        page,
        switch_href,
        switch_label,
        caption: t_with(
            state,
            "recipe-lines-caption",
            &[("grams", grams_text(scale.grams))],
        ),
        rows: rows(state, loaded, scale, add.is_some(), swap),
        footer: footer(
            state,
            &loaded.formula,
            scale.grams,
            flour_fix(state, loaded, scale),
        ),
        notice,
        saved,
        grams: scale.grams.to_string(),
        stamp: store::stamp(
            &loaded
                .formula
                .lines
                .iter()
                .map(|line| LineInput {
                    pct: line.pct,
                    part: line_part(line),
                })
                .collect::<Vec<_>>(),
        ),
        weight: scale.weight.clone(),
        weight_error: scale.weight_error.clone(),
        pieces: scale.pieces.clone(),
        pieces_error: scale.pieces_error.clone(),
        pieces_hint: match loaded.products.as_slice() {
            [only] => t_with(
                state,
                "recipe-pieces-hint",
                &[
                    ("name", only.name.clone()),
                    ("grams", grams_text(only.dough_g)),
                ],
            ),
            _ => String::new(),
        },
        can_scale_pieces: !loaded.products.is_empty(),
        products: if loaded.products.len() > 1 {
            loaded
                .products
                .iter()
                .map(|p| SelectOption {
                    value: p.id.get().to_string(),
                    label: p.name.clone(),
                    selected: scale.product == Some(p.id),
                })
                .collect()
        } else {
            Vec::new()
        },
        add,
    }
}

/// The add row as typed, kept when a change is refused.
struct AddState {
    q: String,
    pct: String,
    gram: String,
    role: String,
    hydration: String,
    allergens: BTreeSet<Allergen>,
    new: bool,
    role_error: String,
    hydration_error: String,
}

impl AddState {
    fn empty() -> Self {
        Self::typed(String::new())
    }

    fn typed(q: String) -> Self {
        Self {
            q,
            pct: String::new(),
            gram: String::new(),
            role: String::new(),
            hydration: String::new(),
            allergens: BTreeSet::new(),
            new: false,
            role_error: String::new(),
            hydration_error: String::new(),
        }
    }

    fn posted(fields: &Fields) -> Self {
        Self {
            q: fields.text("q").to_owned(),
            pct: fields.text("pct").to_owned(),
            gram: fields.text("gram").to_owned(),
            role: fields.text("role").to_owned(),
            hydration: fields.text("hydration").to_owned(),
            allergens: Allergen::ALL
                .into_iter()
                .filter(|a| fields.checked(&format!("allergen_{}", a.code())))
                .collect(),
            new: fields.text("new") == "1",
            role_error: String::new(),
            hydration_error: String::new(),
        }
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn suggestions(
    state: &AppState,
    staff: &Staff,
    ingredients: &[Ingredient],
    subs: &[SubChoice],
    add: &AddState,
) -> Suggestions {
    let q = add.q.as_str();
    let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
    let hits = |label: &str| {
        let label = label.to_lowercase();
        !words.is_empty() && words.iter().all(|word| label.contains(word.as_str()))
    };
    let ingredient_hits = ingredients
        .iter()
        .filter(|i| hits(&i.name))
        .map(|i| Suggestion {
            value: part_value(LinePart::Ingredient(i.id)),
            label: i.name.clone(),
        });
    let sub_hits = subs
        .iter()
        .map(|s| {
            let id = if s.frozen {
                "recipe-sub-option"
            } else {
                "recipe-sub-option-draft"
            };
            Suggestion {
                value: part_value(LinePart::Sub(s.version_id)),
                label: t_with(
                    state,
                    id,
                    &[
                        ("name", s.recipe_name.clone()),
                        ("n", s.version.to_string()),
                    ],
                ),
            }
        })
        .filter(|s| hits(&s.label));
    let exact = ingredients.iter().any(|i| same_name(&i.name, q));
    let new_name = if q.is_empty() || exact || !staff.0.role.can(Permission::EditAllergens) {
        String::new()
    } else {
        q.to_owned()
    };
    Suggestions {
        matches: ingredient_hits
            .chain(sub_hits)
            .take(MAX_SUGGESTIONS)
            .collect(),
        new_label: t_with(state, "recipe-add-new", &[("name", new_name.clone())]),
        new_name,
        new_open: add.new,
        roles: IngredientRole::ALL
            .into_iter()
            .map(|role| SelectOption {
                value: role.code().to_owned(),
                label: t(state, role_label(role)),
                selected: role.code() == add.role,
            })
            .collect(),
        role_error: add.role_error.clone(),
        hydration: add.hydration.clone(),
        hydration_error: add.hydration_error.clone(),
        allergens: Allergen::ALL
            .into_iter()
            .map(|allergen| AllergenBox {
                field: format!("allergen_{}", allergen.code()),
                code: allergen.code(),
                checked: add.allergens.contains(&allergen),
            })
            .collect(),
    }
}

#[derive(Template)]
#[template(path = "staff/recipe_version.html")]
struct VersionPage<'a> {
    layout: Layout<'a>,
    heading: String,
    back: String,
    saved: bool,
    frozen: bool,
    status: String,
    freeze: String,
    current: Option<String>,
    new_version: String,
    facts: Table,
    wholegrain: Option<String>,
    editor: Editor,
    notes: String,
    method: MethodView,
}

fn facts(state: &AppState, loaded: &Loaded) -> Table {
    let version = &loaded.version;
    let none = || t(state, "recipe-none");
    let analysis = loaded.formula.analysis().ok();
    Table {
        id: "kenmerken".to_owned(),
        caption: t_with(
            state,
            "recipe-version-number",
            &[("n", version.version.to_string())],
        ),
        head: vec![
            Cell::text(t(state, "recipe-status")),
            Cell::text(status_text(state, version)),
        ],
        rows: vec![
            vec![
                Cell::text(t(state, "recipe-prefermented-flour")),
                Cell::text(
                    analysis
                        .and_then(|a| a.prefermented_flour)
                        .map_or_else(none, pct_text),
                ),
            ],
            vec![
                Cell::text(t(state, "recipe-lead-time")),
                Cell::text(version.lead_time_hours.map_or_else(none, |hours| {
                    t_with(
                        state,
                        "recipe-lead-time-value",
                        &[("hours", hours.to_string())],
                    )
                })),
            ],
        ],
    }
}

pub async fn version_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    uri: Uri,
    Path((id, version)): Path<(String, String)>,
    Query(fields): Query<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let loaded = load(&state, &id, &version).await?;
        let asked = Asked {
            state: &state,
            session: &session,
            headers: &headers,
            uri: &uri,
        };
        render_version(&asked, &loaded, fields, None, StatusCode::OK).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The request a version page answers.
struct Asked<'a> {
    state: &'a AppState,
    session: &'a Session,
    headers: &'a HeaderMap,
    uri: &'a Uri,
}

/// A version read-only: its table at the asked scale and its method, on `page`.
pub struct ReadOnly {
    pub editor: Editor,
    pub method: MethodView,
}

/// The fields a page showing a version reads its scale and start from: for a start time
/// asked through htmx, the query of the page as the browser shows it (also returned, for
/// the address bar), else `fields`.
pub(super) fn asked_fields(
    headers: &HeaderMap,
    uri: &Uri,
    fields: Fields,
) -> (Fields, Option<String>) {
    let on_page = start_on_page(headers, uri);
    let fields = on_page
        .as_ref()
        .and_then(|query| format!("{}?{query}", uri.path()).parse::<Uri>().ok())
        .and_then(|page| Query::<Fields>::try_from_uri(&page).ok())
        .map_or(fields, |Query(merged)| merged);
    (fields, on_page)
}

/// Puts `page?on_page` in the address bar after a start time asked through htmx.
pub(super) fn replace_url(response: &mut Response, page: &str, on_page: Option<String>) {
    if let Some(value) = on_page.and_then(|q| HeaderValue::try_from(format!("{page}?{q}")).ok()) {
        response
            .headers_mut()
            .insert(HeaderName::from_static("hx-replace-url"), value);
    }
}

pub(super) async fn read_only(
    state: &AppState,
    loaded: &Loaded,
    fields: &Fields,
    page: &str,
    notice: Option<Message>,
) -> Step<ReadOnly> {
    let scale = Scale::read(state, fields, loaded);
    let (recipe, version) = (&loaded.recipe, &loaded.version);
    let path = version_path(recipe.id, version.id);
    let editor = editor(
        state,
        loaded,
        EditorInput {
            scale: &scale,
            page: page.to_owned(),
            switch: (!version.is_frozen()).then(|| {
                (
                    format!("{path}/edit?{}", scale.query()),
                    t(state, "recipe-edit"),
                )
            }),
            notice,
            saved: false,
            add: None,
            swap: None,
        },
    );
    let now = state.clock.now_in_bakery();
    let method = load_view(
        state,
        version.id,
        fields,
        &Shown {
            page: page.to_owned(),
            form: "schaal",
            base: &default_start(&now),
        },
    )
    .await?;
    Ok(ReadOnly { editor, method })
}

/// The version page, with `notice` above its table when something was refused.
async fn render_version(
    asked: &Asked<'_>,
    loaded: &Loaded,
    fields: Fields,
    notice: Option<Message>,
    status: StatusCode,
) -> Outcome {
    let Asked {
        state,
        session,
        headers,
        uri,
    } = *asked;
    let (fields, on_page) = asked_fields(headers, uri, fields);
    let (recipe, version) = (&loaded.recipe, &loaded.version);
    let path = version_path(recipe.id, version.id);
    let info = info_text(state, version);
    let ReadOnly { editor, method } = read_only(state, loaded, &fields, &path, notice).await?;
    let mut page = pages::render(
        state,
        status,
        &VersionPage {
            layout: layout(state, session).await?,
            heading: t_with(
                state,
                "recipe-version-title",
                &[
                    ("name", recipe.name.clone()),
                    ("n", version.version.to_string()),
                ],
            ),
            back: recipe_path(recipe.id),
            saved: fields.checked("opgeslagen"),
            frozen: version.is_frozen(),
            status: info,
            freeze: format!("{path}/freeze"),
            current: (recipe.current_version_id != Some(version.id))
                .then(|| format!("{path}/current")),
            new_version: format!("{}/versions", recipe_path(recipe.id)),
            facts: facts(state, loaded),
            wholegrain: wholegrain_text(state, &loaded.formula),
            editor,
            notes: version.notes.clone(),
            method,
        },
    );
    replace_url(&mut page, &path, on_page);
    Ok(page)
}

/// "Vastzetten" ([`store::freeze_checked`]); a version whose flour is not at 100% is
/// shown again with why.
pub async fn freeze(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    uri: Uri,
    Path((id, raw_version)): Path<(String, String)>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let loaded = load(&state, &id, &raw_version).await?;
        let (recipe, version) = (&loaded.recipe, &loaded.version);
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        match store::freeze_checked(&mut conn, recipe.id, version.id, state.clock.as_ref()).await {
            Ok(_) => Ok(saved(&headers, &version_path(recipe.id, version.id))),
            Err(error @ recipes::Error::FlourNotHundred { version: off, sum }) => {
                drop(conn);
                let loaded = load(&state, &id, &raw_version).await?;
                let notice = flour_off_notice(&state, &loaded, off, sum);
                if is_htmx(&headers) {
                    let link = notice.link.map(|link| (link.href, link.label));
                    return Ok(super::super::bake_days::alert_fragment_linked(
                        &state,
                        notice.text,
                        link,
                    ));
                }
                let asked = Asked {
                    state: &state,
                    session: &session,
                    headers: &headers,
                    uri: &uri,
                };
                let status = refused_status(&headers, Some(&error));
                render_version(&asked, &loaded, Fields::default(), Some(notice), status).await
            }
            Err(recipes::Error::NotFound) => Err(not_found(&state).into()),
            Err(other) => Err(fail(&state, &other).into()),
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Bloem herverdelen naar 100%" ([`store::rebalance_flour`]): a draft is fixed in place,
/// a frozen version gets the next version with its flour fixed. Either way the draft's
/// edit page opens at the same dough weight.
pub async fn rebalance_flour(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    uri: Uri,
    Path((id, version)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let loaded = load(&state, &id, &version).await?;
        let scale = Scale::read(&state, &fields, &loaded);
        let recipe_id = loaded.recipe.id;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let result =
            store::rebalance_flour(&mut conn, recipe_id, loaded.version.id, fields.text("seen"))
                .await;
        let error = match result {
            Ok(target) => {
                let path = version_path(recipe_id, target.id);
                return Ok(saved(&headers, &format!("{path}/edit?{}", scale.query())));
            }
            Err(recipes::Error::NotFound) => return Err(not_found(&state).into()),
            Err(error) => error,
        };
        let text = match &error {
            recipes::Error::DraftExists(draft) => {
                let n = store::versions(&mut conn, recipe_id)
                    .await
                    .map_err(|e| fail(&state, &e))?
                    .into_iter()
                    .find(|v| v.id == *draft)
                    .map(|v| v.version.to_string())
                    .unwrap_or_default();
                t_with(&state, "recipe-flour-draft-exists", &[("n", n)])
            }
            recipes::Error::Invalid("lines") => t(&state, "recipe-flour-already-hundred"),
            other => error_text(&state, other).ok_or_else(|| fail(&state, other))?,
        };
        drop(conn);
        let notice = Some(Message {
            kind: "error",
            text,
            link: None,
        });
        let status = refused_status(&headers, Some(&error));
        let current = load(&state, &id, &version).await?;
        let asked = Asked {
            state: &state,
            session: &session,
            headers: &headers,
            uri: &uri,
        };
        render_version(&asked, &current, fields, notice, status).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

#[derive(Template)]
#[template(path = "staff/recipe_edit.html")]
struct EditPage<'a> {
    layout: Layout<'a>,
    heading: String,
    saved: bool,
    editor: Editor,
    v: VersionFields,
    method: MethodEditor,
}

/// The edit page after a change, or with what went wrong.
pub(super) struct EditView {
    scale: Scale,
    notice: Option<Message>,
    /// A line change was saved; shown inside the table, which htmx swaps.
    line_saved: bool,
    /// The details were saved; shown at the top of the page.
    details_saved: bool,
    add: AddState,
    /// A refused swap: the line's position and the name typed.
    swap: Option<(usize, String)>,
    /// The version's fields as typed, with their errors; `None` shows them as stored.
    fields: Option<VersionFields>,
    pub(super) method: MethodState,
    /// The steps whose notes are open, as the page posted them.
    pub(super) open_notes: BTreeSet<usize>,
}

impl EditView {
    fn new(scale: Scale) -> Self {
        Self {
            scale,
            notice: None,
            line_saved: false,
            details_saved: false,
            add: AddState::empty(),
            swap: None,
            fields: None,
            method: MethodState::default(),
            open_notes: BTreeSet::new(),
        }
    }

    /// The page at the scale in `fields`, as it is stored.
    pub(super) fn read(state: &AppState, fields: &Fields, loaded: &Loaded) -> Self {
        Self {
            open_notes: fields
                .all("notities-open")
                .filter_map(|v| v.parse().ok())
                .collect(),
            ..Self::new(Scale::read(state, fields, loaded))
        }
    }

    fn refused(scale: Scale, text: String, add: AddState) -> Self {
        Self {
            notice: Some(Message {
                kind: "error",
                text,
                link: None,
            }),
            add,
            ..Self::new(scale)
        }
    }
}

/// Who is asking and with which status the page goes back.
pub(super) struct Reply<'a> {
    pub(super) state: &'a AppState,
    pub(super) session: &'a Session,
    pub(super) staff: &'a Staff,
    pub(super) status: StatusCode,
}

pub(super) async fn render_edit(reply: &Reply<'_>, loaded: &Loaded, mut view: EditView) -> Outcome {
    let state = reply.state;
    let path = version_path(loaded.recipe.id, loaded.version.id);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let all = ingredients::list(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let add = (!loaded.version.is_frozen()).then(|| AddRow {
        action: format!("{path}/lines"),
        search: format!("{path}/search"),
        q: view.add.q.clone(),
        pct: view.add.pct.clone(),
        gram: view.add.gram.clone(),
        suggestions: suggestions(state, reply.staff, &all, &loaded.subs, &view.add),
    });
    let swap = view.swap.take().map(|(position, q)| SwapState {
        position,
        matches: suggestions(
            state,
            reply.staff,
            &all,
            &loaded.subs,
            &AddState::typed(q.clone()),
        )
        .matches,
        q,
    });
    let stored = recipes::method::method(&mut conn, loaded.version.id)
        .await
        .map_err(|e| fail(state, &e))?;
    let grams = view.scale.grams.to_string();
    let mut v = view
        .fields
        .take()
        .unwrap_or_else(|| VersionFields::of(&loaded.version, String::new()));
    v.grams.clone_from(&grams);
    let method = method_editor(
        state,
        &path,
        grams.clone(),
        &stored,
        view.method,
        &default_start(&state.clock.now_in_bakery()),
        &view.open_notes,
    );
    let editor = editor(
        state,
        loaded,
        EditorInput {
            scale: &view.scale,
            page: format!("{path}/edit"),
            switch: Some((
                list_after_save(super::LIST, RowChange::Saved, loaded.recipe.id.get()),
                t(state, "recipe-done"),
            )),
            notice: view.notice,
            saved: view.line_saved,
            add,
            swap,
        },
    );
    Ok(pages::render(
        state,
        reply.status,
        &EditPage {
            layout: layout(state, reply.session).await?,
            heading: t_with(
                state,
                "recipe-edit-title",
                &[
                    ("name", loaded.recipe.name.clone()),
                    ("n", loaded.version.version.to_string()),
                ],
            ),
            saved: view.details_saved,
            editor,
            v,
            method,
        },
    ))
}

pub async fn edit_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path((id, version)): Path<(String, String)>,
    Query(fields): Query<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let loaded = load(&state, &id, &version).await?;
        if loaded.version.is_frozen() {
            let path = version_path(loaded.recipe.id, loaded.version.id);
            return Ok(Redirect::to(&path).into_response());
        }
        let mut view = EditView::new(Scale::read(&state, &fields, &loaded));
        view.details_saved = fields.checked("opgeslagen");
        let reply = Reply {
            state: &state,
            session: &session,
            staff: &staff,
            status: StatusCode::OK,
        };
        render_edit(&reply, &loaded, view).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// A refused change goes back with 422 (409 for a frozen version); htmx gets 200, because
/// it only swaps 2xx.
pub(super) fn refused_status(headers: &HeaderMap, error: Option<&recipes::Error>) -> StatusCode {
    if matches!(error, Some(recipes::Error::Frozen)) && !is_htmx(headers) {
        StatusCode::CONFLICT
    } else {
        invalid_status(headers)
    }
}

fn error_text(state: &AppState, error: &recipes::Error) -> Option<String> {
    let id = match error {
        recipes::Error::FlourTooHigh(max) => {
            return Some(t_with(
                state,
                "recipe-flour-too-high",
                &[("max", format!("{}%", pct_value(*max)))],
            ));
        }
        recipes::Error::FlourOnly => "recipe-flour-only",
        recipes::Error::Invalid("grams") => "recipe-line-error-grams",
        recipes::Error::Frozen => "recipe-error-frozen",
        recipes::Error::Stale => "recipe-error-stale",
        recipes::Error::Invalid("line") => "recipe-error-line-gone",
        recipes::Error::Invalid("lines") => "recipe-error-lines",
        recipes::Error::Invalid("pct") => "recipe-line-error-pct",
        recipes::Error::Invalid("name") => "ingredient-error-name",
        recipes::Error::Nesting => "recipe-error-nesting",
        recipes::Error::Duplicate => "ingredient-error-duplicate",
        _ => return None,
    };
    Some(t(state, id))
}

#[derive(Template)]
#[template(path = "staff/recipe_version_field.html")]
struct VersionFieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: VersionFields,
    /// After the free text saved: the kind switches, with the new stamp.
    method: Option<MethodEditor>,
    toast: String,
    toast_id: String,
    toast_href: String,
}

fn lead_time_hours(typed: &str) -> Option<Option<i32>> {
    if typed.is_empty() {
        return Some(None);
    }
    typed
        .parse::<i32>()
        .ok()
        .filter(|h| (0..=MAX_LEAD_TIME_HOURS).contains(h))
        .map(Some)
}

/// One field of the version posted as `versie` (ADR 0056). Only a draft changes: a frozen
/// version answers 422 to htmx and 409 to a plain post, and keeps what it had. Text
/// answers as typed; it is stored trimmed.
pub(super) async fn save_version_field(
    reply: &Reply<'_>,
    headers: &HeaderMap,
    recipe: &Recipe,
    field: Field,
    fields: &Fields,
) -> Outcome {
    let state = reply.state;
    let id = RecipeVersionId::new(path_id(state, fields.text("versie"))?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let version = store::version(&mut conn, recipe.id, id)
        .await
        .map_err(|e| recipe_error(state, &e))?;
    let mut v = VersionFields::of(&version, String::new());
    v.grams = fields.text("gewicht").to_owned();
    let result = match field {
        Field::LeadTime => {
            v.lead_time = fields.text("lead_time").to_owned();
            match lead_time_hours(&v.lead_time) {
                Some(hours) => store::set_lead_time(&mut conn, id, hours)
                    .await
                    .map(|saved| {
                        v.lead_time = saved
                            .lead_time_hours
                            .map(|h| h.to_string())
                            .unwrap_or_default()
                    }),
                None => Err(recipes::Error::Invalid("lead_time_hours")),
            }
        }
        Field::Notes => {
            v.notes = fields.raw("notes").to_owned();
            store::set_notes(&mut conn, id, &v.notes).await.map(drop)
        }
        _ => {
            v.method_text = fields.raw(Field::MethodText.slug()).to_owned();
            recipes::method::save_text(&mut conn, id, &v.method_text)
                .await
                .map(drop)
        }
    };
    drop(conn);
    let error = match result {
        Ok(()) if !is_htmx(headers) => {
            let loaded = load(state, &recipe.id.get().to_string(), &id.get().to_string()).await?;
            let scale = Scale::read(state, fields, &loaded);
            return Ok(redirect(
                headers,
                format!("{}/edit?{}", version_path(recipe.id, id), scale.query()),
            ));
        }
        Ok(()) => {
            let method = if field == Field::MethodText {
                let loaded =
                    load(state, &recipe.id.get().to_string(), &id.get().to_string()).await?;
                let scale = Scale::read(state, fields, &loaded);
                let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
                let stored = recipes::method::method(&mut conn, id)
                    .await
                    .map_err(|e| fail(state, &e))?;
                Some(method_editor(
                    state,
                    &version_path(recipe.id, id),
                    scale.grams.to_string(),
                    &stored,
                    MethodState::default(),
                    &default_start(&state.clock.now_in_bakery()),
                    &BTreeSet::new(),
                ))
            } else {
                None
            };
            let page = VersionFieldPage {
                layout: layout(state, reply.session).await?,
                field: field.slug(),
                v,
                method,
                toast: String::new(),
                toast_id: String::new(),
                toast_href: String::new(),
            };
            return Ok(pages::render(state, StatusCode::OK, &page));
        }
        Err(recipes::Error::NotFound) => return Err(not_found(state).into()),
        Err(error) => error,
    };
    let text = match &error {
        recipes::Error::Invalid("lead_time_hours") => t(state, "recipe-lead-time-error"),
        other => method_error_text(state, other).ok_or_else(|| fail(state, other))?,
    };
    v.errors.add(field.input(), text);
    if is_htmx(headers) {
        let page = VersionFieldPage {
            layout: layout(state, reply.session).await?,
            field: field.slug(),
            toast: toast_text(state, field, &v.errors),
            toast_id: format!("toast-veld-{}", field.slug()),
            toast_href: format!("#veld-{}", field.slug()),
            v,
            method: None,
        };
        return Ok(pages::render(
            state,
            StatusCode::UNPROCESSABLE_ENTITY,
            &page,
        ));
    }
    let loaded = load(state, &recipe.id.get().to_string(), &id.get().to_string()).await?;
    let mut view = EditView::new(Scale::read(state, fields, &loaded));
    if matches!(error, recipes::Error::Frozen | recipes::Error::Stale) {
        let text = if field == Field::MethodText
            && matches!(error, recipes::Error::Stale)
            && !v.method_text.trim().is_empty()
        {
            t_with(
                state,
                "method-error-stale-text",
                &[("text", v.method_text.trim().to_owned())],
            )
        } else {
            v.errors.get(field.input()).to_owned()
        };
        view.notice = Some(Message {
            kind: "error",
            text,
            link: None,
        });
    }
    if field == Field::MethodText {
        view.method.text = Some((
            v.method_text.clone(),
            v.errors.get(field.input()).to_owned(),
        ));
    }
    view.fields = Some(v);
    let refused = Reply {
        status: refused_status(headers, Some(&error)),
        ..*reply
    };
    render_edit(&refused, &loaded, view).await
}

/// A typed amount: a percentage, or grams at the current scale.
fn amount(state: &AppState, fields: &Fields, dough: u64, line_sum: u64) -> Result<Amount, String> {
    let pct = fields.text("pct");
    let gram = fields.text("gram");
    let by_grams = !gram.is_empty() || (fields.checked("gram") && !fields.checked("pct"));
    if pct.is_empty() && by_grams {
        if line_sum == 0 {
            return Err(t(state, "recipe-add-error-first-pct"));
        }
        return gram
            .parse::<u64>()
            .ok()
            .filter(|grams| *grams > 0)
            .map(|grams| Amount::Grams {
                grams,
                dough_grams: dough,
            })
            .ok_or_else(|| t(state, "recipe-line-error-grams"));
    }
    parse_pct(pct)
        .filter(|p| p.thousandths() > 0 && *p <= MAX_LINE_PCT)
        .map(Amount::Pct)
        .ok_or_else(|| t(state, "recipe-line-error-pct"))
}

#[derive(Clone, Copy)]
enum Change {
    Set(usize),
    Add,
    Remove(usize),
    Swap(usize),
}

fn line_name(state: &AppState, line: &Line) -> String {
    match &line.part {
        Part::Ingredient(i) => i.name.clone(),
        Part::Sub(sub) => sub_label(state, &sub.name, sub.version),
    }
}

/// A posted line change with what it needs to become a [`LineEdit`].
struct Request<'a> {
    state: &'a AppState,
    staff: &'a Staff,
    fields: &'a Fields,
    loaded: &'a Loaded,
    ingredients: &'a [Ingredient],
    scale: &'a Scale,
}

/// The edit to make, and for a new ingredient, what to create first; or why not.
type Planned = Result<(LineEdit, Option<IngredientInput>), String>;

impl Request<'_> {
    fn line_at(&self, position: usize) -> Option<LinePart> {
        let posted = parse_part(self.fields.text("part"))?;
        let line = self.loaded.formula.lines.get(position)?;
        (line_part(line) == posted).then_some(posted)
    }

    fn amount(&self) -> Result<Amount, String> {
        amount(
            self.state,
            self.fields,
            self.scale.grams,
            self.loaded.formula.line_sum(),
        )
    }

    fn gone(&self) -> String {
        t(self.state, "recipe-error-line-gone")
    }

    /// An ingredient or sub-recipe whose name is exactly what was typed.
    fn named(&self, q: &str) -> Option<LinePart> {
        if q.is_empty() {
            return None;
        }
        self.ingredients
            .iter()
            .find(|i| same_name(&i.name, q))
            .map(|i| LinePart::Ingredient(i.id))
            .or_else(|| {
                self.loaded
                    .subs
                    .iter()
                    .find(|s| same_name(&s.recipe_name, q))
                    .map(|s| LinePart::Sub(s.version_id))
            })
    }

    fn plan(&self, change: Change, add: &mut AddState) -> Step<Planned> {
        Ok(match change {
            Change::Set(position) => match self.line_at(position) {
                Some(part) => self.amount().map(|amount| {
                    (
                        LineEdit::Set {
                            position,
                            part,
                            amount,
                        },
                        None,
                    )
                }),
                None => Err(self.gone()),
            },
            Change::Remove(position) => match self.line_at(position) {
                Some(part) => Ok((LineEdit::Remove { position, part }, None)),
                None => Err(self.gone()),
            },
            Change::Swap(position) => match self.line_at(position) {
                Some(part) => {
                    let to = parse_part(self.fields.text("to"))
                        .or_else(|| self.named(self.fields.text("q")));
                    match to {
                        Some(to) => Ok((LineEdit::Swap { position, part, to }, None)),
                        None => Err(t_with(
                            self.state,
                            "recipe-swap-error-choose",
                            &[(
                                "name",
                                line_name(self.state, &self.loaded.formula.lines[position]),
                            )],
                        )),
                    }
                }
                None => Err(self.gone()),
            },
            Change::Add if add.new => {
                require(self.state, self.staff, Permission::EditAllergens)?;
                self.plan_new(add)
            }
            Change::Add => {
                let part = parse_part(self.fields.text("part")).or_else(|| self.named(&add.q));
                match part {
                    Some(part) => self
                        .amount()
                        .map(|amount| (LineEdit::Add { part, amount }, None)),
                    None => Err(t(self.state, "recipe-add-error-choose")),
                }
            }
        })
    }

    fn plan_new(&self, add: &mut AddState) -> Planned {
        if add.q.is_empty() {
            return Err(t(self.state, "ingredient-error-name"));
        }
        let amount = self.amount()?;
        let Ok(role) = add.role.parse::<IngredientRole>() else {
            add.role_error = t(self.state, "ingredient-error-role");
            return Err(add.role_error.clone());
        };
        let hydration = if role == IngredientRole::Starter {
            let Some(hydration) = parse_hydration(&add.hydration) else {
                add.hydration_error = t(self.state, "ingredient-error-hydration");
                return Err(add.hydration_error.clone());
            };
            Some(hydration)
        } else {
            None
        };
        let input = IngredientInput {
            name: add.q.clone(),
            label_name: String::new(),
            role,
            hydration,
            supplier_name: String::new(),
            allergens: add.allergens.clone(),
        };
        let placeholder = LinePart::Ingredient(IngredientId::new(0));
        Ok((
            LineEdit::Add {
                part: placeholder,
                amount,
            },
            Some(input),
        ))
    }
}

/// Makes the edit; a new ingredient is created and added in one transaction.
async fn apply(
    state: &AppState,
    staff: &Staff,
    version: RecipeVersionId,
    seen: &str,
    edit: LineEdit,
    new: Option<IngredientInput>,
) -> Step<Result<LineEdit, recipes::Error>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    Ok(match (edit, new) {
        (LineEdit::Add { amount, .. }, Some(input)) => {
            store::add_new_ingredient(&mut conn, version, seen, &input, amount)
                .await
                .map(|created| LineEdit::Add {
                    part: LinePart::Ingredient(created.id),
                    amount,
                })
        }
        (edit, _) => store::edit_line(
            &mut conn,
            state.clock.as_ref(),
            staff.0.id,
            version,
            seen,
            &edit,
        )
        .await
        .map(|_| edit),
    })
}

/// The scale after the edit ([`flour::dough_after`]), and the open sub-recipe lines
/// following a removal. `new_flour` says whether an added or swapped-in line is flour.
fn scale_after(formula: &Formula, scale: &Scale, edit: &LineEdit, new_flour: bool) -> Scale {
    let (edit, open) = match *edit {
        LineEdit::Set {
            position, amount, ..
        } => (
            Edit::Set {
                index: position,
                amount,
            },
            scale.open.clone(),
        ),
        LineEdit::Add { amount, .. } => (
            Edit::Add {
                flour: new_flour,
                amount,
            },
            scale.open.clone(),
        ),
        LineEdit::Remove { position, .. } => (
            Edit::Remove { index: position },
            scale
                .open
                .iter()
                .filter(|i| **i != position)
                .map(|i| if *i > position { i - 1 } else { *i })
                .collect(),
        ),
        LineEdit::Swap { position, .. } => (
            Edit::Swap {
                index: position,
                flour: new_flour,
            },
            scale
                .open
                .iter()
                .copied()
                .filter(|i| *i != position)
                .collect(),
        ),
    };
    let shares = shares(formula);
    let grams = flour::apply(&shares, &edit).map_or(scale.grams, |after| {
        flour::dough_after(&shares, scale.grams, &edit, &after)
    });
    let grams = match grams {
        0 => DEFAULT_WEIGHT_G,
        grams => grams.min(MAX_WEIGHT_G),
    };
    Scale::weight(grams, open)
}

/// A percentage posted as the input showed it: the stored value rounded to the line's
/// step. Enter submits a field that was not changed, and saving the shown value would
/// round a value stored in thousandths, and with a flour line every other flour line
/// (ADR 0053, "Rounding").
fn untouched(loaded: &Loaded, change: Change, fields: &Fields) -> bool {
    let Change::Set(position) = change else {
        return false;
    };
    loaded.formula.lines.get(position).is_some_and(|line| {
        fields.text("gram").is_empty()
            && parse_part(fields.text("part")) == Some(line_part(line))
            && parse_pct(fields.text("pct"))
                == Some(flour::step_for(Share {
                    pct: line.pct,
                    flour: is_flour(line),
                }))
    })
}

/// The route parameters and form of a line change.
struct Posted {
    id: String,
    version: String,
    fields: Fields,
    change: Change,
}

async fn change_line(
    state: AppState,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    posted: Posted,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let Posted {
            id,
            version,
            fields,
            change,
        } = posted;
        let loaded = load(&state, &id, &version).await?;
        let scale = Scale::read(&state, &fields, &loaded);
        let mut add = match change {
            Change::Add => AddState::posted(&fields),
            Change::Set(_) | Change::Remove(_) | Change::Swap(_) => AddState::empty(),
        };
        let swap = match change {
            Change::Swap(position) => Some((position, fields.text("q").to_owned())),
            Change::Set(_) | Change::Add | Change::Remove(_) => None,
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = ingredients::list(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        drop(conn);
        let planned = if loaded.version.is_frozen() {
            None
        } else {
            let request = Request {
                state: &state,
                staff: &staff,
                fields: &fields,
                loaded: &loaded,
                ingredients: &all,
                scale: &scale,
            };
            Some(request.plan(change, &mut add)?)
        };
        let unchanged = untouched(&loaded, change, &fields);
        let mut new_flour = false;
        let outcome = match planned {
            None => Err(recipes::Error::Frozen),
            Some(Ok((edit, _))) if unchanged => Ok(edit),
            Some(Ok((edit, new))) => {
                new_flour = match (&edit, &new) {
                    (_, Some(input)) => input.role == IngredientRole::Flour,
                    (
                        LineEdit::Add {
                            part: LinePart::Ingredient(id),
                            ..
                        }
                        | LineEdit::Swap {
                            to: LinePart::Ingredient(id),
                            ..
                        },
                        None,
                    ) => all
                        .iter()
                        .any(|i| i.id == *id && i.role == IngredientRole::Flour),
                    _ => false,
                };
                apply(
                    &state,
                    &staff,
                    loaded.version.id,
                    fields.text("seen"),
                    edit,
                    new,
                )
                .await?
            }
            Some(Err(text)) => {
                let reply = Reply {
                    state: &state,
                    session: &session,
                    staff: &staff,
                    status: refused_status(&headers, None),
                };
                let mut view = EditView::refused(scale, text, add);
                view.swap = swap;
                return render_edit(&reply, &loaded, view).await;
            }
        };
        let edit = match outcome {
            Ok(edit) => edit,
            Err(recipes::Error::NotFound) => return Err(not_found(&state).into()),
            Err(error) => {
                let text = error_text(&state, &error).ok_or_else(|| fail(&state, &error))?;
                let reply = Reply {
                    state: &state,
                    session: &session,
                    staff: &staff,
                    status: refused_status(&headers, Some(&error)),
                };
                let current = if matches!(error, recipes::Error::Stale) {
                    load(&state, &id, &version).await?
                } else {
                    loaded
                };
                let mut view = EditView::refused(scale, text, add);
                view.swap = swap.filter(|_| !matches!(error, recipes::Error::Stale));
                return render_edit(&reply, &current, view).await;
            }
        };
        let after = if unchanged {
            Scale::weight(scale.grams, scale.open.clone())
        } else {
            scale_after(&loaded.formula, &scale, &edit, new_flour)
        };
        let path = version_path(loaded.recipe.id, loaded.version.id);
        let url = format!("{path}/edit?{}", after.query());
        if !is_htmx(&headers) {
            return Ok(Redirect::to(&format!("{url}&opgeslagen=1")).into_response());
        }
        let reloaded = load(&state, &id, &version).await?;
        let mut view = EditView::new(after);
        view.line_saved = true;
        let reply = Reply {
            state: &state,
            session: &session,
            staff: &staff,
            status: StatusCode::OK,
        };
        let mut page = render_edit(&reply, &reloaded, view).await?;
        if let Ok(value) = HeaderValue::try_from(url) {
            page.headers_mut()
                .insert(HeaderName::from_static("hx-replace-url"), value);
        }
        Ok(page)
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn set_line(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, version, position)): Path<(String, String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let Ok(position) = position.parse() else {
        return not_found(&state);
    };
    let posted = Posted {
        id,
        version,
        fields,
        change: Change::Set(position),
    };
    change_line(state, staff, session, headers, posted).await
}

pub async fn remove_line(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, version, position)): Path<(String, String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let Ok(position) = position.parse() else {
        return not_found(&state);
    };
    let posted = Posted {
        id,
        version,
        fields,
        change: Change::Remove(position),
    };
    change_line(state, staff, session, headers, posted).await
}

/// Replaces what line `position` holds with the ingredient or sub-recipe posted as `to`
/// (or named exactly in `q`), keeping its percentage.
pub async fn swap_line(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, version, position)): Path<(String, String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let Ok(position) = position.parse() else {
        return not_found(&state);
    };
    let posted = Posted {
        id,
        version,
        fields,
        change: Change::Swap(position),
    };
    change_line(state, staff, session, headers, posted).await
}

pub async fn add_line(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, version)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let posted = Posted {
        id,
        version,
        fields,
        change: Change::Add,
    };
    change_line(state, staff, session, headers, posted).await
}

#[derive(Template)]
#[template(path = "staff/recipe_search.html")]
struct SearchFragment<'a> {
    layout: Layout<'a>,
    suggestions: Suggestions,
    /// For a line's swap: the matches only, as the line's new content.
    swap: bool,
}

pub async fn search(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path((id, version)): Path<(String, String)>,
    Query(fields): Query<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (recipe, _) = load_version(&state, &id, &version).await?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let all = ingredients::list(&mut conn)
            .await
            .map_err(|e| fail(&state, &e))?;
        let subs = store::sub_choices(&mut conn, recipe.id)
            .await
            .map_err(|e| fail(&state, &e))?;
        let add = AddState::typed(fields.text("q").to_owned());
        Ok(pages::render(
            &state,
            StatusCode::OK,
            &SearchFragment {
                layout: layout(&state, &session).await?,
                suggestions: suggestions(&state, &staff, &all, &subs, &add),
                swap: !fields.text("wissel").is_empty(),
            },
        ))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
