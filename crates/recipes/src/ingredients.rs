//! Ingredients: name, role, allergens and the name on the ingredient list (F14, F10).

use std::collections::BTreeSet;

use domain::{Allergen, IngredientId, RecipeId, RecipeVersionId};
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::cost::Fallbacks;
use crate::error::unique;
use crate::formula::{IngredientRef, IngredientRole, MAX_STARTER_HYDRATION, Pct};
use crate::needs::StarterFlours;
use crate::recipes::{formula, lock_graph, set_pcts};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngredientInput {
    pub name: String,
    /// The name on the product's ingredient list; empty means the same as `name`.
    pub label_name: String,
    pub role: IngredientRole,
    /// Water per 100 g of flour; required for a starter and ignored for other roles.
    pub hydration: Option<Pct>,
    pub supplier_name: String,
    pub allergens: BTreeSet<Allergen>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ingredient {
    pub id: IngredientId,
    pub name: String,
    pub label_name: String,
    pub role: IngredientRole,
    /// Water per 100 g of flour of a starter; `None` for other roles.
    pub hydration: Option<Pct>,
    /// The flour a starter is fed with, for buying and costing; `None` for other roles
    /// (ADR 0071). Saved with [`set_starter_flour`].
    pub starter_flour: Option<IngredientId>,
    pub supplier_name: String,
    pub allergens: BTreeSet<Allergen>,
}

impl Ingredient {
    /// The input that stores this ingredient as it is.
    #[must_use]
    pub fn input(&self) -> IngredientInput {
        IngredientInput {
            name: self.name.clone(),
            label_name: self.label_name.clone(),
            role: self.role,
            hydration: self.hydration,
            supplier_name: self.supplier_name.clone(),
            allergens: self.allergens.clone(),
        }
    }

    #[must_use]
    pub fn label(&self) -> &str {
        if self.label_name.is_empty() {
            &self.name
        } else {
            &self.label_name
        }
    }
}

struct Row {
    id: i64,
    name: String,
    label_name: String,
    role: String,
    starter_hydration_x1000: Option<i32>,
    starter_flour_id: Option<i64>,
    supplier_name: String,
    allergens: Vec<String>,
}

fn allergens_from_db(codes: &[String]) -> Result<BTreeSet<Allergen>, Error> {
    codes
        .iter()
        .map(|code| code.parse().map_err(|e| Error::Corrupt(format!("{e}"))))
        .collect()
}

fn allergens_to_db(allergens: &BTreeSet<Allergen>) -> Vec<String> {
    allergens.iter().map(|a| a.code().to_owned()).collect()
}

impl TryFrom<Row> for Ingredient {
    type Error = Error;

    fn try_from(row: Row) -> Result<Self, Error> {
        Ok(Self {
            id: IngredientId::new(row.id),
            name: row.name,
            label_name: row.label_name,
            role: row.role.parse()?,
            hydration: row
                .starter_hydration_x1000
                .map(|h| {
                    u32::try_from(h)
                        .map(Pct::from_thousandths)
                        .map_err(|_| Error::Corrupt("negative hydration".to_owned()))
                })
                .transpose()?,
            starter_flour: row.starter_flour_id.map(IngredientId::new),
            supplier_name: row.supplier_name,
            allergens: allergens_from_db(&row.allergens)?,
        })
    }
}

/// The hydration to store: a starter's, checked, and none for other roles.
fn validate(input: &IngredientInput) -> Result<Option<Pct>, Error> {
    if input.name.trim().is_empty() {
        return Err(Error::Invalid("name"));
    }
    if input.role != IngredientRole::Starter {
        return Ok(None);
    }
    match input.hydration {
        Some(hydration) if hydration <= MAX_STARTER_HYDRATION => Ok(Some(hydration)),
        _ => Err(Error::Invalid("hydration")),
    }
}

fn hydration_to_db(hydration: Option<Pct>) -> Option<i32> {
    hydration.map(|h| i32::try_from(h.thousandths()).unwrap_or(i32::MAX))
}

/// # Errors
/// [`Error::Invalid`] for an empty name or a starter without a hydration from 0 to 500%,
/// [`Error::Duplicate`] for a name in use.
pub async fn create(conn: &mut PgConnection, input: &IngredientInput) -> Result<Ingredient, Error> {
    let hydration = validate(input)?;
    sqlx::query_as!(
        Row,
        r#"INSERT INTO ingredient
            (name, label_name, role, starter_hydration_x1000, supplier_name, allergens)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, name, label_name, role, starter_hydration_x1000, starter_flour_id,
            supplier_name, allergens"#,
        input.name.trim(),
        input.label_name.trim(),
        input.role.code(),
        hydration_to_db(hydration),
        input.supplier_name.trim(),
        &allergens_to_db(&input.allergens),
    )
    .fetch_one(conn)
    .await
    .map_err(unique)?
    .try_into()
}

/// A frozen recipe version or a batch keeps its hydration, so the role of an ingredient
/// it uses, or a starter's hydration, cannot change. When a starter is involved, every draft that
/// uses the ingredient and has no flour lines of its own keeps its grams and total flour
/// ([`crate::Formula::rebased`], ADR 0053). A flour that a starter is fed with stays a
/// flour; an ingredient that stops being a starter loses its flour.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Invalid`] (`starter_flour` for a flour a starter is fed
/// with), [`Error::Duplicate`] or [`Error::InUse`].
pub async fn update(
    conn: &mut PgConnection,
    id: IngredientId,
    input: &IngredientInput,
) -> Result<Ingredient, Error> {
    change(conn, id, |_| input.clone()).await
}

/// [`update`] with the input made from the ingredient as stored, read under the same
/// lock, so saving one field keeps what another save just changed (ADR 0056).
///
/// # Errors
/// As [`update`].
pub async fn change(
    conn: &mut PgConnection,
    id: IngredientId,
    edit: impl FnOnce(&Ingredient) -> IngredientInput + Send,
) -> Result<Ingredient, Error> {
    let mut tx = conn.begin().await?;
    // Taken before reading, so no freeze or other edit can slip in before the update.
    lock_graph(&mut tx).await?;
    // Batch lines take only their batch lock; their foreign key waits for this row lock,
    // so a starter added to a batch meanwhile is seen by the check below.
    sqlx::query!(
        "SELECT id FROM ingredient WHERE id = $1 FOR UPDATE",
        id.get()
    )
    .fetch_optional(&mut *tx)
    .await?;
    let current = get(&mut tx, id).await?;
    let input = &edit(&current);
    let hydration = validate(input)?;
    if current.role == IngredientRole::Flour && input.role != IngredientRole::Flour {
        let feeds = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM ingredient WHERE starter_flour_id = $1) AS "feeds!""#,
            id.get(),
        )
        .fetch_one(&mut *tx)
        .await?;
        if feeds {
            return Err(Error::Invalid("starter_flour"));
        }
    }
    let counts_differently = current.role != input.role || current.hydration != hydration;
    let mut drafts = Vec::new();
    if counts_differently {
        let frozen_use = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM recipe_line l
                JOIN recipe_version v ON v.id = l.recipe_version_id
                WHERE l.ingredient_id = $1 AND v.frozen_at IS NOT NULL)
            OR EXISTS (SELECT 1 FROM batch_line WHERE ingredient_id = $1) AS "used!""#,
            id.get(),
        )
        .fetch_one(&mut *tx)
        .await?;
        if frozen_use {
            return Err(Error::InUse);
        }
        if current.role == IngredientRole::Starter || input.role == IngredientRole::Starter {
            for version in versions_using(&mut tx, id).await? {
                let before = formula(&mut tx, version).await?;
                drafts.push((version, before));
            }
        }
    }
    let updated = sqlx::query_as!(
        Row,
        r#"UPDATE ingredient SET name = $2, label_name = $3, role = $4,
            starter_hydration_x1000 = $5, supplier_name = $6, allergens = $7,
            starter_flour_id = CASE WHEN $4 = 'starter' THEN starter_flour_id END
        WHERE id = $1
        RETURNING id, name, label_name, role, starter_hydration_x1000, starter_flour_id,
            supplier_name, allergens"#,
        id.get(),
        input.name.trim(),
        input.label_name.trim(),
        input.role.code(),
        hydration_to_db(hydration),
        input.supplier_name.trim(),
        &allergens_to_db(&input.allergens),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(unique)?
    .ok_or(Error::NotFound)?
    .try_into()?;
    // Every new formula is read before any draft changes, so a sub-recipe rebased first
    // does not shift the figures of the drafts that use it.
    let mut rebased = Vec::new();
    for (version, before) in drafts {
        let after = formula(&mut tx, version).await?;
        rebased.extend(before.rebased(&after).map(|pcts| (version, pcts)));
    }
    for (version, pcts) in rebased {
        set_pcts(&mut tx, version, &pcts).await?;
    }
    tx.commit().await?;
    Ok(updated)
}

/// Every version that holds the ingredient, directly or through sub-recipes.
async fn versions_using(
    conn: &mut PgConnection,
    id: IngredientId,
) -> Result<Vec<RecipeVersionId>, Error> {
    Ok(sqlx::query_scalar!(
        r#"WITH RECURSIVE up (version_id) AS (
            SELECT recipe_version_id FROM recipe_line WHERE ingredient_id = $1
            UNION
            SELECT l.recipe_version_id
            FROM recipe_line l JOIN up u ON l.sub_recipe_version_id = u.version_id
        )
        SELECT u.version_id AS "version_id!" FROM up u
        JOIN recipe_version v ON v.id = u.version_id AND v.frozen_at IS NULL
        ORDER BY u.version_id"#,
        id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(RecipeVersionId::new)
    .collect())
}

/// A recipe with a version, draft or frozen, that holds the ingredient on a line of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedIn {
    pub recipe_id: RecipeId,
    pub name: String,
}

/// What still refers to an ingredient, so it cannot be deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    /// By name.
    pub recipes: Vec<UsedIn>,
    pub batch_lines: i64,
    pub prices: i64,
}

impl Usage {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty() && self.batch_lines == 0 && self.prices == 0
    }
}

/// # Errors
/// [`Error::Db`].
pub async fn usage(conn: &mut PgConnection, id: IngredientId) -> Result<Usage, Error> {
    let recipes = sqlx::query!(
        r#"SELECT r.id, r.name FROM recipe r
        WHERE EXISTS (SELECT 1 FROM recipe_version v
            JOIN recipe_line l ON l.recipe_version_id = v.id
            WHERE v.recipe_id = r.id AND l.ingredient_id = $1)
        ORDER BY lower(r.name), r.id"#,
        id.get(),
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| UsedIn {
        recipe_id: RecipeId::new(row.id),
        name: row.name,
    })
    .collect();
    let counts = sqlx::query!(
        r#"SELECT
            (SELECT count(*) FROM batch_line WHERE ingredient_id = $1) AS "batch_lines!",
            (SELECT count(*) FROM ingredient_price WHERE ingredient_id = $1) AS "prices!""#,
        id.get(),
    )
    .fetch_one(conn)
    .await?;
    Ok(Usage {
        recipes,
        batch_lines: counts.batch_lines,
        prices: counts.prices,
    })
}

/// Deletes an ingredient that nothing refers to.
///
/// # Errors
/// [`Error::InUse`] when a recipe line, batch line or price refers to it (the foreign
/// keys decide, so a line added meanwhile counts), [`Error::NotFound`].
pub async fn delete(conn: &mut PgConnection, id: IngredientId) -> Result<(), Error> {
    let deleted = sqlx::query!("DELETE FROM ingredient WHERE id = $1", id.get())
        .execute(conn)
        .await
        .map_err(|err| match &err {
            sqlx::Error::Database(db) if db.is_foreign_key_violation() => Error::InUse,
            _ => Error::Db(err),
        })?;
    if deleted.rows_affected() == 0 {
        return Err(Error::NotFound);
    }
    Ok(())
}

/// # Errors
/// [`Error::NotFound`] when there is no such ingredient.
pub async fn get(conn: &mut PgConnection, id: IngredientId) -> Result<Ingredient, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, name, label_name, role, starter_hydration_x1000, starter_flour_id,
            supplier_name, allergens
        FROM ingredient WHERE id = $1"#,
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Every ingredient by name.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn list(conn: &mut PgConnection) -> Result<Vec<Ingredient>, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, name, label_name, role, starter_hydration_x1000, starter_flour_id,
            supplier_name, allergens
        FROM ingredient ORDER BY lower(name), id"#,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Ingredient::try_from)
    .collect()
}

/// Sets or clears the flour a starter is fed with (ADR 0071). It changes no formula, so
/// a frozen version or a batch that uses the starter does not stop it.
///
/// # Errors
/// [`Error::NotFound`]; [`Error::Invalid`] (`starter_flour`) when the ingredient is not a
/// starter, or `flour` is not another ingredient with the flour role.
pub async fn set_starter_flour(
    conn: &mut PgConnection,
    id: IngredientId,
    flour: Option<IngredientId>,
) -> Result<Ingredient, Error> {
    let mut tx = conn.begin().await?;
    // The same lock as `change`, so a flour cannot stop being one while it is chosen.
    lock_graph(&mut tx).await?;
    let current = get(&mut tx, id).await?;
    if let Some(flour) = flour {
        let is_flour = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM ingredient WHERE id = $1 AND role = 'flour') AS "flour!""#,
            flour.get(),
        )
        .fetch_one(&mut *tx)
        .await?;
        if current.role != IngredientRole::Starter || flour == id || !is_flour {
            return Err(Error::Invalid("starter_flour"));
        }
    }
    let updated = sqlx::query_as!(
        Row,
        r#"UPDATE ingredient SET starter_flour_id = $2 WHERE id = $1
        RETURNING id, name, label_name, role, starter_hydration_x1000, starter_flour_id,
            supplier_name, allergens"#,
        id.get(),
        flour.map(IngredientId::get),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()?;
    tx.commit().await?;
    Ok(updated)
}

/// Every starter fed with a flour, with that flour ([`crate::needs::buying_list`]).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn starter_flours(conn: &mut PgConnection) -> Result<StarterFlours, Error> {
    sqlx::query!(
        r#"SELECT s.id AS starter, f.id, f.name, f.role
        FROM ingredient s JOIN ingredient f ON f.id = s.starter_flour_id"#,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok((
            IngredientId::new(row.starter),
            IngredientRef {
                id: IngredientId::new(row.id),
                name: row.name,
                role: row.role.parse()?,
                hydration: None,
            },
        ))
    })
    .collect()
}

/// How ingredients without a price of their own are priced: every water, and every
/// starter fed with a flour.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn fallbacks(conn: &mut PgConnection) -> Result<Fallbacks, Error> {
    let mut fallbacks = Fallbacks::default();
    for row in sqlx::query!(
        r#"SELECT id, role, starter_flour_id, starter_hydration_x1000 FROM ingredient
        WHERE role = 'water' OR starter_flour_id IS NOT NULL"#,
    )
    .fetch_all(conn)
    .await?
    {
        let id = IngredientId::new(row.id);
        match (row.starter_flour_id, row.starter_hydration_x1000) {
            (Some(flour), Some(hydration)) => {
                let hydration = u32::try_from(hydration)
                    .map_err(|_| Error::Corrupt("negative hydration".to_owned()))?;
                fallbacks.starters.insert(
                    id,
                    (IngredientId::new(flour), Pct::from_thousandths(hydration)),
                );
            }
            _ if row.role == IngredientRole::Water.code() => {
                fallbacks.water.insert(id);
            }
            _ => {}
        }
    }
    Ok(fallbacks)
}
