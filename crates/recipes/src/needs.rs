//! Ingredient needs (F15): grams per ingredient summed over the doughs of a bake day.
//!
//! A [`DoughGrams`] is one dough broken down to its ingredients in whole grams. A recipe
//! version scaled to a weight gives one ([`DoughGrams::from_formula`]); batches (F14a)
//! give one per batch from their own lines. [`shopping_list`] adds them up without any
//! further rounding, so every total is exactly the sum of its parts (ADR 0041).

use std::collections::HashMap;

use domain::{DoughLoss, IngredientId, ProductId, RecipeId, RecipeVersionId};
use sqlx::PgConnection;

use crate::Error;
use crate::formula::{
    Formula, IngredientRef, IngredientRole, ScaleError, Scaled, ingredient_totals,
};

/// One dough's ingredients in whole grams, each ingredient once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoughGrams {
    pub ingredients: Vec<(IngredientRef, u64)>,
}

impl DoughGrams {
    /// The recipe scaled to `grams` with the rounding rule of ADR 0037, sub-recipes
    /// resolved down to their ingredients. The ingredients add up to `grams` exactly.
    ///
    /// # Errors
    /// [`ScaleError::Empty`] when the recipe or one of its sub-recipes has no lines.
    pub fn from_formula(formula: &Formula, grams: u64) -> Result<Self, ScaleError> {
        Ok(Self::from_scaled(&formula.scale(grams)?))
    }

    /// The ingredients of a dough that is already scaled, each once.
    #[must_use]
    pub fn from_scaled(scaled: &[Scaled<'_>]) -> Self {
        Self {
            ingredients: ingredient_totals(scaled)
                .into_iter()
                .map(|(ingredient, grams)| (ingredient.clone(), grams))
                .collect(),
        }
    }

    #[must_use]
    pub fn total(&self) -> u64 {
        self.ingredients.iter().map(|(_, grams)| grams).sum()
    }
}

/// One line of the shopping list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    pub ingredient: IngredientRef,
    pub grams: u64,
    /// The grams each dough brings, as (index of the dough, grams); they add up to `grams`.
    pub parts: Vec<(usize, u64)>,
    /// The starters fed with this flour that are bought as it: each starter, its grams and
    /// the grams of this flour in them, which are part of `grams` (ADR 0071).
    pub starters: Vec<(IngredientRef, u64, u64)>,
    /// The line is the water of `ingredient`, a starter bought as its flour and water.
    pub starter_water: bool,
}

/// The flour each starter ingredient is fed with, by the starter's id (ADR 0071).
pub type StarterFlours = HashMap<IngredientId, IngredientRef>;

/// Grams per ingredient over all doughs, by name (ignoring case), then id.
pub fn shopping_list<'a>(doughs: impl IntoIterator<Item = &'a DoughGrams>) -> Vec<Need> {
    buying_list(doughs, &StarterFlours::new())
}

/// [`shopping_list`] with every starter in `flours` that has a hydration bought as its
/// flour and water: per dough its grams split as in [`IngredientRef::flour_and_water`],
/// the flour added to that flour's line and the water on a line of its own, so the list
/// still adds up to the doughs. Those water lines come last, by starter; a starter without
/// water has none.
pub fn buying_list<'a>(
    doughs: impl IntoIterator<Item = &'a DoughGrams>,
    flours: &StarterFlours,
) -> Vec<Need> {
    let mut list: Vec<Need> = Vec::new();
    for (index, dough) in doughs.into_iter().enumerate() {
        for (ingredient, grams) in &dough.ingredients {
            let fed = flours
                .get(&ingredient.id)
                .filter(|_| ingredient.role == IngredientRole::Starter)
                .zip(ingredient.hydration);
            let Some((flour, _)) = fed else {
                add(&mut list, ingredient, false, index, *grams);
                continue;
            };
            let split = ingredient.flour_and_water(*grams);
            let need = add(&mut list, flour, false, index, split.flour);
            match need
                .starters
                .iter_mut()
                .find(|(s, ..)| s.id == ingredient.id)
            {
                Some((_, starter_g, flour_g)) => {
                    *starter_g += grams;
                    *flour_g += split.flour;
                }
                None => need
                    .starters
                    .push((ingredient.clone(), *grams, split.flour)),
            }
            if split.water > 0 {
                add(&mut list, ingredient, true, index, split.water);
            }
        }
    }
    list.sort_by(|a, b| {
        a.starter_water
            .cmp(&b.starter_water)
            .then_with(|| {
                a.ingredient
                    .name
                    .to_lowercase()
                    .cmp(&b.ingredient.name.to_lowercase())
            })
            .then(a.ingredient.id.cmp(&b.ingredient.id))
    });
    list
}

fn add<'l>(
    list: &'l mut Vec<Need>,
    ingredient: &IngredientRef,
    starter_water: bool,
    dough: usize,
    grams: u64,
) -> &'l mut Need {
    let at = match list
        .iter()
        .position(|n| n.ingredient.id == ingredient.id && n.starter_water == starter_water)
    {
        Some(at) => {
            let need = &mut list[at];
            need.grams += grams;
            match need.parts.last_mut() {
                Some((last, sum)) if *last == dough => *sum += grams,
                _ => need.parts.push((dough, grams)),
            }
            at
        }
        None => {
            list.push(Need {
                ingredient: ingredient.clone(),
                grams,
                parts: vec![(dough, grams)],
                starters: Vec::new(),
                starter_water,
            });
            list.len() - 1
        }
    };
    &mut list[at]
}

/// The recipe a product is made from and the version production uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductRecipe {
    pub product_id: ProductId,
    pub dough_g_per_piece: u32,
    pub recipe: Option<RecipeInUse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeInUse {
    pub recipe_id: RecipeId,
    pub name: String,
    /// The version in use and its number; `None` when the recipe has none.
    pub version: Option<(RecipeVersionId, i32)>,
    /// The recipe's own dough loss; `None` follows the bakery's setting (ADR 0071).
    pub dough_loss: Option<DoughLoss>,
}

/// The recipe of each product in `products` that exists, by product id.
///
/// # Errors
/// [`Error::Db`], or [`Error::Corrupt`] for a negative dough weight.
pub async fn product_recipes(
    conn: &mut PgConnection,
    products: &[ProductId],
) -> Result<Vec<ProductRecipe>, Error> {
    let ids: Vec<i64> = products.iter().map(|id| id.get()).collect();
    sqlx::query!(
        r#"SELECT p.id, p.dough_g_per_piece, r.id AS "recipe_id?", r.name AS "recipe_name?",
            r.dough_loss_pct_x1000 AS "dough_loss?",
            v.id AS "version_id?", v.version AS "version?"
        FROM product p
        LEFT JOIN recipe r ON r.id = p.recipe_id
        LEFT JOIN recipe_version v ON v.id = r.current_version_id
        WHERE p.id = ANY($1)
        ORDER BY p.id"#,
        &ids,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        let dough_g_per_piece = u32::try_from(row.dough_g_per_piece)
            .map_err(|_| Error::Corrupt("negative dough weight".to_owned()))?;
        let recipe = match (row.recipe_id, row.recipe_name) {
            (Some(id), Some(name)) => Some(RecipeInUse {
                recipe_id: RecipeId::new(id),
                name,
                version: row
                    .version_id
                    .zip(row.version)
                    .map(|(id, version)| (RecipeVersionId::new(id), version)),
                dough_loss: row
                    .dough_loss
                    .map(|loss| {
                        DoughLoss::from_thousandths(i64::from(loss))
                            .ok_or_else(|| Error::Corrupt("recipe.dough_loss_pct_x1000".to_owned()))
                    })
                    .transpose()?,
            }),
            _ => None,
        };
        Ok(ProductRecipe {
            product_id: ProductId::new(row.id),
            dough_g_per_piece,
            recipe,
        })
    })
    .collect()
}
