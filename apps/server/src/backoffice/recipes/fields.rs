//! The fields of a recipe that save on their own (ADR 0056). The name, the kind and the
//! label setting belong to the recipe and save at any time; the lead time, the notes and
//! the free-text instructions belong to a version and save only on a draft.

use askama::Template;
use auth::Permission;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use domain::{DoughLoss, DoughTarget};
use recipes::recipes as store;
use recipes::{BuildExtra, LabelSetting, Recipe, RecipeInput, RecipeKind, Version};
use tower_sessions::Session;

use super::super::form::{Errors, Fields};
use super::super::{
    Rejection, Step, fail, is_htmx, layout, not_found, redirect, require, t, t_with,
};
use super::editor::{Reply, save_version_field};
use super::{
    Head, LABEL_MODES, head, kind_options, label_modes, label_now, load_recipe, recipe_path,
};
use crate::components::SelectOption;
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

/// One field of a recipe's pages, with its own form posting to `veld/{slug}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Kind,
    DoughWeight,
    DoughLoss,
    DoughTarget,
    PreheatTemp,
    BakeTemp,
    BuildExtra,
    /// How the recipe shows on labels and its name there: one form, they go together.
    Label,
    LeadTime,
    Notes,
    MethodText,
}

impl Field {
    const ALL: [Self; 12] = [
        Self::Name,
        Self::Kind,
        Self::DoughWeight,
        Self::DoughLoss,
        Self::DoughTarget,
        Self::PreheatTemp,
        Self::BakeTemp,
        Self::BuildExtra,
        Self::Label,
        Self::LeadTime,
        Self::Notes,
        Self::MethodText,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Kind => "kind",
            Self::DoughWeight => "dough_weight",
            Self::DoughLoss => "dough_loss",
            Self::DoughTarget => "dough_target",
            Self::PreheatTemp => "preheat_temp",
            Self::BakeTemp => "bake_temp",
            Self::BuildExtra => "build_extra",
            Self::Label => "label",
            Self::LeadTime => "lead_time",
            Self::Notes => "notes",
            Self::MethodText => "method_text",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.slug() == slug)
    }

    /// The message id that names the field in a toast.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Name => "recipe-name",
            Self::Kind => "recipe-kind",
            Self::DoughWeight => "recipe-dough-weight",
            Self::DoughLoss => "recipe-dough-loss",
            Self::DoughTarget => "recipe-dough-target",
            Self::PreheatTemp => "recipe-preheat-temp",
            Self::BakeTemp => "recipe-bake-temp",
            Self::BuildExtra => "recipe-build-extra",
            Self::Label => "recipe-label-heading",
            Self::LeadTime => "recipe-lead-time",
            Self::Notes => "recipe-notes",
            Self::MethodText => "method-text-label",
        }
    }

    /// The input whose error the toast repeats.
    pub const fn input(self) -> &'static str {
        match self {
            Self::Label => "etiketnaam",
            other => other.slug(),
        }
    }

    /// A version's field: it saves only on a draft.
    pub const fn on_version(self) -> bool {
        matches!(self, Self::LeadTime | Self::Notes | Self::MethodText)
    }
}

/// What the recipe's own fields show, as stored or as typed; read by
/// templates/staff/recipe_fields.html.
pub struct FieldsView {
    path: String,
    pub name: String,
    pub kinds: Vec<SelectOption>,
    pub label_modes: Vec<SelectOption>,
    pub label_name: String,
    pub dough_weight: String,
    pub dough_loss: String,
    pub dough_target: String,
    pub dough: bool,
    pub preheat_temp: String,
    pub bake_temp: String,
    pub oven: Option<String>,
    pub build_extra: String,
    /// Only a preferment shows its build extra.
    pub preferment: bool,
    pub errors: Errors,
}

impl FieldsView {
    pub fn of(state: &AppState, recipe: &Recipe) -> Self {
        Self {
            path: recipe_path(recipe.id),
            name: recipe.name.clone(),
            kinds: kind_options(state, recipe.kind.code()),
            label_modes: label_modes(state, recipe.label.compound),
            label_name: recipe.label.name.clone(),
            dough_weight: recipe
                .dough_g_per_piece
                .map(|g| g.to_string())
                .unwrap_or_default(),
            dough_loss: recipe
                .dough_loss
                .map(|loss| loss.to_string())
                .unwrap_or_default(),
            dough_target: recipe
                .dough_target
                .map(|target| target.to_string())
                .unwrap_or_default(),
            dough: recipe.kind == RecipeKind::Dough,
            oven: super::oven_guidance(state, recipe),
            preheat_temp: recipe
                .preheat_temp_c
                .map(|c| c.to_string())
                .unwrap_or_default(),
            bake_temp: recipe
                .bake_temp_c
                .map(|c| c.to_string())
                .unwrap_or_default(),
            build_extra: recipe
                .build_extra
                .map(|extra| extra.to_string())
                .unwrap_or_default(),
            preferment: recipe.kind == RecipeKind::Preferment,
            errors: Errors::default(),
        }
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

/// One recipe field after a save: on success the header and the label card out of band,
/// on a refusal an error toast.
#[derive(Template)]
#[template(path = "staff/recipe_field.html")]
struct FieldPage<'a> {
    layout: Layout<'a>,
    field: &'static str,
    v: FieldsView,
    saved: Option<(Head, String)>,
    toast: String,
    toast_id: String,
    toast_href: String,
}

pub(super) fn toast_text(state: &AppState, field: Field, errors: &Errors) -> String {
    t_with(
        state,
        "toast-not-saved",
        &[
            ("field", t(state, field.label())),
            ("error", errors.get(field.input()).to_owned()),
        ],
    )
}

/// Saves `field` from `fields`. `Err` holds the field's errors, with `v` showing what was
/// typed.
async fn store_field(
    state: &AppState,
    recipe: &Recipe,
    field: Field,
    fields: &Fields,
    v: &mut FieldsView,
) -> Step<Result<Recipe, Errors>> {
    let mut errors = Errors::default();
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let result = match field {
        Field::Name => {
            let name = fields.text("name").to_owned();
            v.name.clone_from(&name);
            if name.is_empty() {
                errors.add("name", t(state, "recipe-error-name"));
                return Ok(Err(errors));
            }
            store::change(&mut conn, recipe.id, |stored| RecipeInput {
                name,
                kind: stored.kind,
            })
            .await
        }
        Field::Kind => {
            let raw = fields.text("kind");
            v.kinds = kind_options(state, raw);
            let Ok(kind) = raw.parse::<RecipeKind>() else {
                errors.add("kind", t(state, "recipe-error-kind"));
                return Ok(Err(errors));
            };
            store::change(&mut conn, recipe.id, |stored| RecipeInput {
                name: stored.name.clone(),
                kind,
            })
            .await
        }
        Field::DoughWeight => {
            let raw = fields.text("dough_weight");
            raw.clone_into(&mut v.dough_weight);
            let grams = raw
                .parse::<u32>()
                .ok()
                .filter(|g| (1..=store::MAX_DOUGH_PER_PIECE_G).contains(g));
            if grams.is_none() && !raw.is_empty() {
                errors.add("dough_weight", t(state, "recipe-dough-weight-error"));
                return Ok(Err(errors));
            }
            store::set_dough_per_piece(&mut conn, recipe.id, grams).await
        }
        Field::DoughLoss => {
            let raw = fields.text("dough_loss");
            raw.clone_into(&mut v.dough_loss);
            let loss = DoughLoss::parse(raw);
            if loss.is_none() && !raw.is_empty() {
                errors.add("dough_loss", t(state, "recipe-dough-loss-error"));
                return Ok(Err(errors));
            }
            store::set_dough_loss(&mut conn, recipe.id, loss).await
        }
        Field::DoughTarget => {
            let raw = fields.text("dough_target");
            raw.clone_into(&mut v.dough_target);
            let target = DoughTarget::parse(raw);
            if target.is_none() && !raw.is_empty() {
                errors.add("dough_target", t(state, "recipe-dough-target-error"));
                return Ok(Err(errors));
            }
            store::set_dough_target(&mut conn, recipe.id, target).await
        }
        Field::PreheatTemp | Field::BakeTemp => {
            if !v.dough {
                return Err(not_found(state).into());
            }
            let raw = fields.text(field.slug());
            let entry = if field == Field::PreheatTemp {
                &mut v.preheat_temp
            } else {
                &mut v.bake_temp
            };
            raw.clone_into(entry);
            let temp = raw.parse::<i32>().ok();
            if !fields.checked(field.slug()) || (!raw.is_empty() && temp.is_none()) {
                errors.add(field.slug(), t(state, "recipe-oven-temp-error"));
                return Ok(Err(errors));
            }
            if field == Field::PreheatTemp {
                store::set_preheat_temp(&mut conn, recipe.id, temp).await
            } else {
                store::set_bake_temp(&mut conn, recipe.id, temp).await
            }
        }
        Field::BuildExtra => {
            let raw = fields.text("build_extra");
            raw.clone_into(&mut v.build_extra);
            let extra = BuildExtra::parse(raw);
            if extra.is_none() && !raw.is_empty() {
                errors.add("build_extra", t(state, "recipe-build-extra-error"));
                return Ok(Err(errors));
            }
            store::set_build_extra(&mut conn, recipe.id, extra).await
        }
        _ => {
            let mode = fields.text("op_etiket");
            let compound = LABEL_MODES
                .iter()
                .find(|(value, _, _)| *value == mode)
                .map(|&(_, compound, _)| compound);
            v.label_name = fields.text("etiketnaam").to_owned();
            let Some(compound) = compound else {
                errors.add("etiketnaam", t(state, "recipe-error-label-mode"));
                return Ok(Err(errors));
            };
            v.label_modes = label_modes(state, compound);
            let setting = LabelSetting {
                compound,
                name: v.label_name.clone(),
            };
            store::set_label(&mut conn, recipe.id, &setting).await
        }
    };
    match result {
        Ok(saved) => Ok(Ok(saved)),
        Err(recipes::Error::Duplicate) => {
            errors.add("name", t(state, "recipe-error-duplicate"));
            Ok(Err(errors))
        }
        Err(recipes::Error::InUse) => {
            errors.add("kind", t(state, "recipe-error-kind-frozen"));
            Ok(Err(errors))
        }
        Err(recipes::Error::Invalid("label_name")) => {
            errors.add("etiketnaam", t(state, "recipe-error-label-name"));
            Ok(Err(errors))
        }
        Err(recipes::Error::Invalid("preheat_temp_c" | "bake_temp_c")) => {
            errors.add(field.slug(), t(state, "recipe-oven-temp-error"));
            Ok(Err(errors))
        }
        Err(recipes::Error::NotFound) => Err(not_found(state).into()),
        Err(other) => Err(fail(state, &other).into()),
    }
}

/// One field of a recipe (ADR 0056). htmx gets the field back, 200 or 422 with a toast; a
/// plain post goes back to the page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, field)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let before = load_recipe(&state, &id).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        if field.on_version() {
            let reply = Reply {
                state: &state,
                session: &session,
                staff: &staff,
                status: StatusCode::OK,
            };
            return save_version_field(&reply, &headers, &before, field, &fields).await;
        }
        if field == Field::Label {
            require(&state, &staff, Permission::EditAllergens)?;
        }
        let mut v = FieldsView::of(&state, &before);
        let outcome = store_field(&state, &before, field, &fields, &mut v).await?;
        match (outcome, is_htmx(&headers)) {
            (Ok(after), false) => Ok(redirect(&headers, recipe_path(after.id))),
            // The build extra field is on the page only for a preferment.
            (Ok(after), true)
                if (after.kind == RecipeKind::Preferment)
                    != (before.kind == RecipeKind::Preferment) =>
            {
                Ok(redirect(&headers, recipe_path(after.id)))
            }
            (Ok(after), true) => {
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: FieldsView::of(&state, &after),
                    saved: Some((head(&state, &after), label_now(&state, &after))),
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(errors), true) => {
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: toast_text(&state, field, &errors),
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v: FieldsView { errors, ..v },
                    saved: None,
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(errors), false) => {
                let v = FieldsView { errors, ..v };
                super::render_detail(
                    &state,
                    &staff,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &before,
                    v,
                    &Fields::default(),
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// What a version's fields show, as stored or as typed; read by
/// templates/staff/recipe_version_fields.html.
pub struct VersionFields {
    path: String,
    /// The version's id, posted back as `versie`.
    pub version: String,
    /// The dough weight the page shows, kept by the kind switches.
    pub grams: String,
    pub lead_time: String,
    pub notes: String,
    /// Only for the answer to a save: the edit page shows the text in the method editor.
    pub method_text: String,
    pub errors: Errors,
}

impl VersionFields {
    pub fn of(version: &Version, method_text: String) -> Self {
        Self {
            path: recipe_path(version.recipe_id),
            version: version.id.get().to_string(),
            grams: String::new(),
            lead_time: version
                .lead_time_hours
                .map(|h| h.to_string())
                .unwrap_or_default(),
            notes: version.notes.clone(),
            method_text,
            errors: Errors::default(),
        }
    }

    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}
