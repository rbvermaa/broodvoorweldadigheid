//! Ingredient needs per bake day as a shopping list (F15). See ADR 0041.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

use bakedays::BakeDay;
use domain::{BakeDayId, Clock, DoughLoss, ProductId, RecipeId, RecipeVersionId};
use i18n::{FluentArgs, Translator, spreadsheet_text};
use recipes::{Build, DoughGrams, Formula, Need, ProductRecipe, ScaleError, SubRecipe};
use sqlx::PgConnection;

use crate::batches::{self, BatchCode};
use crate::{Error, ProductTotal, paper, pdf};

/// What a bake day needs of each ingredient, with the doughs it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngredientNeeds {
    pub day: BakeDay,
    pub basis: Basis,
    /// By name; each [`Need::parts`] index points into `doughs`, and from the number of
    /// doughs on into `builds`, for what is kept of a preferment.
    pub ingredients: Vec<Need>,
    pub doughs: Vec<Dough>,
    /// The preferments with a build extra (ADR 0071): what the doughs use and what is
    /// kept. The doughs hold the use; the kept part comes on top of them.
    pub builds: Vec<Build>,
    /// Products with something to bake that add nothing to `ingredients`, by name.
    pub missing: Vec<Missing>,
}

/// Where the doughs come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The recipe version each product uses, scaled to its pieces.
    Recipes,
    /// After the order deadline: one dough per batch (F14a), from its own lines, plus the
    /// recipe versions for pieces in no batch yet.
    Batches,
}

impl Basis {
    #[must_use]
    pub const fn message_id(self) -> &'static str {
        match self {
            Self::Recipes => "needs-basis-recipes",
            Self::Batches => "needs-basis-batches",
        }
    }
}

/// One dough: a recipe version made in one weight for one or more products.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dough {
    /// The batch this dough is, after the deadline; `None` for a recipe version.
    pub batch: Option<BatchCode>,
    pub recipe: String,
    pub version: i32,
    pub products: Vec<DoughProduct>,
    /// Pieces × dough per piece: what the pieces are scaled at.
    pub net_g: u64,
    /// The dough lost between mixing and shaping, added on top of `net_g` (ADR 0071).
    pub loss: DoughLoss,
    /// The ingredients; they add up to `net_g` plus the loss exactly.
    pub grams: DoughGrams,
    /// The preferments in the dough with the grams it uses of each.
    pub preferments: Vec<(SubRecipe, u64)>,
}

impl Dough {
    #[must_use]
    pub fn pieces(&self) -> u64 {
        self.products.iter().map(|p| p.pieces).sum()
    }

    /// A dough of `net_g` for the pieces plus the loss, from `formula`.
    pub(crate) fn weigh(
        formula: &Formula,
        net_g: u64,
        loss: DoughLoss,
        name: (Option<BatchCode>, String, i32),
        products: Vec<DoughProduct>,
    ) -> Result<Self, (ScaleError, Vec<DoughProduct>)> {
        let scaled = match formula.scale(loss.with_loss(net_g)) {
            Ok(scaled) => scaled,
            Err(error) => return Err((error, products)),
        };
        let (batch, recipe, version) = name;
        Ok(Self {
            batch,
            recipe,
            version,
            products,
            net_g,
            loss,
            grams: DoughGrams::from_scaled(&scaled),
            preferments: recipes::build::uses(&scaled),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoughProduct {
    pub product_id: ProductId,
    pub name: String,
    pub pieces: u64,
    pub dough_g_per_piece: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub product_id: ProductId,
    pub name: String,
    pub pieces: u64,
    pub reason: MissingReason,
}

/// Why a product's pieces are not in the ingredient totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingReason {
    NoRecipe,
    /// The recipe has no version in use.
    NoVersion,
    /// The version in use, or one of its sub-recipes, has no lines.
    EmptyRecipe,
    /// The product's dough weight per piece is 0 g.
    NoDoughWeight,
}

impl MissingReason {
    #[must_use]
    pub const fn message_id(self) -> &'static str {
        match self {
            Self::NoRecipe => "needs-reason-no-recipe",
            Self::NoVersion => "needs-reason-no-version",
            Self::EmptyRecipe => "needs-reason-empty",
            Self::NoDoughWeight => "needs-reason-no-dough-weight",
        }
    }
}

pub(crate) struct Plan {
    pub doughs: Vec<Dough>,
    pub missing: Vec<Missing>,
}

fn empty_recipe(products: Vec<DoughProduct>) -> impl Iterator<Item = Missing> {
    products.into_iter().map(|p| Missing {
        product_id: p.product_id,
        name: p.name,
        pieces: p.pieces,
        reason: MissingReason::EmptyRecipe,
    })
}

/// Groups the products by the recipe version they use and scales each version once, to
/// the sum of pieces × dough weight of its products plus the dough loss: the recipe's own,
/// or else `bakery_loss`.
pub(crate) fn plan(
    products: &[ProductTotal],
    recipes: &[ProductRecipe],
    formulas: &HashMap<RecipeVersionId, Formula>,
    bakery_loss: DoughLoss,
) -> Plan {
    let recipes: HashMap<ProductId, &ProductRecipe> =
        recipes.iter().map(|r| (r.product_id, r)).collect();
    let mut groups: BTreeMap<RecipeVersionId, (&str, i32, DoughLoss, Vec<DoughProduct>)> =
        BTreeMap::new();
    let mut missing = Vec::new();
    for product in products.iter().filter(|p| p.to_bake() > 0) {
        let lacking = |reason| Missing {
            product_id: product.product_id,
            name: product.name.clone(),
            pieces: product.to_bake(),
            reason,
        };
        let Some((info, recipe)) = recipes
            .get(&product.product_id)
            .and_then(|info| Some((info, info.recipe.as_ref()?)))
        else {
            missing.push(lacking(MissingReason::NoRecipe));
            continue;
        };
        let Some((version_id, version)) = recipe.version else {
            missing.push(lacking(MissingReason::NoVersion));
            continue;
        };
        if info.dough_g_per_piece == 0 {
            missing.push(lacking(MissingReason::NoDoughWeight));
            continue;
        }
        groups
            .entry(version_id)
            .or_insert_with(|| {
                (
                    recipe.name.as_str(),
                    version,
                    recipe.dough_loss.unwrap_or(bakery_loss),
                    Vec::new(),
                )
            })
            .3
            .push(DoughProduct {
                product_id: product.product_id,
                name: product.name.clone(),
                pieces: product.to_bake(),
                dough_g_per_piece: info.dough_g_per_piece,
            });
    }
    let mut doughs = Vec::with_capacity(groups.len());
    for (version_id, (recipe, version, loss, products)) in groups {
        let net_g = products
            .iter()
            .map(|p| p.pieces * u64::from(p.dough_g_per_piece))
            .sum();
        let Some(formula) = formulas.get(&version_id) else {
            missing.extend(empty_recipe(products));
            continue;
        };
        let name = (None, recipe.to_owned(), version);
        match Dough::weigh(formula, net_g, loss, name, products) {
            Ok(dough) => doughs.push(dough),
            Err((_, products)) => missing.extend(empty_recipe(products)),
        }
    }
    doughs.sort_by(|a, b| {
        a.recipe
            .to_lowercase()
            .cmp(&b.recipe.to_lowercase())
            .then(a.version.cmp(&b.version))
    });
    missing.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.product_id.cmp(&b.product_id))
    });
    Plan { doughs, missing }
}

/// The doughs a day's needs are summed from (ADR 0041). Before the order deadline, or
/// while the day has no batches: the recipe version each product uses, scaled to its
/// pieces. After it, or at once on a day without a deadline: one [`Dough`] per batch with
/// pieces, from the batch's own lines, and the recipe versions for the pieces still in no
/// batch.
async fn doughs(
    conn: &mut PgConnection,
    day: &BakeDay,
    products: &[ProductTotal],
    clock: &dyn Clock,
) -> Result<(Basis, Plan), Error> {
    let passed = day.cutoff_at.is_none_or(|cutoff| cutoff <= clock.now());
    let made = if passed {
        batches::formulas_for_day(&mut *conn, day.id).await?
    } else {
        Vec::new()
    };
    if made.is_empty() {
        return Ok((Basis::Recipes, recipe_doughs(conn, products).await?));
    }
    let mut batched: HashMap<ProductId, u64> = HashMap::new();
    let mut doughs = Vec::with_capacity(made.len());
    let mut missing = Vec::new();
    for batch in made {
        let products: Vec<DoughProduct> = batch
            .outputs
            .iter()
            .filter(|output| output.planned_pieces > 0)
            .map(|output| DoughProduct {
                product_id: output.product_id,
                name: output.name.clone(),
                pieces: u64::from(output.planned_pieces),
                dough_g_per_piece: output.dough_g_per_piece,
            })
            .collect();
        if products.is_empty() {
            continue;
        }
        for product in &products {
            *batched.entry(product.product_id).or_default() += product.pieces;
        }
        let name = (Some(batch.code), batch.recipe_name, batch.version);
        match Dough::weigh(&batch.formula, batch.net_g, batch.loss, name, products) {
            Ok(dough) => doughs.push(dough),
            Err((_, products)) => missing.extend(empty_recipe(products)),
        }
    }
    let rest: Vec<ProductTotal> = products
        .iter()
        .map(|product| ProductTotal {
            product_id: product.product_id,
            name: product.name.clone(),
            ordered: product
                .to_bake()
                .saturating_sub(batched.get(&product.product_id).copied().unwrap_or(0)),
            sliced: 0,
            extras: crate::Extras::default(),
        })
        .collect();
    let unbatched = recipe_doughs(conn, &rest).await?;
    doughs.extend(unbatched.doughs);
    missing.extend(unbatched.missing);
    missing.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.product_id.cmp(&b.product_id))
    });
    Ok((Basis::Batches, Plan { doughs, missing }))
}

async fn recipe_doughs(conn: &mut PgConnection, products: &[ProductTotal]) -> Result<Plan, Error> {
    let ids: Vec<ProductId> = products.iter().map(|p| p.product_id).collect();
    let recipes = recipes::needs::product_recipes(&mut *conn, &ids).await?;
    let mut formulas = HashMap::new();
    for recipe in &recipes {
        let Some((version_id, _)) = recipe.recipe.as_ref().and_then(|r| r.version) else {
            continue;
        };
        if let Entry::Vacant(slot) = formulas.entry(version_id) {
            slot.insert(recipes::recipes::formula(&mut *conn, version_id).await?);
        }
    }
    let bakery_loss = catalog::company::dough_loss(&mut *conn).await?;
    Ok(plan(products, &recipes, &formulas, bakery_loss))
}

/// The preferments to build for `doughs`: those whose recipe has a build extra.
///
/// # Errors
/// [`Error::Recipes`].
pub async fn builds<'a>(
    conn: &mut PgConnection,
    doughs: impl IntoIterator<Item = &'a [(SubRecipe, u64)]> + Clone,
) -> Result<Vec<Build>, Error> {
    let mut ids: Vec<RecipeId> = doughs
        .clone()
        .into_iter()
        .flatten()
        .map(|(sub, _)| sub.recipe_id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let extras = recipes::recipes::build_extras(conn, &ids).await?;
    Ok(recipes::build::builds(doughs, &extras))
}

/// The ingredient needs of a bake day: orders (paid, confirmed, picked up) plus extra
/// production, as on the production list. After the order deadline they come from the
/// day's batches; see [`Basis`]. All reads see one snapshot of the database,
/// so call it outside a transaction.
///
/// # Errors
/// [`Error::BakeDays`] with `NotFound` for an unknown day, [`Error::Recipes`], or a
/// database error.
pub async fn ingredient_needs(
    conn: &mut PgConnection,
    day: BakeDayId,
    clock: &dyn Clock,
) -> Result<IngredientNeeds, Error> {
    let mut tx = crate::snapshot(conn).await?;
    let list = crate::production::totals(&mut tx, day).await?;
    let (basis, Plan { doughs, missing }) =
        doughs(&mut tx, &list.day, &list.products, clock).await?;
    let builds = builds(&mut tx, doughs.iter().map(|d| d.preferments.as_slice())).await?;
    let flours = recipes::ingredients::starter_flours(&mut tx).await?;
    tx.commit().await?;
    let ingredients = recipes::buying_list(
        doughs
            .iter()
            .map(|d| &d.grams)
            .chain(builds.iter().map(|b| &b.keep)),
        &flours,
    );
    Ok(IngredientNeeds {
        day: list.day,
        basis,
        ingredients,
        doughs,
        builds,
        missing,
    })
}

/// A dough loss as shown: `1.5` or `2` (Dutch `1,5`), without the percent sign.
#[must_use]
pub fn loss_text(t: &Translator, loss: DoughLoss) -> String {
    let tenths = i64::from(loss.thousandths() / 100);
    if tenths % 10 == 0 {
        t.decimal(tenths / 10, 0)
    } else {
        t.decimal(tenths, 1)
    }
}

/// How a dough with a loss comes to its weight, in words: `10.800 kg for 12 pieces + 1.5%
/// loss = 10.962 kg`. `None` for a dough without loss.
///
/// # Errors
/// [`Error::I18n`].
pub fn loss_note(t: &Translator, dough: &Dough) -> Result<Option<String>, Error> {
    if dough.loss.is_none() {
        return Ok(None);
    }
    let mut args = FluentArgs::new();
    args.set("net", weight(t, dough.net_g)?);
    let pieces = i64::try_from(dough.pieces()).unwrap_or(i64::MAX);
    args.set("n", pieces);
    args.set("pieces", t.decimal(pieces, 0));
    args.set("pct", loss_text(t, dough.loss));
    args.set("total", weight(t, dough.grams.total())?);
    Ok(Some(t.t("needs-dough-loss", Some(&args))?))
}

/// A shopping list line's name: the ingredient's, or `Water for Desem` for the water of a
/// starter bought as its flour and water (ADR 0071).
///
/// # Errors
/// [`Error::I18n`].
pub fn need_name(t: &Translator, need: &Need) -> Result<String, Error> {
    if !need.starter_water {
        return Ok(need.ingredient.name.clone());
    }
    let mut args = FluentArgs::new();
    args.set("starter", need.ingredient.name.as_str());
    Ok(t.t("needs-starter-water", Some(&args))?)
}

/// What a flour's line holds for the starters fed with it, in words: `includes 928 g for
/// 1.856 kg Desem`. `None` for a line without starters.
///
/// # Errors
/// [`Error::I18n`].
pub fn need_note(t: &Translator, need: &Need) -> Result<Option<String>, Error> {
    if need.starters.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::with_capacity(need.starters.len());
    for (starter, starter_g, flour_g) in &need.starters {
        let mut args = FluentArgs::new();
        args.set("flour", weight(t, *flour_g)?);
        args.set("total", weight(t, *starter_g)?);
        args.set("starter", starter.name.as_str());
        parts.push(t.t("needs-starter-flour", Some(&args))?);
    }
    Ok(Some(parts.join("; ")))
}

/// A preferment's name: its recipe and version.
///
/// # Errors
/// [`Error::I18n`].
pub fn build_name(t: &Translator, build: &Build) -> Result<String, Error> {
    let mut args = FluentArgs::new();
    args.set("recipe", build.name.as_str());
    args.set("version", build.version.to_string());
    Ok(t.t("needs-dough-name", Some(&args))?)
}

/// A dough's name: its recipe and version, with the batch code for a batch.
///
/// # Errors
/// [`Error::I18n`].
pub fn dough_name(t: &Translator, dough: &Dough) -> Result<String, Error> {
    let mut args = FluentArgs::new();
    args.set("recipe", dough.recipe.as_str());
    args.set("version", dough.version.to_string());
    let id = match dough.batch {
        Some(code) => {
            args.set("code", code.to_string());
            "needs-dough-batch"
        }
        None => "needs-dough-name",
    };
    Ok(t.t(id, Some(&args))?)
}

/// `850 g` below a kilogram, `12.345 kg` from there (Dutch `12,345 kg`): always exact to the
/// gram.
///
/// # Errors
/// [`Error::I18n`].
pub fn weight(t: &Translator, grams: u64) -> Result<String, Error> {
    let scaled = i64::try_from(grams).unwrap_or(i64::MAX);
    let (id, amount) = if grams < 1000 {
        ("needs-grams", t.decimal(scaled, 0))
    } else {
        ("needs-kilograms", t.decimal(scaled, 3))
    };
    let mut args = FluentArgs::new();
    args.set("amount", amount);
    Ok(t.t(id, Some(&args))?)
}

/// The ingredient needs as an A4 PDF.
///
/// # Errors
/// [`Error::I18n`] or [`Error::Pdf`].
pub fn ingredient_needs_pdf(needs: &IngredientNeeds, t: &Translator) -> Result<Vec<u8>, Error> {
    let data = paper::needs(needs, t)?;
    pdf::render(
        &pdf::NEEDS,
        &data,
        format!("ingredients-{}", needs.day.date),
    )
}

/// The shopping list as CSV for Dutch Excel: semicolons, whole grams, UTF-8 with a byte
/// order mark (ADR 0017). Products left out follow the ingredients, one row each.
///
/// # Errors
/// [`Error::I18n`] or [`Error::Csv`].
pub fn ingredient_needs_csv(needs: &IngredientNeeds, t: &Translator) -> Result<String, Error> {
    let csv_error = |e: csv::Error| Error::Csv(e.to_string());
    let mut writer = csv::WriterBuilder::new()
        .delimiter(b';')
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    writer
        .write_record([
            t.t("needs-ingredient", None)?,
            t.t("needs-csv-grams", None)?,
        ])
        .map_err(csv_error)?;
    for need in &needs.ingredients {
        writer
            .write_record([
                spreadsheet_text(&need_name(t, need)?),
                need.grams.to_string(),
            ])
            .map_err(csv_error)?;
    }
    for missing in &needs.missing {
        let mut args = FluentArgs::new();
        args.set("product", missing.name.as_str());
        args.set("pieces", missing.pieces.to_string());
        args.set("reason", t.t(missing.reason.message_id(), None)?);
        writer
            .write_record([
                spreadsheet_text(&t.t("needs-csv-missing", Some(&args))?),
                String::new(),
            ])
            .map_err(csv_error)?;
    }
    let bytes = writer.into_inner().map_err(|e| Error::Csv(e.to_string()))?;
    let text = String::from_utf8(bytes).map_err(|e| Error::Csv(e.to_string()))?;
    Ok(format!("\u{feff}{text}"))
}

#[cfg(test)]
mod tests {
    use domain::{IngredientId, RecipeId};
    use proptest::prelude::*;
    use recipes::{IngredientRef, IngredientRole, Line, Part, Pct, RecipeInUse};

    use super::*;
    use crate::Extras;

    fn formula(lines: &[(i64, u32)]) -> Formula {
        Formula {
            lines: lines
                .iter()
                .map(|&(id, thousandths)| Line {
                    pct: Pct::from_thousandths(thousandths),
                    part: Part::Ingredient(IngredientRef {
                        id: IngredientId::new(id),
                        name: format!("Ingrediënt {id}"),
                        role: IngredientRole::Other,
                        hydration: None,
                    }),
                })
                .collect(),
        }
    }

    /// A product: pieces ordered and extra, its dough weight, and which of three
    /// versions it uses (3 means no version, 4 no recipe). Version 2 has no lines.
    fn any_product() -> impl Strategy<Value = (u32, u32, u32, usize)> {
        (0u32..500, 0u32..50, 0u32..2_000, 0usize..5)
    }

    proptest! {
        #[test]
        fn every_piece_is_either_in_the_grams_or_listed_as_missing(
            products in prop::collection::vec(any_product(), 0..12),
            lines in prop::collection::vec((1i64..6, 1u32..200_000), 1..6),
        ) {
            let formulas: HashMap<RecipeVersionId, Formula> = [
                (RecipeVersionId::new(0), formula(&lines)),
                (RecipeVersionId::new(1), formula(&[(1, 100_000), (2, 70_000)])),
                (RecipeVersionId::new(2), formula(&[])),
            ]
            .into_iter()
            .collect();
            let totals: Vec<ProductTotal> = products
                .iter()
                .enumerate()
                .map(|(i, &(ordered, extra, _, _))| ProductTotal {
                    product_id: ProductId::new(i64::try_from(i).unwrap()),
                    name: format!("Product {i}"),
                    ordered: u64::from(ordered),
                    sliced: 0,
                    extras: Extras { freezer: u64::from(extra), ..Extras::default() },
                })
                .collect();
            let recipes: Vec<ProductRecipe> = products
                .iter()
                .enumerate()
                .map(|(i, &(_, _, dough, which))| ProductRecipe {
                    product_id: ProductId::new(i64::try_from(i).unwrap()),
                    dough_g_per_piece: dough,
                    recipe: (which < 4).then(|| RecipeInUse {
                        recipe_id: RecipeId::new(i64::try_from(which).unwrap()),
                        name: format!("Recept {which}"),
                        version: (which < 3).then(|| {
                            (RecipeVersionId::new(i64::try_from(which).unwrap()), 1)
                        }),
                        dough_loss: None,
                    }),
                })
                .collect();

            let plan = plan(&totals, &recipes, &formulas, DoughLoss::NONE);
            let list = recipes::shopping_list(plan.doughs.iter().map(|d| &d.grams));

            let mut expected = 0;
            for (total, recipe) in totals.iter().zip(&recipes) {
                let pieces = total.to_bake();
                let in_doughs = plan
                    .doughs
                    .iter()
                    .flat_map(|d| &d.products)
                    .filter(|p| p.product_id == total.product_id)
                    .count();
                let listed = plan.missing.iter().filter(|m| m.product_id == total.product_id).count();
                if pieces == 0 {
                    prop_assert_eq!(in_doughs + listed, 0);
                    continue;
                }
                prop_assert_eq!(in_doughs + listed, 1);
                if in_doughs == 1 {
                    expected += pieces * u64::from(recipe.dough_g_per_piece);
                }
            }
            prop_assert_eq!(list.iter().map(|n| n.grams).sum::<u64>(), expected);
            for dough in &plan.doughs {
                let target: u64 = dough
                    .products
                    .iter()
                    .map(|p| p.pieces * u64::from(p.dough_g_per_piece))
                    .sum();
                prop_assert_eq!(dough.grams.total(), target);
            }
            for need in &list {
                prop_assert_eq!(need.parts.iter().map(|(_, g)| g).sum::<u64>(), need.grams);
            }
        }
    }

    fn loss(thousandths: i64) -> DoughLoss {
        DoughLoss::from_thousandths(thousandths).unwrap()
    }

    /// One product of `pieces` at `dough` grams on version 0, whose recipe has `own` loss.
    fn one_product(
        pieces: u64,
        dough: u32,
        own: Option<DoughLoss>,
    ) -> (Vec<ProductTotal>, Vec<ProductRecipe>) {
        let totals = vec![ProductTotal {
            product_id: ProductId::new(1),
            name: "Landbrood".to_owned(),
            ordered: pieces,
            sliced: 0,
            extras: Extras::default(),
        }];
        let recipes = vec![ProductRecipe {
            product_id: ProductId::new(1),
            dough_g_per_piece: dough,
            recipe: Some(RecipeInUse {
                recipe_id: RecipeId::new(1),
                name: "Landbrood".to_owned(),
                version: Some((RecipeVersionId::new(0), 4)),
                dough_loss: own,
            }),
        }];
        (totals, recipes)
    }

    fn bread() -> HashMap<RecipeVersionId, Formula> {
        HashMap::from([(
            RecipeVersionId::new(0),
            formula(&[(1, 100_000), (2, 72_000), (3, 2_000)]),
        )])
    }

    #[test]
    fn twelve_loaves_of_900_g_with_one_and_a_half_percent_loss() {
        let (totals, recipes) = one_product(12, 900, None);
        let plan = plan(&totals, &recipes, &bread(), loss(1_500));
        let dough = &plan.doughs[0];
        assert_eq!(dough.net_g, 10_800);
        assert_eq!(dough.loss, loss(1_500));
        assert_eq!(dough.grams.total(), 10_962);
        assert_eq!(dough.pieces(), 12);
        assert_eq!(dough.products[0].dough_g_per_piece, 900);
        let t = Translator::english().unwrap();
        assert_eq!(
            loss_note(&t, dough).unwrap().as_deref(),
            Some("10.800 kg for 12 pieces + 1.5% loss = 10.962 kg")
        );
    }

    #[test]
    fn a_recipes_own_loss_beats_the_bakerys() {
        let (totals, recipes) = one_product(12, 900, Some(loss(3_000)));
        let made = plan(&totals, &recipes, &bread(), loss(1_500));
        assert_eq!(made.doughs[0].loss, loss(3_000));
        assert_eq!(made.doughs[0].grams.total(), 10_800 + 324);

        let (totals, recipes) = one_product(12, 900, Some(DoughLoss::NONE));
        let made = plan(&totals, &recipes, &bread(), loss(1_500));
        assert_eq!(made.doughs[0].loss, DoughLoss::NONE);
        assert_eq!(made.doughs[0].grams.total(), 10_800);
        let t = Translator::english().unwrap();
        assert_eq!(loss_note(&t, &made.doughs[0]).unwrap(), None);
    }

    #[test]
    fn a_spare_piece_is_in_the_dough_weight() {
        let (mut totals, recipes) = one_product(12, 900, None);
        totals[0].extras.spare = 1;
        let plan = plan(&totals, &recipes, &bread(), DoughLoss::NONE);
        assert_eq!(plan.doughs[0].pieces(), 13);
        assert_eq!(plan.doughs[0].grams.total(), 13 * 900);
    }

    #[test]
    fn losses_show_with_at_most_one_decimal() {
        let (en, nl) = (Translator::english().unwrap(), Translator::dutch().unwrap());
        assert_eq!(loss_text(&en, loss(1_500)), "1.5");
        assert_eq!(loss_text(&nl, loss(1_500)), "1,5");
        assert_eq!(loss_text(&en, loss(2_000)), "2");
        assert_eq!(loss_text(&en, loss(10_000)), "10");
        assert_eq!(loss_text(&en, loss(100)), "0.1");
        assert_eq!(loss_text(&en, DoughLoss::NONE), "0");
    }

    proptest! {
        #[test]
        fn with_any_loss_the_ingredients_add_up_to_the_dough_with_loss(
            pieces in 1u64..500,
            dough in 1u32..2_000,
            lines in prop::collection::vec((1i64..6, 1u32..200_000), 1..6),
            bakery in 0i64..=100,
            own in prop::option::of(0i64..=100),
        ) {
            let formulas = HashMap::from([(RecipeVersionId::new(0), formula(&lines))]);
            let (totals, recipes) = one_product(pieces, dough, own.map(|t| loss(t * 100)));
            let plan = plan(&totals, &recipes, &formulas, loss(bakery * 100));
            let used = loss(own.unwrap_or(bakery) * 100);
            let net = pieces * u64::from(dough);
            let dough = &plan.doughs[0];
            prop_assert_eq!(dough.loss, used);
            prop_assert_eq!(dough.net_g, net);
            prop_assert_eq!(dough.grams.total(), used.with_loss(net));
            prop_assert_eq!(
                recipes::shopping_list([&dough.grams]).iter().map(|n| n.grams).sum::<u64>(),
                used.with_loss(net)
            );
            if used.is_none() {
                prop_assert_eq!(
                    &dough.grams,
                    &DoughGrams::from_formula(&formulas[&RecipeVersionId::new(0)], net).unwrap()
                );
            }
        }
    }
    #[test]
    fn weights_switch_to_kilograms_at_a_kilogram() {
        let t = Translator::dutch().unwrap();
        assert_eq!(weight(&t, 0).unwrap(), "0 g");
        assert_eq!(weight(&t, 999).unwrap(), "999 g");
        assert_eq!(weight(&t, 1000).unwrap(), "1,000 kg");
        assert_eq!(weight(&t, 1_234_567).unwrap(), "1.234,567 kg");
    }
}
