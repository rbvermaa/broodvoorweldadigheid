//! The water temperature helper on the batch page (F14a, ADR 0072): the water that brings
//! the dough to its target after mixing. A GET form, so nothing is stored; "Use this" posts
//! the answer to the bake record's water temperature field.

use domain::dough_temp::{WaterAdvice, WaterInputs, parse_temp};
use domain::{DoughTarget, Friction};
use production::batches::{Batch, LineRef};
use production::record;
use recipes::{IngredientRole, RecipeKind};

use super::super::form::{Errors, Fields};
use super::super::{Step, fail, t, t_with};
use super::{batch_path, production_error};
use crate::state::AppState;
use bakedays::BakeDay;

const TARGET: &str = "water_target";
const ROOM: &str = "water_room";
const FLOUR: &str = "water_flour";
const PREFERMENT: &str = "water_preferment";
const FRICTION: &str = "water_friction";

/// What the helper shows: its fields as typed or prefilled, and the answer.
pub struct WaterView {
    pub action: String,
    pub target: String,
    pub room: String,
    pub flour: String,
    pub preferment: String,
    pub friction: String,
    /// Only a dough with a preferment or a starter asks for its temperature.
    pub has_preferment: bool,
    pub errors: Errors,
    /// "Use water at 31 °C."; empty until it can be worked out.
    pub result: String,
    /// The sum behind it.
    pub how: String,
    pub warning: String,
    /// Why there is no answer yet, one line each. The answer is what htmx swaps, so a
    /// field's error is repeated here with its name.
    pub missing: Vec<String>,
    /// The whole degrees "Use this" saves; empty when it is not offered.
    pub use_value: String,
    pub use_action: String,
}

/// `21` or `21.5`.
fn degrees(tenths: i32) -> String {
    let sign = if tenths < 0 { "-" } else { "" };
    let (whole, tenth) = (tenths.abs() / 10, tenths.abs() % 10);
    if tenth == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{tenth}")
    }
}

/// A dough counts a preferment when a line with a share in it is a preferment or a starter.
fn has_preferment(batch: &Batch) -> bool {
    batch.lines.iter().any(|line| {
        line.actual_pct.thousandths() > 0
            && match &line.part {
                LineRef::Sub { kind, .. } => *kind == RecipeKind::Preferment,
                LineRef::Ingredient(ingredient) => ingredient.role == IngredientRole::Starter,
            }
    })
}

/// The defaults the helper opens with.
struct Defaults {
    target: DoughTarget,
    friction: Friction,
    /// The bake record's room temperature, else the journal's kitchen temperature.
    room: Option<i32>,
}

async fn defaults(state: &AppState, day: &BakeDay, batch: &Batch) -> Step<Defaults> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let recipe = recipes::recipes::get(&mut conn, batch.recipe_id)
        .await
        .map_err(|e| fail(state, &e))?;
    let target = match recipe.dough_target {
        Some(own) => own,
        None => catalog::company::dough_target(&mut conn)
            .await
            .map_err(|e| fail(state, &e))?,
    };
    let friction = catalog::company::mixing_friction(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    let stored = record::get(&mut conn, batch.id)
        .await
        .map_err(|e| production_error(state, &e))?;
    let room = match stored.room_temp {
        Some(room) => Some(room),
        None => super::record::kitchen_temp(state, &mut conn, day).await?,
    };
    Ok(Defaults {
        target,
        friction,
        room,
    })
}

pub(super) async fn view(
    state: &AppState,
    day: &BakeDay,
    batch: &Batch,
    query: &Fields,
) -> Step<WaterView> {
    let defaults = defaults(state, day, batch).await?;
    Ok(shown(state, day, batch, query, &defaults))
}

/// What was sent, also when it was cleared; the default only when the field was not sent.
fn typed_or(query: &Fields, name: &str, default: String) -> String {
    if query.checked(name) {
        query.text(name).to_owned()
    } else {
        default
    }
}

fn shown(
    state: &AppState,
    day: &BakeDay,
    batch: &Batch,
    query: &Fields,
    defaults: &Defaults,
) -> WaterView {
    let path = batch_path(day, batch.id);
    let has_preferment = has_preferment(batch);
    let mut v = WaterView {
        use_action: format!("{path}/veld/water_temp"),
        action: path,
        target: typed_or(query, TARGET, defaults.target.to_string()),
        room: typed_or(query, ROOM, defaults.room.map(degrees).unwrap_or_default()),
        flour: query.text(FLOUR).to_owned(),
        preferment: query.text(PREFERMENT).to_owned(),
        friction: typed_or(query, FRICTION, defaults.friction.to_string()),
        has_preferment,
        errors: Errors::default(),
        result: String::new(),
        how: String::new(),
        warning: String::new(),
        missing: Vec::new(),
        use_value: String::new(),
    };
    let temp_error = || t(state, "batch-record-error-temp");
    let temp = |typed: &str| {
        parse_temp(typed)
            .filter(|t| (record::MIN_TEMP_TENTHS_C..=record::MAX_TEMP_TENTHS_C).contains(t))
    };
    let target = DoughTarget::parse(&v.target);
    if target.is_none() {
        v.errors.add(TARGET, t(state, "batch-water-error-target"));
    }
    let friction = Friction::parse(&v.friction);
    if friction.is_none() {
        v.errors
            .add(FRICTION, t(state, "batch-water-error-friction"));
    }
    let room = match v.room.as_str() {
        "" => None,
        typed => {
            let room = temp(typed);
            if room.is_none() {
                v.errors.add(ROOM, temp_error());
            }
            room
        }
    };
    let or_room = |typed: &str, name: &str, errors: &mut Errors| match typed {
        "" => room,
        typed => {
            let read = temp(typed);
            if read.is_none() {
                errors.add(name, temp_error());
            }
            read
        }
    };
    let flour = or_room(&v.flour.clone(), FLOUR, &mut v.errors);
    let preferment = if has_preferment {
        or_room(&v.preferment.clone(), PREFERMENT, &mut v.errors)
    } else {
        None
    };
    if !v.errors.is_empty() {
        v.missing = [
            (TARGET, "batch-water-target"),
            (ROOM, "batch-water-room"),
            (FLOUR, "batch-water-flour"),
            (PREFERMENT, "batch-water-preferment"),
            (FRICTION, "batch-water-friction"),
        ]
        .into_iter()
        .filter(|(name, _)| !v.errors.get(name).is_empty())
        .map(|(name, label)| {
            t_with(
                state,
                "batch-water-field-error",
                &[
                    ("field", t(state, label)),
                    ("error", v.errors.get(name).to_owned()),
                ],
            )
        })
        .collect();
        return v;
    }
    let (Some(target), Some(friction), Some(room), Some(flour)) = (target, friction, room, flour)
    else {
        v.missing = vec![t(state, "batch-water-room-needed")];
        return v;
    };
    let inputs = WaterInputs {
        target,
        room,
        flour,
        preferment,
        friction,
    };
    let water = inputs.water();
    let parts = [Some(room), Some(flour), preferment, Some(friction.tenths())]
        .into_iter()
        .flatten()
        .map(degrees)
        .collect::<Vec<_>>()
        .join(" + ");
    v.how = t_with(
        state,
        "batch-water-how",
        &[
            ("factor", inputs.factor().to_string()),
            ("target", target.to_string()),
            ("parts", parts),
            ("water", degrees(water.tenths())),
        ],
    );
    v.result = t_with(
        state,
        "batch-water-result",
        &[("temp", water.whole_c().to_string())],
    );
    match water.advice() {
        Some(WaterAdvice::Ice) => v.warning = t(state, "batch-water-ice"),
        Some(WaterAdvice::TooHot) => v.warning = t(state, "batch-water-too-hot"),
        None => v.use_value = water.whole_c().to_string(),
    }
    v
}

#[cfg(test)]
mod tests {
    use super::degrees;

    #[test]
    fn degrees_show_a_tenth_only_when_there_is_one() {
        assert_eq!(degrees(210), "21");
        assert_eq!(degrees(215), "21.5");
        assert_eq!(degrees(-15), "-1.5");
        assert_eq!(degrees(0), "0");
    }
}
