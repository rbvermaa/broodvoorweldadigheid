//! Recipes and their versions (F14). A version is a draft until it freezes; a frozen
//! version never changes (database trigger), and editing it creates the next version.

use std::collections::HashMap;

use db::audit::{self, Actor};
use domain::{
    BatchId, Clock, DoughLoss, DoughTarget, IngredientId, ProductId, RecipeId, RecipeVersionId,
    StaffUserId,
};
use jiff::Timestamp;
use sqlx::{Acquire, PgConnection};

use crate::build::BuildExtra;
use crate::error::unique;
use crate::flour::{self, Amount, Edit, Share};
use crate::formula::{
    Formula, IngredientRef, IngredientRole, Line, Part, Pct, RecipeKind, SubRecipe,
};
use crate::{Error, Ingredient, IngredientInput, MAX_NESTING};

/// The highest lead time a version may record, in hours.
pub const MAX_LEAD_TIME_HOURS: i32 = 168;
/// The highest percentage of one line: 1000%.
pub const MAX_LINE_PCT: Pct = Pct::from_thousandths(1_000_000);
pub const MAX_LINES: usize = 60;
/// Advisory lock key for [`lock_graph`]; unique among the keys the crates use.
const GRAPH_LOCK: i64 = 0x7265_6369_7065_7331;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeInput {
    pub name: String,
    pub kind: RecipeKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recipe {
    pub id: RecipeId,
    pub name: String,
    pub kind: RecipeKind,
    /// The version production uses.
    pub current_version_id: Option<RecipeVersionId>,
    pub label: LabelSetting,
    /// Grams of dough for one piece; where a version opens and what a product made from
    /// the recipe starts with.
    pub dough_g_per_piece: Option<u32>,
    /// Dough lost between mixing and shaping; `None` follows the bakery's setting (ADR 0071).
    pub dough_loss: Option<DoughLoss>,
    /// What a preferment is built with on top of what the doughs use (ADR 0071).
    pub build_extra: Option<BuildExtra>,
    /// The dough temperature to aim for after mixing; `None` follows the bakery's (ADR 0072).
    pub dough_target: Option<DoughTarget>,
    pub bake_temp_c: Option<i32>,
    pub preheat_temp_c: Option<i32>,
}

/// How a recipe shows on the ingredient list of a recipe that uses it (F17, ADR 0046).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LabelSetting {
    /// As a compound ingredient with its own ingredients in brackets, or merged into the
    /// list; `None` follows [`RecipeKind::compound_by_default`].
    pub compound: Option<bool>,
    /// The compound ingredient's name; empty means the recipe's name.
    pub name: String,
}

/// The longest label name, in characters.
pub const MAX_LABEL_NAME: usize = 80;

/// The heaviest dough per piece, in grams; the same bound as a batch's.
pub const MAX_DOUGH_PER_PIECE_G: u32 = 1_000_000;

impl Recipe {
    /// Preheat and bake temperatures in °C. A blank field follows the other field.
    #[must_use]
    pub fn oven_temperatures(&self) -> Option<(i32, i32)> {
        Some((
            self.preheat_temp_c.or(self.bake_temp_c)?,
            self.bake_temp_c.or(self.preheat_temp_c)?,
        ))
    }

    /// The name this recipe has on an ingredient list as a compound ingredient; `None`
    /// when its ingredients merge into the list. Same rule as the database's
    /// `recipe_compound_name`.
    #[must_use]
    pub fn compound_name(&self) -> Option<&str> {
        let name = if self.label.name.is_empty() {
            &self.name
        } else {
            &self.label.name
        };
        self.label
            .compound
            .unwrap_or_else(|| self.kind.compound_by_default())
            .then_some(name.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeSummary {
    pub recipe: Recipe,
    pub current_version: Option<i32>,
    /// Names of the products made from this recipe.
    pub products: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub id: RecipeVersionId,
    pub recipe_id: RecipeId,
    pub version: i32,
    pub frozen_at: Option<Timestamp>,
    /// Information for the baker only; it drives no deadline (ADR 0027).
    pub lead_time_hours: Option<i32>,
    pub notes: String,
    /// The batch whose formula this version was saved from (F14b).
    pub promoted_from_batch_id: Option<BatchId>,
}

impl Version {
    #[must_use]
    pub const fn is_frozen(&self) -> bool {
        self.frozen_at.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinePart {
    Ingredient(IngredientId),
    Sub(RecipeVersionId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineInput {
    pub pct: Pct,
    pub part: LinePart,
}

/// A stored line, as the edit form shows it.
pub type LineRow = LineInput;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftInput {
    pub lines: Vec<LineInput>,
    pub lead_time_hours: Option<i32>,
    pub notes: String,
}

/// A version of another recipe that a line can use as sub-recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubChoice {
    pub version_id: RecipeVersionId,
    pub recipe_name: String,
    pub version: i32,
    pub kind: RecipeKind,
    pub frozen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedProduct {
    pub id: ProductId,
    pub name: String,
}

struct RecipeRow {
    id: i64,
    name: String,
    kind: String,
    current_version_id: Option<i64>,
    label_compound: Option<bool>,
    label_name: String,
    dough_g_per_piece: Option<i32>,
    dough_loss_pct_x1000: Option<i32>,
    build_extra_g: Option<i32>,
    build_extra_pct_x1000: Option<i32>,
    dough_target_tenths_c: Option<i32>,
    bake_temp_c: Option<i32>,
    preheat_temp_c: Option<i32>,
}

impl TryFrom<RecipeRow> for Recipe {
    type Error = Error;

    fn try_from(row: RecipeRow) -> Result<Self, Error> {
        let kind = row.kind.parse()?;
        let (bake_temp_c, preheat_temp_c) = if kind == RecipeKind::Dough {
            (row.bake_temp_c, row.preheat_temp_c)
        } else {
            (None, None)
        };
        Ok(Self {
            id: RecipeId::new(row.id),
            name: row.name,
            kind,
            bake_temp_c,
            preheat_temp_c,
            current_version_id: row.current_version_id.map(RecipeVersionId::new),
            label: LabelSetting {
                compound: row.label_compound,
                name: row.label_name,
            },
            dough_g_per_piece: row
                .dough_g_per_piece
                .map(u32::try_from)
                .transpose()
                .map_err(|_| Error::Corrupt("recipe.dough_g_per_piece".to_owned()))?,
            dough_loss: row
                .dough_loss_pct_x1000
                .map(|loss| {
                    DoughLoss::from_thousandths(i64::from(loss))
                        .ok_or_else(|| Error::Corrupt("recipe.dough_loss_pct_x1000".to_owned()))
                })
                .transpose()?,
            build_extra: build_extra(row.build_extra_g, row.build_extra_pct_x1000)?,
            dough_target: row
                .dough_target_tenths_c
                .map(|tenths| {
                    DoughTarget::from_tenths(i64::from(tenths))
                        .ok_or_else(|| Error::Corrupt("recipe.dough_target_tenths_c".to_owned()))
                })
                .transpose()?,
        })
    }
}

struct VersionRow {
    id: i64,
    recipe_id: i64,
    version: i32,
    frozen_at_us: Option<i64>,
    lead_time_hours: Option<i32>,
    notes: String,
    promoted_from_batch_id: Option<i64>,
}

impl TryFrom<VersionRow> for Version {
    type Error = Error;

    fn try_from(row: VersionRow) -> Result<Self, Error> {
        Ok(Self {
            id: RecipeVersionId::new(row.id),
            recipe_id: RecipeId::new(row.recipe_id),
            version: row.version,
            frozen_at: row.frozen_at_us.map(db::time::from_micros).transpose()?,
            lead_time_hours: row.lead_time_hours,
            notes: row.notes,
            promoted_from_batch_id: row.promoted_from_batch_id.map(BatchId::new),
        })
    }
}

fn validate_recipe(input: &RecipeInput) -> Result<(), Error> {
    if input.name.trim().is_empty() {
        return Err(Error::Invalid("name"));
    }
    Ok(())
}

fn validate_draft(input: &DraftInput) -> Result<(), Error> {
    if input
        .lead_time_hours
        .is_some_and(|hours| !(0..=MAX_LEAD_TIME_HOURS).contains(&hours))
    {
        return Err(Error::Invalid("lead_time_hours"));
    }
    if input.lines.len() > MAX_LINES {
        return Err(Error::Invalid("lines"));
    }
    if input
        .lines
        .iter()
        .any(|line| line.pct.thousandths() == 0 || line.pct > MAX_LINE_PCT)
    {
        return Err(Error::Invalid("pct"));
    }
    Ok(())
}

/// A new recipe with an empty draft version 1, which is its current version.
///
/// # Errors
/// [`Error::Invalid`] for an empty name, [`Error::Duplicate`] for a name in use.
pub async fn create(
    conn: &mut PgConnection,
    input: &RecipeInput,
) -> Result<(Recipe, Version), Error> {
    validate_recipe(input)?;
    let mut tx = conn.begin().await?;
    let recipe_id = sqlx::query_scalar!(
        "INSERT INTO recipe (name, kind) VALUES ($1, $2) RETURNING id",
        input.name.trim(),
        input.kind.code(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(unique)?;
    let version_id = sqlx::query_scalar!(
        "INSERT INTO recipe_version (recipe_id, version) VALUES ($1, 1) RETURNING id",
        recipe_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE recipe SET current_version_id = $2 WHERE id = $1",
        recipe_id,
        version_id,
    )
    .execute(&mut *tx)
    .await?;
    let recipe = get(&mut tx, RecipeId::new(recipe_id)).await?;
    let version = version(&mut tx, recipe.id, RecipeVersionId::new(version_id)).await?;
    tx.commit().await?;
    Ok((recipe, version))
}

/// Renames a recipe or changes its kind; versions stay as they are. The kind cannot
/// change while a frozen version uses one of its versions, since the kind decides what
/// counts as prefermented flour there.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Invalid`], [`Error::Duplicate`] or [`Error::InUse`].
pub async fn update(
    conn: &mut PgConnection,
    id: RecipeId,
    input: &RecipeInput,
) -> Result<Recipe, Error> {
    validate_recipe(input)?;
    change(conn, id, |_| input.clone()).await
}

/// Like [`update`], with the name and kind that `edit` makes of the recipe as stored, read
/// under the lock: one field saved on its own never undoes another saved meanwhile.
///
/// # Errors
/// As [`update`].
pub async fn change(
    conn: &mut PgConnection,
    id: RecipeId,
    edit: impl FnOnce(&Recipe) -> RecipeInput + Send,
) -> Result<Recipe, Error> {
    let mut tx = conn.begin().await?;
    // Taken before reading, so no freeze or other edit can slip in before the update.
    lock_graph(&mut tx).await?;
    let current = get(&mut tx, id).await?;
    let input = edit(&current);
    validate_recipe(&input)?;
    if current.kind != input.kind {
        let frozen_use = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM recipe_line l
                JOIN recipe_version v ON v.id = l.recipe_version_id
                JOIN recipe_version s ON s.id = l.sub_recipe_version_id
                WHERE s.recipe_id = $1 AND v.frozen_at IS NOT NULL) AS "used!""#,
            id.get(),
        )
        .fetch_one(&mut *tx)
        .await?;
        if frozen_use {
            return Err(Error::InUse);
        }
    }
    let updated = sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET name = $2, kind = $3 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        input.name.trim(),
        input.kind.code(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(unique)?
    .ok_or(Error::NotFound)?
    .try_into()?;
    tx.commit().await?;
    Ok(updated)
}

/// # Errors
/// [`Error::NotFound`] when there is no such recipe.
pub async fn get(conn: &mut PgConnection, id: RecipeId) -> Result<Recipe, Error> {
    sqlx::query_as!(
        RecipeRow,
        "SELECT id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c
        FROM recipe WHERE id = $1",
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Sets how the recipe shows on the ingredient list of recipes that use it. A change in
/// what that list shows clears the allergen approval of their products (trigger).
///
/// # Errors
/// [`Error::NotFound`], or [`Error::Invalid`] for a label name over [`MAX_LABEL_NAME`].
pub async fn set_label(
    conn: &mut PgConnection,
    id: RecipeId,
    setting: &LabelSetting,
) -> Result<Recipe, Error> {
    let name = setting.name.trim();
    if name.chars().count() > MAX_LABEL_NAME {
        return Err(Error::Invalid("label_name"));
    }
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let updated = sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET label_compound = $2, label_name = $3 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        setting.compound,
        name,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()?;
    tx.commit().await?;
    Ok(updated)
}

/// Sets the dough weight of one piece; `None` clears it.
///
/// # Errors
/// [`Error::NotFound`], or [`Error::Invalid`] (`dough_g_per_piece`) outside 1 to
/// [`MAX_DOUGH_PER_PIECE_G`].
pub async fn set_dough_per_piece(
    conn: &mut PgConnection,
    id: RecipeId,
    grams: Option<u32>,
) -> Result<Recipe, Error> {
    let grams = grams
        .map(|g| {
            i32::try_from(g)
                .ok()
                .filter(|_| (1..=MAX_DOUGH_PER_PIECE_G).contains(&g))
                .ok_or(Error::Invalid("dough_g_per_piece"))
        })
        .transpose()?;
    sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET dough_g_per_piece = $2 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        grams,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Sets the recipe's own dough loss, or clears it so the bakery's setting counts (ADR
/// 0071). Batches that exist keep the loss they were made with.
///
/// # Errors
/// [`Error::NotFound`].
pub async fn set_dough_loss(
    conn: &mut PgConnection,
    id: RecipeId,
    loss: Option<DoughLoss>,
) -> Result<Recipe, Error> {
    sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET dough_loss_pct_x1000 = $2 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        loss.map(|loss| i32::from(loss.thousandths())),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Sets the recipe's own dough temperature to aim for, or clears it so the bakery's counts
/// (ADR 0072).
///
/// # Errors
/// [`Error::NotFound`].
pub async fn set_dough_target(
    conn: &mut PgConnection,
    id: RecipeId,
    target: Option<DoughTarget>,
) -> Result<Recipe, Error> {
    sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET dough_target_tenths_c = $2 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        target.map(DoughTarget::tenths),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// # Errors
/// [`Error::NotFound`] for a missing or non-dough recipe, [`Error::Invalid`] outside 1–500 °C.
pub async fn set_bake_temp(
    conn: &mut PgConnection,
    id: RecipeId,
    value: Option<i32>,
) -> Result<Recipe, Error> {
    if value.is_some_and(|c| !(1..=500).contains(&c)) {
        return Err(Error::Invalid("bake_temp_c"));
    }
    sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET bake_temp_c = $2 WHERE id = $1 AND kind = 'dough'
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        value,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// # Errors
/// [`Error::NotFound`] for a missing or non-dough recipe, [`Error::Invalid`] outside 1–500 °C.
pub async fn set_preheat_temp(
    conn: &mut PgConnection,
    id: RecipeId,
    value: Option<i32>,
) -> Result<Recipe, Error> {
    if value.is_some_and(|c| !(1..=500).contains(&c)) {
        return Err(Error::Invalid("preheat_temp_c"));
    }
    sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET preheat_temp_c = $2 WHERE id = $1 AND kind = 'dough'
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        value,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Sets or clears what a preferment is built with on top of what the doughs use (ADR
/// 0071).
///
/// # Errors
/// [`Error::NotFound`], or [`Error::Invalid`] (`build_extra`) for a value out of range.
pub async fn set_build_extra(
    conn: &mut PgConnection,
    id: RecipeId,
    extra: Option<BuildExtra>,
) -> Result<Recipe, Error> {
    let (grams, pct) = match extra {
        None => (None, None),
        Some(BuildExtra::Grams(grams)) => (Some(grams), None),
        Some(BuildExtra::Pct(pct)) => (None, Some(pct.thousandths())),
    };
    let stored = |value: Option<u32>| {
        value
            .map(|v| i32::try_from(v).map_err(|_| Error::Invalid("build_extra")))
            .transpose()
    };
    sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET build_extra_g = $2, build_extra_pct_x1000 = $3 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        id.get(),
        stored(grams)?,
        stored(pct)?,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// The build extra of each of `recipes` that has one.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn build_extras(
    conn: &mut PgConnection,
    recipes: &[RecipeId],
) -> Result<HashMap<RecipeId, BuildExtra>, Error> {
    let ids: Vec<i64> = recipes.iter().map(|id| id.get()).collect();
    sqlx::query!(
        "SELECT id, build_extra_g, build_extra_pct_x1000 FROM recipe
        WHERE id = ANY($1) AND (build_extra_g IS NOT NULL OR build_extra_pct_x1000 IS NOT NULL)",
        &ids,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        let extra = build_extra(row.build_extra_g, row.build_extra_pct_x1000)?
            .ok_or_else(|| Error::Corrupt("recipe.build_extra".to_owned()))?;
        Ok((RecipeId::new(row.id), extra))
    })
    .collect()
}

fn build_extra(grams: Option<i32>, pct: Option<i32>) -> Result<Option<BuildExtra>, Error> {
    let corrupt = || Error::Corrupt("recipe.build_extra".to_owned());
    match (grams, pct) {
        (None, None) => Ok(None),
        (Some(grams), None) => BuildExtra::grams(i64::from(grams))
            .map(Some)
            .ok_or_else(corrupt),
        (None, Some(pct)) => BuildExtra::pct(i64::from(pct))
            .map(Some)
            .ok_or_else(corrupt),
        (Some(_), Some(_)) => Err(corrupt()),
    }
}

/// The heaviest dough weight kept from an import, in grams; the same bound as a batch's.
pub const MAX_SOURCE_DOUGH_G: u32 = 1_000_000;

/// Keeps the dough weight at which the recipe weighs what its photos say (F20).
///
/// # Errors
/// [`Error::NotFound`], or [`Error::Invalid`] (`source_dough_g`) outside 1 to
/// [`MAX_SOURCE_DOUGH_G`].
pub async fn set_source_dough(
    conn: &mut PgConnection,
    id: RecipeId,
    grams: u32,
) -> Result<(), Error> {
    let grams = i32::try_from(grams)
        .ok()
        .filter(|_| (1..=MAX_SOURCE_DOUGH_G).contains(&grams))
        .ok_or(Error::Invalid("source_dough_g"))?;
    let updated = sqlx::query!(
        "UPDATE recipe SET source_dough_g = $2 WHERE id = $1",
        id.get(),
        grams,
    )
    .execute(conn)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

/// The dough weight kept by [`set_source_dough`]; `None` when there is none, or no such
/// recipe.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn source_dough(conn: &mut PgConnection, id: RecipeId) -> Result<Option<u32>, Error> {
    sqlx::query_scalar!("SELECT source_dough_g FROM recipe WHERE id = $1", id.get())
        .fetch_optional(conn)
        .await?
        .flatten()
        .map(u32::try_from)
        .transpose()
        .map_err(|_| Error::Corrupt("recipe.source_dough_g".to_owned()))
}

/// The compound ingredient name of every recipe that shows as one (F17).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn compound_names(conn: &mut PgConnection) -> Result<HashMap<RecipeId, String>, Error> {
    let rows = sqlx::query_as!(
        RecipeRow,
        "SELECT id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c
        FROM recipe",
    )
    .fetch_all(conn)
    .await?;
    let mut names = HashMap::new();
    for row in rows {
        let recipe = Recipe::try_from(row)?;
        if let Some(name) = recipe.compound_name() {
            names.insert(recipe.id, name.to_owned());
        }
    }
    Ok(names)
}

/// Every recipe by name, with its current version number and the products made from it.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn list(conn: &mut PgConnection) -> Result<Vec<RecipeSummary>, Error> {
    let rows = sqlx::query!(
        r#"SELECT r.id, r.name, r.kind, r.current_version_id, r.label_compound, r.label_name,
            r.dough_g_per_piece, r.dough_loss_pct_x1000, r.build_extra_g, r.build_extra_pct_x1000,
            r.dough_target_tenths_c, r.bake_temp_c, r.preheat_temp_c,
            v.version AS "current_version?",
            coalesce(array_agg(p.name_nl ORDER BY p.name_nl) FILTER (WHERE p.id IS NOT NULL),
                '{}') AS "products!"
        FROM recipe r
        LEFT JOIN recipe_version v ON v.id = r.current_version_id
        LEFT JOIN product p ON p.recipe_id = r.id
        GROUP BY r.id, v.version
        ORDER BY lower(r.name), r.id"#,
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(RecipeSummary {
                recipe: RecipeRow {
                    id: row.id,
                    name: row.name,
                    kind: row.kind,
                    current_version_id: row.current_version_id,
                    label_compound: row.label_compound,
                    label_name: row.label_name,
                    dough_g_per_piece: row.dough_g_per_piece,
                    dough_loss_pct_x1000: row.dough_loss_pct_x1000,
                    build_extra_g: row.build_extra_g,
                    build_extra_pct_x1000: row.build_extra_pct_x1000,
                    dough_target_tenths_c: row.dough_target_tenths_c,
                    bake_temp_c: row.bake_temp_c,
                    preheat_temp_c: row.preheat_temp_c,
                }
                .try_into()?,
                current_version: row.current_version,
                products: row.products,
            })
        })
        .collect()
}

/// The versions of a recipe, newest first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn versions(conn: &mut PgConnection, recipe_id: RecipeId) -> Result<Vec<Version>, Error> {
    sqlx::query_as!(
        VersionRow,
        r#"SELECT id, recipe_id, version,
            (extract(epoch FROM frozen_at) * 1000000)::bigint AS frozen_at_us,
            lead_time_hours, notes, promoted_from_batch_id
        FROM recipe_version WHERE recipe_id = $1 ORDER BY version DESC"#,
        recipe_id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Version::try_from)
    .collect()
}

/// # Errors
/// [`Error::NotFound`] when the version does not exist or belongs to another recipe.
pub async fn version(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
) -> Result<Version, Error> {
    sqlx::query_as!(
        VersionRow,
        r#"SELECT id, recipe_id, version,
            (extract(epoch FROM frozen_at) * 1000000)::bigint AS frozen_at_us,
            lead_time_hours, notes, promoted_from_batch_id
        FROM recipe_version WHERE id = $1 AND recipe_id = $2"#,
        id.get(),
        recipe_id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// The lines of one version in order, without what they refer to.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn lines(conn: &mut PgConnection, id: RecipeVersionId) -> Result<Vec<LineRow>, Error> {
    sqlx::query!(
        "SELECT ingredient_id, sub_recipe_version_id, bakers_pct_x1000 FROM recipe_line
        WHERE recipe_version_id = $1 ORDER BY position",
        id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        let part = match (row.ingredient_id, row.sub_recipe_version_id) {
            (Some(id), None) => LinePart::Ingredient(IngredientId::new(id)),
            (None, Some(id)) => LinePart::Sub(RecipeVersionId::new(id)),
            _ => return Err(Error::Corrupt("recipe line part".to_owned())),
        };
        Ok(LineRow {
            pct: pct_from_db(row.bakers_pct_x1000)?,
            part,
        })
    })
    .collect()
}

fn pct_from_db(thousandths: i32) -> Result<Pct, Error> {
    u32::try_from(thousandths)
        .map(Pct::from_thousandths)
        .map_err(|_| Error::Corrupt("negative percentage".to_owned()))
}

struct FormulaRow {
    recipe_version_id: i64,
    bakers_pct_x1000: i32,
    ingredient_id: Option<i64>,
    ingredient_name: Option<String>,
    ingredient_role: Option<String>,
    ingredient_hydration: Option<i32>,
    sub_recipe_version_id: Option<i64>,
    sub_recipe_id: Option<i64>,
    sub_name: Option<String>,
    sub_version: Option<i32>,
    sub_kind: Option<String>,
}

/// The full formula of a version: every line with its ingredient or sub-recipe, down
/// through all sub-recipes.
///
/// # Errors
/// [`Error::Nesting`] when sub-recipes nest deeper than [`MAX_NESTING`] or loop.
pub async fn formula(conn: &mut PgConnection, id: RecipeVersionId) -> Result<Formula, Error> {
    let rows = sqlx::query_as!(
        FormulaRow,
        r#"WITH RECURSIVE reach (version_id, depth) AS (
            SELECT $1::bigint, 0
            UNION ALL
            SELECT l.sub_recipe_version_id, r.depth + 1
            FROM recipe_line l JOIN reach r ON l.recipe_version_id = r.version_id
            WHERE l.sub_recipe_version_id IS NOT NULL AND r.depth < $2
        )
        SELECT l.recipe_version_id, l.bakers_pct_x1000,
            l.ingredient_id, i.name AS "ingredient_name?", i.role AS "ingredient_role?",
            i.starter_hydration_x1000 AS ingredient_hydration,
            l.sub_recipe_version_id, sv.recipe_id AS "sub_recipe_id?", sr.name AS "sub_name?",
            sv.version AS "sub_version?", sr.kind AS "sub_kind?"
        FROM recipe_line l
        LEFT JOIN ingredient i ON i.id = l.ingredient_id
        LEFT JOIN recipe_version sv ON sv.id = l.sub_recipe_version_id
        LEFT JOIN recipe sr ON sr.id = sv.recipe_id
        WHERE l.recipe_version_id IN (SELECT DISTINCT version_id FROM reach)
        ORDER BY l.recipe_version_id, l.position"#,
        id.get(),
        i32::try_from(MAX_NESTING).unwrap_or(i32::MAX),
    )
    .fetch_all(conn)
    .await?;
    let mut by_version: HashMap<i64, Vec<&FormulaRow>> = HashMap::new();
    for row in &rows {
        by_version
            .entry(row.recipe_version_id)
            .or_default()
            .push(row);
    }
    build(&by_version, id.get(), 0)
}

fn build(
    rows: &HashMap<i64, Vec<&FormulaRow>>,
    version_id: i64,
    depth: usize,
) -> Result<Formula, Error> {
    let lines = rows
        .get(&version_id)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|row| {
            let part = match row {
                FormulaRow {
                    ingredient_id: Some(id),
                    ingredient_name: Some(name),
                    ingredient_role: Some(role),
                    ..
                } => Part::Ingredient(IngredientRef {
                    id: IngredientId::new(*id),
                    name: name.clone(),
                    role: role.parse()?,
                    hydration: row.ingredient_hydration.map(pct_from_db).transpose()?,
                }),
                FormulaRow {
                    sub_recipe_version_id: Some(sub_id),
                    sub_recipe_id: Some(recipe_id),
                    sub_name: Some(name),
                    sub_version: Some(version),
                    sub_kind: Some(kind),
                    ..
                } => {
                    if depth >= MAX_NESTING {
                        return Err(Error::Nesting);
                    }
                    Part::Sub(SubRecipe {
                        version_id: RecipeVersionId::new(*sub_id),
                        recipe_id: RecipeId::new(*recipe_id),
                        name: name.clone(),
                        version: *version,
                        kind: kind.parse()?,
                        formula: build(rows, *sub_id, depth + 1)?,
                    })
                }
                _ => return Err(Error::Corrupt("recipe line part".to_owned())),
            };
            Ok(Line {
                pct: pct_from_db(row.bakers_pct_x1000)?,
                part,
            })
        })
        .collect::<Result<_, Error>>()?;
    Ok(Formula { lines })
}

/// Serialises every change to which versions use which (saving lines, freezing), so the
/// nesting check and the freeze cascade see the graph as it will be committed.
pub(crate) async fn lock_graph(conn: &mut PgConnection) -> Result<(), Error> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", GRAPH_LOCK)
        .execute(conn)
        .await?;
    Ok(())
}

async fn lock_recipe(conn: &mut PgConnection, id: RecipeId) -> Result<(), Error> {
    sqlx::query_scalar!("SELECT id FROM recipe WHERE id = $1 FOR UPDATE", id.get())
        .fetch_optional(conn)
        .await?
        .ok_or(Error::NotFound)?;
    Ok(())
}

async fn draft_of(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
) -> Result<Option<RecipeVersionId>, Error> {
    Ok(sqlx::query_scalar!(
        "SELECT id FROM recipe_version WHERE recipe_id = $1 AND frozen_at IS NULL",
        recipe_id.get(),
    )
    .fetch_optional(conn)
    .await?
    .map(RecipeVersionId::new))
}

async fn insert_next(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    lead_time_hours: Option<i32>,
    notes: &str,
) -> Result<RecipeVersionId, Error> {
    let id = sqlx::query_scalar!(
        "INSERT INTO recipe_version (recipe_id, version, lead_time_hours, notes)
        SELECT $1, coalesce(max(version), 0) + 1, $2, $3 FROM recipe_version WHERE recipe_id = $1
        RETURNING id",
        recipe_id.get(),
        lead_time_hours,
        notes,
    )
    .fetch_one(conn)
    .await?;
    Ok(RecipeVersionId::new(id))
}

/// Saves the lines, lead time and notes of a draft. Saving a frozen version creates the
/// next version with this content instead, and returns that one.
///
/// # Errors
/// [`Error::NotFound`] for an unknown version; [`Error::Invalid`] for a bad lead time,
/// percentage or line count, or a line naming an unknown ingredient or version;
/// [`Error::DraftExists`] when the version is frozen and the recipe already has a draft;
/// [`Error::Nesting`] when a line uses the recipe itself or nests too deep.
pub async fn save_draft(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    input: &DraftInput,
) -> Result<Version, Error> {
    validate_draft(input)?;
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let row = sqlx::query!(
        r#"SELECT recipe_id, frozen_at IS NOT NULL AS "frozen!" FROM recipe_version
        WHERE id = $1 FOR NO KEY UPDATE"#,
        id.get(),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let recipe_id = RecipeId::new(row.recipe_id);
    let target = if row.frozen {
        lock_recipe(&mut tx, recipe_id).await?;
        if let Some(draft) = draft_of(&mut tx, recipe_id).await? {
            return Err(Error::DraftExists(draft));
        }
        let next = insert_next(&mut tx, recipe_id, input.lead_time_hours, &input.notes).await?;
        crate::method::copy(&mut tx, id, next).await?;
        next
    } else {
        sqlx::query!(
            "UPDATE recipe_version SET lead_time_hours = $2, notes = $3 WHERE id = $1",
            id.get(),
            input.lead_time_hours,
            input.notes,
        )
        .execute(&mut *tx)
        .await?;
        id
    };
    write_lines(&mut tx, recipe_id, target, &input.lines).await?;
    let saved = version(&mut tx, recipe_id, target).await?;
    tx.commit().await?;
    Ok(saved)
}

/// Replaces the lines of a draft and checks that it and every version using it still load
/// within the nesting limit.
async fn write_lines(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    lines: &[LineInput],
) -> Result<(), Error> {
    replace_lines(conn, recipe_id, id, lines).await?;
    formula(conn, id).await?;
    for user in users(conn, id).await? {
        formula(conn, user).await?;
    }
    Ok(())
}

/// Gives the lines of a draft these percentages, in order. A draft whose new percentages
/// fall outside what a line may hold keeps its own, and its footer shows the total flour.
/// The caller holds the graph lock.
pub(crate) async fn set_pcts(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    pcts: &[Pct],
) -> Result<(), Error> {
    let recipe_id = lock_draft(conn, id).await?;
    let mut new_lines = lines(conn, id).await?;
    if new_lines.len() != pcts.len() {
        return Ok(());
    }
    for (line, pct) in new_lines.iter_mut().zip(pcts) {
        line.pct = *pct;
    }
    let draft = DraftInput {
        lines: new_lines,
        lead_time_hours: None,
        notes: String::new(),
    };
    if validate_draft(&draft).is_err() {
        return Ok(());
    }
    replace_lines(conn, recipe_id, id, &draft.lines).await
}

/// One change to one line of a draft. `position` counts from 0 in the version's order,
/// and `part` is what the line held when the page showed it, so a page that is out of
/// date changes nothing. A change to a flour line moves the other flour lines so they stay
/// at 100% together ([`crate::flour::apply`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEdit {
    Set {
        position: usize,
        part: LinePart,
        amount: Amount,
    },
    /// Adds the line at the end.
    Add {
        part: LinePart,
        amount: Amount,
    },
    Remove {
        position: usize,
        part: LinePart,
    },
    /// The line holds `to` instead, at its percentage.
    Swap {
        position: usize,
        part: LinePart,
        to: LinePart,
    },
}

/// Locks a draft for a change to its lines or details and returns its recipe.
pub(crate) async fn lock_draft(
    conn: &mut PgConnection,
    id: RecipeVersionId,
) -> Result<RecipeId, Error> {
    let row = sqlx::query!(
        r#"SELECT recipe_id, frozen_at IS NOT NULL AS "frozen!" FROM recipe_version
        WHERE id = $1 FOR NO KEY UPDATE"#,
        id.get(),
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    if row.frozen {
        return Err(Error::Frozen);
    }
    Ok(RecipeId::new(row.recipe_id))
}

/// The version's lines as the flour rules see them; `formula` holds the same lines in the
/// same order.
fn shares(formula: &Formula) -> Vec<Share> {
    formula
        .lines
        .iter()
        .map(|line| Share {
            pct: line.pct,
            flour: matches!(&line.part, Part::Ingredient(i) if i.role == IngredientRole::Flour),
        })
        .collect()
}

async fn is_flour_part(conn: &mut PgConnection, part: LinePart) -> Result<bool, Error> {
    let LinePart::Ingredient(id) = part else {
        return Ok(false);
    };
    match crate::ingredients::get(conn, id).await {
        Ok(ingredient) => Ok(ingredient.role == IngredientRole::Flour),
        Err(Error::NotFound) => Err(Error::Invalid("line")),
        Err(other) => Err(other),
    }
}

/// The lines after `edit`; `formula` holds what `lines` hold, with their ingredients.
async fn apply(
    conn: &mut PgConnection,
    lines: &[LineInput],
    formula: &Formula,
    edit: &LineEdit,
) -> Result<Vec<LineInput>, Error> {
    let at = |position: usize, part: LinePart| {
        lines
            .get(position)
            .filter(|line| line.part == part)
            .map(|_| position)
            .ok_or(Error::Invalid("line"))
    };
    let mut new_lines = lines.to_vec();
    let edit = match *edit {
        LineEdit::Set {
            position,
            part,
            amount,
        } => Edit::Set {
            index: at(position, part)?,
            amount,
        },
        LineEdit::Add { part, amount } => {
            new_lines.push(LineInput {
                pct: Pct::default(),
                part,
            });
            Edit::Add {
                flour: is_flour_part(conn, part).await?,
                amount,
            }
        }
        LineEdit::Remove { position, part } => {
            let index = at(position, part)?;
            new_lines.remove(index);
            Edit::Remove { index }
        }
        LineEdit::Swap { position, part, to } => {
            let index = at(position, part)?;
            new_lines[index].part = to;
            Edit::Swap {
                index,
                flour: is_flour_part(conn, to).await?,
            }
        }
    };
    let pcts = flour::apply(&shares(formula), &edit)?;
    for (line, pct) in new_lines.iter_mut().zip(pcts) {
        line.pct = pct;
    }
    Ok(new_lines)
}

/// A short fingerprint of a version's lines in order (FNV-1a, 64 bits). A page sends back
/// the stamp of the lines it showed, so a change made on an out-of-date page is refused.
#[must_use]
pub fn stamp(lines: &[LineInput]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for line in lines {
        let (kind, id) = match line.part {
            LinePart::Ingredient(id) => (b'i', id.get()),
            LinePart::Sub(id) => (b'v', id.get()),
        };
        let bytes = [kind]
            .into_iter()
            .chain(id.to_le_bytes())
            .chain(line.pct.thousandths().to_le_bytes());
        for byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

/// Changes one line of a draft and keeps the others, its lead time and notes. `seen` is
/// the [`stamp`] of the lines the change was made on.
///
/// # Errors
/// [`Error::NotFound`] for an unknown version; [`Error::Frozen`] for a frozen one;
/// [`Error::Stale`] when the lines are no longer the ones `seen` stamps;
/// [`Error::Invalid`] (`"line"`) when the line at that position holds something else or
/// the new line names an unknown ingredient or version, or as for [`save_draft`];
/// [`Error::Nesting`] as for [`save_draft`]; [`Error::FlourOnly`] or [`Error::FlourTooHigh`]
/// for a flour percentage that cannot keep the flour at 100% ([`crate::flour::apply`]).
/// A swap is recorded in `audit_log` ([`AUDIT_LINE_SWAPPED`]); other line edits are not.
pub async fn edit_line(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    by: StaffUserId,
    id: RecipeVersionId,
    seen: &str,
    edit: &LineEdit,
) -> Result<Version, Error> {
    let mut tx = conn.begin().await?;
    let (saved, old) = change_line(&mut tx, id, seen, edit).await?;
    if let LineEdit::Swap { position, part, to } = *edit
        && part != to
    {
        let new = formula(&mut tx, id).await?;
        audit::record(
            &mut tx,
            &audit::Entry {
                entity: AUDIT_ENTITY,
                entity_id: saved.recipe_id.get(),
                action: AUDIT_LINE_SWAPPED,
                before: Some(serde_json::json!({
                    "part": part_json(old.lines.get(position)),
                })),
                after: Some(serde_json::json!({
                    "version_id": id.get(),
                    "version": saved.version,
                    "position": position,
                    "part": part_json(new.lines.get(position)),
                })),
                actor: Actor::Staff(by),
                at: clock.now(),
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(saved)
}

/// The ingredient or sub-recipe of a line, with the name it had then.
fn part_json(line: Option<&Line>) -> serde_json::Value {
    match line.map(|line| &line.part) {
        Some(Part::Ingredient(ingredient)) => serde_json::json!({
            "ingredient_id": ingredient.id.get(),
            "name": ingredient.name,
        }),
        Some(Part::Sub(sub)) => serde_json::json!({
            "version_id": sub.version_id.get(),
            "name": sub.name,
            "version": sub.version,
        }),
        None => serde_json::Value::Null,
    }
}

/// [`edit_line`] without the audit entry; gives the saved version and the formula before.
async fn change_line(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    seen: &str,
    edit: &LineEdit,
) -> Result<(Version, Formula), Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let recipe_id = lock_draft(&mut tx, id).await?;
    let old_lines = lines(&mut tx, id).await?;
    if stamp(&old_lines) != seen {
        return Err(Error::Stale);
    }
    let old = formula(&mut tx, id).await?;
    let new_lines = apply(&mut tx, &old_lines, &old, edit).await?;
    validate_draft(&DraftInput {
        lines: new_lines.clone(),
        lead_time_hours: None,
        notes: String::new(),
    })?;
    write_lines(&mut tx, recipe_id, id, &new_lines).await?;
    let saved = version(&mut tx, recipe_id, id).await?;
    tx.commit().await?;
    Ok((saved, old))
}

/// "Bloem herverdelen naar 100%": scales the version's own flour lines in proportion to
/// exactly 100% ([`crate::flour::to_hundred`]); the other lines keep their percentages. A
/// draft changes in place. A frozen version stays as it is: the next version is made
/// with the rebalanced lines, its lead time, notes and method, as saving a frozen version
/// does. Returns the version that holds the result.
///
/// # Errors
/// [`Error::NotFound`] when the version does not belong to the recipe; [`Error::Stale`]
/// as for [`edit_line`]; [`Error::DraftExists`] for a frozen version whose recipe already
/// has a draft; [`Error::Invalid`] (`"lines"`) when there is nothing to rebalance.
pub async fn rebalance_flour(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    seen: &str,
) -> Result<Version, Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let found = version(&mut tx, recipe_id, id).await?;
    let old_lines = lines(&mut tx, id).await?;
    if stamp(&old_lines) != seen {
        return Err(Error::Stale);
    }
    let shares = shares(&formula(&mut tx, id).await?);
    if flour::is_hundred(&shares) {
        return Err(Error::Invalid("lines"));
    }
    let new_lines: Vec<LineInput> = old_lines
        .iter()
        .zip(flour::to_hundred(&shares))
        .map(|(line, pct)| LineInput { pct, ..*line })
        .collect();
    validate_draft(&DraftInput {
        lines: new_lines.clone(),
        lead_time_hours: None,
        notes: String::new(),
    })?;
    let target = if found.is_frozen() {
        lock_recipe(&mut tx, recipe_id).await?;
        if let Some(draft) = draft_of(&mut tx, recipe_id).await? {
            return Err(Error::DraftExists(draft));
        }
        let next = insert_next(&mut tx, recipe_id, found.lead_time_hours, &found.notes).await?;
        crate::method::copy(&mut tx, id, next).await?;
        next
    } else {
        lock_draft(&mut tx, id).await?;
        id
    };
    write_lines(&mut tx, recipe_id, target, &new_lines).await?;
    let saved = version(&mut tx, recipe_id, target).await?;
    tx.commit().await?;
    Ok(saved)
}

/// Creates an ingredient and adds it as the last line of a draft at `amount`, in one
/// transaction. The graph lock comes first, in the same order as an ingredient update.
///
/// # Errors
/// As for [`crate::ingredients::create`] and [`edit_line`]; nothing is created on an error.
pub async fn add_new_ingredient(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    seen: &str,
    input: &IngredientInput,
    amount: Amount,
) -> Result<Ingredient, Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let created = crate::ingredients::create(&mut tx, input).await?;
    let add = LineEdit::Add {
        part: LinePart::Ingredient(created.id),
        amount,
    };
    change_line(&mut tx, id, seen, &add).await?;
    tx.commit().await?;
    Ok(created)
}

/// Saves the lead time of a draft; nothing else changes.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Frozen`], or [`Error::Invalid`] for a bad lead time.
pub async fn set_lead_time(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    lead_time_hours: Option<i32>,
) -> Result<Version, Error> {
    validate_draft(&DraftInput {
        lines: Vec::new(),
        lead_time_hours,
        notes: String::new(),
    })?;
    let mut tx = conn.begin().await?;
    let recipe_id = lock_draft(&mut tx, id).await?;
    sqlx::query!(
        "UPDATE recipe_version SET lead_time_hours = $2 WHERE id = $1",
        id.get(),
        lead_time_hours,
    )
    .execute(&mut *tx)
    .await?;
    let saved = version(&mut tx, recipe_id, id).await?;
    tx.commit().await?;
    Ok(saved)
}

/// Saves the notes of a draft, trimmed and with `\n` line ends; nothing else changes.
///
/// # Errors
/// [`Error::NotFound`] or [`Error::Frozen`].
pub async fn set_notes(
    conn: &mut PgConnection,
    id: RecipeVersionId,
    notes: &str,
) -> Result<Version, Error> {
    let notes = notes.replace("\r\n", "\n");
    let mut tx = conn.begin().await?;
    let recipe_id = lock_draft(&mut tx, id).await?;
    sqlx::query!(
        "UPDATE recipe_version SET notes = $2 WHERE id = $1",
        id.get(),
        notes.trim(),
    )
    .execute(&mut *tx)
    .await?;
    let saved = version(&mut tx, recipe_id, id).await?;
    tx.commit().await?;
    Ok(saved)
}

/// What keeps a recipe from being deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipeUsage {
    /// Products made from it, by name.
    pub products: Vec<String>,
    /// Other recipes with a version that uses one of its versions, by name.
    pub used_by: Vec<String>,
    /// Its frozen versions: they are history, and batches use them.
    pub frozen: i64,
}

impl RecipeUsage {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.products.is_empty() && self.used_by.is_empty() && self.frozen == 0
    }
}

/// # Errors
/// [`Error::Db`].
pub async fn usage(conn: &mut PgConnection, id: RecipeId) -> Result<RecipeUsage, Error> {
    let products = sqlx::query_scalar!(
        "SELECT name_nl FROM product WHERE recipe_id = $1 ORDER BY name_nl, id",
        id.get(),
    )
    .fetch_all(&mut *conn)
    .await?;
    let used_by = sqlx::query_scalar!(
        r#"SELECT r.name FROM recipe r
        WHERE r.id <> $1 AND EXISTS (SELECT 1 FROM recipe_version v
            JOIN recipe_line l ON l.recipe_version_id = v.id
            JOIN recipe_version s ON s.id = l.sub_recipe_version_id
            WHERE v.recipe_id = r.id AND s.recipe_id = $1)
        ORDER BY lower(r.name), r.id"#,
        id.get(),
    )
    .fetch_all(&mut *conn)
    .await?;
    let frozen = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM recipe_version
        WHERE recipe_id = $1 AND frozen_at IS NOT NULL"#,
        id.get(),
    )
    .fetch_one(conn)
    .await?;
    Ok(RecipeUsage {
        products,
        used_by,
        frozen,
    })
}

/// Deletes a recipe that nothing uses ([`usage`]), with its draft and its instructions.
///
/// # Errors
/// [`Error::NotFound`], or [`Error::InUse`] when something uses it.
pub async fn delete(conn: &mut PgConnection, id: RecipeId) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    lock_recipe(&mut tx, id).await?;
    if !usage(&mut tx, id).await?.is_empty() {
        return Err(Error::InUse);
    }
    // Versions before their steps and lines, in the order the method and line edits lock.
    sqlx::query!(
        "SELECT id FROM recipe_version WHERE recipe_id = $1 ORDER BY id FOR NO KEY UPDATE",
        id.get(),
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE recipe SET current_version_id = NULL WHERE id = $1",
        id.get()
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM recipe_step WHERE recipe_version_id IN
            (SELECT id FROM recipe_version WHERE recipe_id = $1)",
        id.get(),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM recipe_line WHERE recipe_version_id IN
            (SELECT id FROM recipe_version WHERE recipe_id = $1)",
        id.get(),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM recipe_version WHERE recipe_id = $1", id.get())
        .execute(&mut *tx)
        .await?;
    sqlx::query!("DELETE FROM recipe WHERE id = $1", id.get())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Every version that uses `id` as sub-recipe, directly or further up.
async fn users(
    conn: &mut PgConnection,
    id: RecipeVersionId,
) -> Result<Vec<RecipeVersionId>, Error> {
    Ok(sqlx::query_scalar!(
        r#"WITH RECURSIVE up (version_id) AS (
            SELECT $1::bigint
            UNION
            SELECT l.recipe_version_id
            FROM recipe_line l JOIN up u ON l.sub_recipe_version_id = u.version_id
        )
        SELECT version_id AS "version_id!" FROM up WHERE version_id <> $1"#,
        id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(RecipeVersionId::new)
    .collect())
}

async fn replace_lines(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    lines: &[LineInput],
) -> Result<(), Error> {
    let mut positions = Vec::with_capacity(lines.len());
    let mut ingredients = Vec::with_capacity(lines.len());
    let mut subs = Vec::with_capacity(lines.len());
    let mut pcts = Vec::with_capacity(lines.len());
    for (position, line) in lines.iter().enumerate() {
        positions.push(i32::try_from(position).unwrap_or(i32::MAX));
        let (ingredient, sub) = match line.part {
            LinePart::Ingredient(ingredient) => (Some(ingredient.get()), None),
            LinePart::Sub(sub) => (None, Some(sub.get())),
        };
        ingredients.push(ingredient);
        subs.push(sub);
        pcts.push(i32::try_from(line.pct.thousandths()).unwrap_or(i32::MAX));
    }
    let own = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM recipe_version
            WHERE id = ANY($1::bigint[]) AND recipe_id = $2) AS "own!""#,
        &subs.iter().flatten().copied().collect::<Vec<i64>>(),
        recipe_id.get(),
    )
    .fetch_one(&mut *conn)
    .await?;
    if own {
        return Err(Error::Nesting);
    }
    // Rewriting the same lines would clear the allergen approval of the products that
    // use this version (database trigger, ADR 0037).
    let unchanged = sqlx::query_scalar!(
        r#"SELECT NOT EXISTS (
            (SELECT position, ingredient_id, sub_recipe_version_id, bakers_pct_x1000
                FROM recipe_line WHERE recipe_version_id = $1
            EXCEPT ALL
            SELECT * FROM unnest($2::int[], $3::bigint[], $4::bigint[], $5::int[]))
            UNION ALL
            (SELECT * FROM unnest($2::int[], $3::bigint[], $4::bigint[], $5::int[])
            EXCEPT ALL
            SELECT position, ingredient_id, sub_recipe_version_id, bakers_pct_x1000
                FROM recipe_line WHERE recipe_version_id = $1)
        ) AS "unchanged!""#,
        id.get(),
        &positions,
        &ingredients as &[Option<i64>],
        &subs as &[Option<i64>],
        &pcts,
    )
    .fetch_one(&mut *conn)
    .await?;
    if unchanged {
        return Ok(());
    }
    sqlx::query!(
        "DELETE FROM recipe_line WHERE recipe_version_id = $1",
        id.get()
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO recipe_line
            (recipe_version_id, position, ingredient_id, sub_recipe_version_id, bakers_pct_x1000)
        SELECT $1, t.position, t.ingredient_id, t.sub_id, t.pct
        FROM unnest($2::int[], $3::bigint[], $4::bigint[], $5::int[])
            AS t (position, ingredient_id, sub_id, pct)",
        id.get(),
        &positions,
        &ingredients as &[Option<i64>],
        &subs as &[Option<i64>],
        &pcts,
    )
    .execute(&mut *conn)
    .await
    .map_err(|err| match &err {
        sqlx::Error::Database(db) if db.is_foreign_key_violation() => Error::Invalid("line"),
        _ => Error::Db(err),
    })?;
    Ok(())
}

/// The recipe's draft, made when there is none: the next version number with the lines,
/// lead time and notes of the newest version.
///
/// # Errors
/// [`Error::NotFound`] when there is no such recipe.
pub async fn new_version(conn: &mut PgConnection, recipe_id: RecipeId) -> Result<Version, Error> {
    let mut tx = conn.begin().await?;
    lock_recipe(&mut tx, recipe_id).await?;
    let id = match draft_of(&mut tx, recipe_id).await? {
        Some(draft) => draft,
        None => {
            let newest = sqlx::query!(
                "SELECT id, lead_time_hours, notes FROM recipe_version
                WHERE recipe_id = $1 ORDER BY version DESC LIMIT 1",
                recipe_id.get(),
            )
            .fetch_one(&mut *tx)
            .await?;
            let id = insert_next(&mut tx, recipe_id, newest.lead_time_hours, &newest.notes).await?;
            sqlx::query!(
                "INSERT INTO recipe_line
                    (recipe_version_id, position, ingredient_id, sub_recipe_version_id,
                    bakers_pct_x1000)
                SELECT $1, position, ingredient_id, sub_recipe_version_id, bakers_pct_x1000
                FROM recipe_line WHERE recipe_version_id = $2",
                id.get(),
                newest.id,
            )
            .execute(&mut *tx)
            .await?;
            crate::method::copy(&mut tx, RecipeVersionId::new(newest.id), id).await?;
            id
        }
    };
    let draft = version(&mut tx, recipe_id, id).await?;
    tx.commit().await?;
    Ok(draft)
}

/// A batch's formula to save as the next version of the recipe of `base`, the version the
/// batch was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Promotion {
    pub batch_id: BatchId,
    pub base: RecipeVersionId,
    pub lines: Vec<LineInput>,
    pub notes: String,
}

/// The version saved from this batch, if any.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn promoted_from(
    conn: &mut PgConnection,
    batch_id: BatchId,
) -> Result<Option<Version>, Error> {
    sqlx::query_as!(
        VersionRow,
        r#"SELECT id, recipe_id, version,
            (extract(epoch FROM frozen_at) * 1000000)::bigint AS frozen_at_us,
            lead_time_hours, notes, promoted_from_batch_id
        FROM recipe_version WHERE promoted_from_batch_id = $1
        ORDER BY version LIMIT 1"#,
        batch_id.get(),
    )
    .fetch_optional(conn)
    .await?
    .map(Version::try_from)
    .transpose()
}

/// Saves a batch's formula as a new draft, the next version of the recipe, with the
/// lead time of `base` (F14b). It does not become the version in use. Promoting the same
/// batch again returns the version made the first time.
///
/// # Errors
/// [`Error::NotFound`] for an unknown base; [`Error::DraftExists`] when the recipe already
/// has a draft; [`Error::Invalid`] or [`Error::Nesting`] as for [`save_draft`].
pub async fn promote(conn: &mut PgConnection, promotion: &Promotion) -> Result<Version, Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let base = sqlx::query!(
        "SELECT recipe_id, lead_time_hours FROM recipe_version WHERE id = $1",
        promotion.base.get(),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    let recipe_id = RecipeId::new(base.recipe_id);
    lock_recipe(&mut tx, recipe_id).await?;
    if let Some(done) = promoted_from(&mut tx, promotion.batch_id).await? {
        return Ok(done);
    }
    if let Some(draft) = draft_of(&mut tx, recipe_id).await? {
        return Err(Error::DraftExists(draft));
    }
    if promotion.lines.is_empty() {
        return Err(Error::Invalid("lines"));
    }
    validate_draft(&DraftInput {
        lines: promotion.lines.clone(),
        lead_time_hours: base.lead_time_hours,
        notes: String::new(),
    })?;
    let id = insert_next(&mut tx, recipe_id, base.lead_time_hours, &promotion.notes).await?;
    sqlx::query!(
        "UPDATE recipe_version SET promoted_from_batch_id = $2 WHERE id = $1",
        id.get(),
        promotion.batch_id.get(),
    )
    .execute(&mut *tx)
    .await?;
    crate::method::copy(&mut tx, promotion.base, id).await?;
    replace_lines(&mut tx, recipe_id, id, &promotion.lines).await?;
    formula(&mut tx, id).await?;
    let saved = version(&mut tx, recipe_id, id).await?;
    tx.commit().await?;
    Ok(saved)
}

/// Freezes a version and every sub-recipe version it uses, so its formula never changes.
/// Freezing a frozen version keeps its first time. Staff call it by hand; production
/// calls it when the first batch uses the version (F14a).
///
/// # Errors
/// [`Error::NotFound`] when the version does not belong to the recipe.
pub async fn freeze(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    clock: &dyn Clock,
) -> Result<Version, Error> {
    freeze_if(conn, recipe_id, id, clock, false).await
}

/// [`freeze`] for "Vastzetten": a draft whose own flour lines, or those of a draft
/// sub-recipe it would freeze, do not add up to exactly 100% stays a draft (ADR 0053). Production keeps [`freeze`], so a batch is never held
/// up by an old version.
///
/// # Errors
/// As for [`freeze`]; [`Error::FlourNotHundred`] with the version that is off and its sum.
pub async fn freeze_checked(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    clock: &dyn Clock,
) -> Result<Version, Error> {
    freeze_if(conn, recipe_id, id, clock, true).await
}

async fn freeze_if(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    clock: &dyn Clock,
    flour_checked: bool,
) -> Result<Version, Error> {
    let mut tx = conn.begin().await?;
    let found = version(&mut tx, recipe_id, id).await?;
    lock_graph(&mut tx).await?;
    let reach = reach_of(&mut tx, id).await?;
    if flour_checked && !found.is_frozen() {
        let subs = reach.iter().filter(|v| **v != id.get()).copied();
        for draft in std::iter::once(id.get()).chain(subs) {
            let draft = RecipeVersionId::new(draft);
            match lock_draft(&mut tx, draft).await {
                Ok(_) => {}
                Err(Error::Frozen) => continue,
                Err(other) => return Err(other),
            }
            let shares = shares(&formula(&mut tx, draft).await?);
            if !flour::is_hundred(&shares) {
                let sum = shares
                    .iter()
                    .filter(|share| share.flour)
                    .map(|share| share.pct.thousandths())
                    .fold(0, u32::saturating_add);
                return Err(Error::FlourNotHundred {
                    version: draft,
                    sum: Pct::from_thousandths(sum),
                });
            }
        }
    }
    sqlx::query!(
        "UPDATE recipe_version
        SET frozen_at = timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        WHERE id = ANY($1) AND frozen_at IS NULL",
        &reach,
        db::time::to_micros(clock.now()),
    )
    .execute(&mut *tx)
    .await?;
    let frozen = version(&mut tx, recipe_id, id).await?;
    tx.commit().await?;
    Ok(frozen)
}

/// `id` and every version below it, sorted.
async fn reach_of(conn: &mut PgConnection, id: RecipeVersionId) -> Result<Vec<i64>, Error> {
    Ok(sqlx::query_scalar!(
        r#"WITH RECURSIVE reach (version_id) AS (
            SELECT $1::bigint
            UNION
            SELECT l.sub_recipe_version_id
            FROM recipe_line l JOIN reach r ON l.recipe_version_id = r.version_id
            WHERE l.sub_recipe_version_id IS NOT NULL
        )
        SELECT version_id AS "version_id!" FROM reach ORDER BY version_id"#,
        id.get(),
    )
    .fetch_all(conn)
    .await?)
}

/// The `audit_log` entity and action that [`set_current`] records.
pub const AUDIT_ENTITY: &str = "recipe";
pub const AUDIT_TAKEN_INTO_USE: &str = "taken_into_use";
/// A recipe made from photos (F20); `after` names the import and the draft.
pub const AUDIT_IMPORTED: &str = "imported";
/// A line of a draft swapped for another ingredient or sub-recipe ([`edit_line`]).
pub const AUDIT_LINE_SWAPPED: &str = "line_swapped";

/// Makes `id` the version production uses and records the change in `audit_log`, in the
/// same transaction ([`taken_into_use`]). Choosing the current version again records
/// nothing.
///
/// # Errors
/// [`Error::NotFound`] when the version does not belong to the recipe.
pub async fn set_current(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    recipe_id: RecipeId,
    id: RecipeVersionId,
    by: StaffUserId,
) -> Result<Recipe, Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    let chosen = version(&mut tx, recipe_id, id).await?;
    let before = get(&mut tx, recipe_id).await?.current_version_id;
    let recipe: Recipe = sqlx::query_as!(
        RecipeRow,
        "UPDATE recipe SET current_version_id = $2 WHERE id = $1
        RETURNING id, name, kind, current_version_id, label_compound, label_name, dough_g_per_piece,
            dough_loss_pct_x1000, build_extra_g, build_extra_pct_x1000, dough_target_tenths_c,
            bake_temp_c, preheat_temp_c",
        recipe_id.get(),
        id.get(),
    )
    .fetch_one(&mut *tx)
    .await?
    .try_into()?;
    if before != Some(id) {
        audit::record(
            &mut tx,
            &audit::Entry {
                entity: AUDIT_ENTITY,
                entity_id: recipe_id.get(),
                action: AUDIT_TAKEN_INTO_USE,
                before: Some(serde_json::json!({
                    "version_id": before.map(RecipeVersionId::get),
                })),
                after: Some(serde_json::json!({
                    "version_id": id.get(),
                    "version": chosen.version,
                })),
                actor: Actor::Staff(by),
                at: clock.now(),
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(recipe)
}

/// A version taken into use with [`set_current`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenIntoUse {
    pub version_id: RecipeVersionId,
    pub version: i32,
    pub at: Timestamp,
    /// The version current until then; `None` when the recipe had none.
    pub replaced: Option<RecipeVersionId>,
}

/// When each version of the recipe was taken into use, oldest first. A version is in use
/// from its `at` until the next one's. Only [`set_current`] calls are recorded, so version 1,
/// current from the recipe's creation, has no line.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn taken_into_use(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
) -> Result<Vec<TakenIntoUse>, Error> {
    sqlx::query!(
        r#"SELECT v.id, v.version, (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!",
            (a.before ->> 'version_id')::bigint AS replaced
        FROM audit_log a
        JOIN recipe_version v ON v.id = (a.after ->> 'version_id')::bigint
        WHERE a.entity = $1 AND a.action = $2 AND a.entity_id = $3
        ORDER BY a.at, a.id"#,
        AUDIT_ENTITY,
        AUDIT_TAKEN_INTO_USE,
        recipe_id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(TakenIntoUse {
            version_id: RecipeVersionId::new(row.id),
            version: row.version,
            at: db::time::from_micros(row.at_us)?,
            replaced: row.replaced.map(RecipeVersionId::new),
        })
    })
    .collect()
}

/// Versions of other recipes that a line of `recipe_id` can use, by recipe name and newest
/// version first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn sub_choices(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
) -> Result<Vec<SubChoice>, Error> {
    sqlx::query!(
        r#"SELECT v.id, r.name, v.version, r.kind, v.frozen_at IS NOT NULL AS "frozen!"
        FROM recipe_version v JOIN recipe r ON r.id = v.recipe_id
        WHERE r.id <> $1
        ORDER BY lower(r.name), r.id, v.version DESC"#,
        recipe_id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(SubChoice {
            version_id: RecipeVersionId::new(row.id),
            recipe_name: row.name,
            version: row.version,
            kind: row.kind.parse()?,
            frozen: row.frozen,
        })
    })
    .collect()
}

/// The products made from a recipe, by name.
///
/// # Errors
/// [`Error::Db`].
pub async fn products(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
) -> Result<Vec<LinkedProduct>, Error> {
    Ok(sqlx::query!(
        "SELECT id, name_nl FROM product WHERE recipe_id = $1 ORDER BY name_nl, id",
        recipe_id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| LinkedProduct {
        id: ProductId::new(row.id),
        name: row.name_nl,
    })
    .collect())
}

/// The recipe of each product made from one, by product.
///
/// # Errors
/// [`Error::Db`].
pub async fn product_recipes(
    conn: &mut PgConnection,
) -> Result<HashMap<ProductId, (RecipeId, String)>, Error> {
    Ok(sqlx::query!(
        "SELECT p.id, r.id AS recipe_id, r.name FROM product p JOIN recipe r ON r.id = p.recipe_id"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        (
            ProductId::new(row.id),
            (RecipeId::new(row.recipe_id), row.name),
        )
    })
    .collect())
}

/// Makes the product use this recipe, replacing any recipe it had.
///
/// # Errors
/// [`Error::NotFound`] when the recipe or the product does not exist.
pub async fn link_product(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    product_id: ProductId,
) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    get(&mut tx, recipe_id).await?;
    let done = sqlx::query!(
        "UPDATE product SET recipe_id = $1 WHERE id = $2",
        recipe_id.get(),
        product_id.get(),
    )
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    tx.commit().await?;
    Ok(())
}

/// Takes the recipe off the product; nothing happens when it uses another recipe.
///
/// # Errors
/// [`Error::Db`].
pub async fn unlink_product(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
    product_id: ProductId,
) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    lock_graph(&mut tx).await?;
    sqlx::query!(
        "UPDATE product SET recipe_id = NULL WHERE id = $1 AND recipe_id = $2",
        product_id.get(),
        recipe_id.get(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_percentages_must_not_be_negative() {
        assert_eq!(pct_from_db(100_000).unwrap(), Pct::HUNDRED);
        let negative = pct_from_db(-1);
        assert!(
            matches!(&negative, Err(Error::Corrupt(m)) if m == "negative percentage"),
            "{negative:?}"
        );
    }
}
