#![forbid(unsafe_code)]
//! Ingredients and versioned recipes in baker's percentages (F14), ingredient needs per
//! bake day (F15), ingredient prices, standard cost, cost history and margins (F16, F16a), the
//! allergen roll-up (F17), and drafts proposed from recipe photos (F20).

pub mod build;
pub mod cost;
mod error;
pub mod fine;
pub mod flour;
pub mod formula;
pub mod health;
pub mod history;
pub mod import;
pub mod ingredients;
pub mod margin;
pub mod method;
pub mod needs;
pub mod prices;
pub mod recipes;
pub mod rollup;
pub mod schedule;
pub mod wholegrain;

pub use build::{Build, BuildExtra};
pub use error::Error;
pub use flour::{Amount, Share};
pub use formula::{
    Analysis, Base, FlourWater, Formula, IngredientRef, IngredientRole, LeafGrams, Line,
    MAX_STARTER_HYDRATION, Part, Pct, RecipeKind, ScaleError, Scaled, SubRecipe, dough_for_sum,
    ingredient_totals, leaf_grams, pct_for_grams,
};
pub use ingredients::{Ingredient, IngredientInput};
pub use method::{Method, MethodKind, Step, StepEdit};
pub use needs::{
    DoughGrams, Need, ProductRecipe, RecipeInUse, StarterFlours, buying_list, shopping_list,
};
pub use recipes::{
    DraftInput, LabelSetting, LineEdit, LineInput, LinePart, LineRow, LinkedProduct, Promotion,
    Recipe, RecipeInput, RecipeSummary, SubChoice, Version,
};

/// How many levels of sub-recipes a recipe may have below it.
pub const MAX_NESTING: usize = 3;
