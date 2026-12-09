//! The bake record on the batch page (F14a, ADR 0072): one autosaving field each
//! (ADR 0056), and "Last time" from the latest earlier batch of the recipe.

use askama::Template;
use auth::Permission;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use bakedays::BakeDay;
use domain::BatchId;
use production::journal;
use production::record::{self, Change, Earlier, Rating, Record};
use sqlx::PgConnection;
use tower_sessions::Session;

use super::super::form::{Errors, Fields};
use super::super::{
    Rejection, Step, fail, is_htmx, layout, not_found, redirect, require, t, t_with,
};
use super::{BatchAnswer, actor, batch_path, load_batch, production_error, render_batch};
use crate::components::SelectOption;
use crate::pages;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    DoughTemp,
    WaterTemp,
    RoomTemp,
    Bulk,
    Oven,
    Result,
    NextTime,
    Notes,
}

impl Field {
    const ALL: [Self; 8] = [
        Self::DoughTemp,
        Self::WaterTemp,
        Self::RoomTemp,
        Self::Bulk,
        Self::Oven,
        Self::Result,
        Self::NextTime,
        Self::Notes,
    ];

    const fn slug(self) -> &'static str {
        match self {
            Self::DoughTemp => "dough_temp",
            Self::WaterTemp => "water_temp",
            Self::RoomTemp => "room_temp",
            Self::Bulk => "bulk",
            Self::Oven => "oven",
            Self::Result => "result",
            Self::NextTime => "next_time",
            Self::Notes => "notes",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.slug() == slug)
    }

    const fn label(self) -> &'static str {
        match self {
            Self::DoughTemp => "batch-record-dough-temp",
            Self::WaterTemp => "batch-record-water-temp",
            Self::RoomTemp => "batch-record-room-temp",
            Self::Bulk => "batch-record-bulk",
            Self::Oven => "batch-record-oven",
            Self::Result => "batch-record-result",
            Self::NextTime => "batch-record-next-time",
            Self::Notes => "batch-record-notes",
        }
    }

    /// Saves while you type: answered as typed, so a space at the end stays.
    const fn typed(self) -> bool {
        matches!(self, Self::NextTime | Self::Notes)
    }
}

/// The record's fields as shown or as typed.
#[derive(Debug, Clone, Default)]
pub struct RecordForm {
    pub dough_temp: String,
    pub water_temp: String,
    pub room_temp: String,
    pub bulk_hours: String,
    pub bulk_minutes: String,
    pub oven: String,
    pub result: String,
    pub next_time: String,
    pub notes: String,
}

fn temp_text(tenths: Option<i32>) -> String {
    tenths.map_or_else(String::new, |t| crate::backoffice::decimal(i64::from(t), 1))
}

impl RecordForm {
    fn of(record: &Record) -> Self {
        let (hours, minutes) = record
            .bulk_minutes
            .map_or((String::new(), String::new()), |m| {
                ((m / 60).to_string(), (m % 60).to_string())
            });
        Self {
            dough_temp: temp_text(record.dough_temp),
            water_temp: temp_text(record.water_temp),
            room_temp: temp_text(record.room_temp),
            bulk_hours: hours,
            bulk_minutes: minutes,
            oven: record.oven.clone(),
            result: record
                .rating
                .map(Rating::code)
                .unwrap_or_default()
                .to_owned(),
            next_time: record.next_time.clone(),
            notes: record.notes.clone(),
        }
    }

    fn take(&mut self, field: Field, fields: &Fields) {
        match field {
            Field::DoughTemp => fields.text("dough_temp").clone_into(&mut self.dough_temp),
            Field::WaterTemp => fields.text("water_temp").clone_into(&mut self.water_temp),
            Field::RoomTemp => fields.text("room_temp").clone_into(&mut self.room_temp),
            Field::Bulk => {
                fields.text("bulk_hours").clone_into(&mut self.bulk_hours);
                fields
                    .text("bulk_minutes")
                    .clone_into(&mut self.bulk_minutes);
            }
            Field::Oven => fields.text("oven").clone_into(&mut self.oven),
            Field::Result => fields.text("result").clone_into(&mut self.result),
            Field::NextTime => fields.raw("next_time").clone_into(&mut self.next_time),
            Field::Notes => fields.raw("notes").clone_into(&mut self.notes),
        }
    }

    /// The change the field asks for, or what is wrong with it.
    fn change(&self, state: &AppState, field: Field) -> Result<Change, String> {
        let temp = |typed: &str| match typed.trim() {
            "" => Ok(None),
            typed => record::parse_temp(typed)
                .filter(|t| (record::MIN_TEMP_TENTHS_C..=record::MAX_TEMP_TENTHS_C).contains(t))
                .map(Some)
                .ok_or_else(|| t(state, "batch-record-error-temp")),
        };
        let text = |typed: &str, max: usize| {
            if typed.trim().chars().count() > max {
                Err(t_with(
                    state,
                    "batch-record-error-long",
                    &[("n", max.to_string())],
                ))
            } else {
                Ok(typed.to_owned())
            }
        };
        Ok(match field {
            Field::DoughTemp => Change::DoughTemp(temp(&self.dough_temp)?),
            Field::WaterTemp => Change::WaterTemp(temp(&self.water_temp)?),
            Field::RoomTemp => Change::RoomTemp(temp(&self.room_temp)?),
            Field::Bulk => Change::Bulk(
                record::parse_bulk(&self.bulk_hours, &self.bulk_minutes)
                    .filter(|m| m.is_none_or(|m| m <= record::MAX_BULK_MINUTES))
                    .ok_or_else(|| t(state, "batch-record-error-bulk"))?,
            ),
            Field::Oven => Change::Oven(text(&self.oven, record::MAX_OVEN_CHARS)?),
            Field::Result => Change::Rating(match self.result.as_str() {
                "" => None,
                code => Some(Rating::from_code(code).ok_or_else(|| t(state, "form-has-errors"))?),
            }),
            Field::NextTime => {
                Change::NextTime(text(&self.next_time, record::MAX_NEXT_TIME_CHARS)?)
            }
            Field::Notes => Change::Notes(text(&self.notes, record::MAX_NOTES_CHARS)?),
        })
    }
}

const fn result_text(rating: Rating) -> &'static str {
    match rating {
        Rating::Good => "batch-record-result-good",
        Rating::Okay => "batch-record-result-okay",
        Rating::Poor => "batch-record-result-poor",
    }
}

/// What the bake record card shows.
pub struct RecordView {
    path: String,
    pub form: RecordForm,
    pub errors: Errors,
    /// A warning under a dough temperature that is almost certainly a typo; else empty.
    pub dough_hint: String,
    /// The kitchen temperature the journal has for the bake date; else empty.
    pub room_hint: String,
    pub results: Vec<SelectOption>,
}

impl RecordView {
    pub fn action(&self, field: &str) -> String {
        format!("{}/veld/{field}", self.path)
    }
}

/// The kitchen temperature of the latest journal entry of `day` that has one.
pub(super) async fn kitchen_temp(
    state: &AppState,
    conn: &mut PgConnection,
    day: &BakeDay,
) -> Step<Option<i32>> {
    let entries = journal::entries(conn, day.date)
        .await
        .map_err(|e| fail(state, &e))?;
    Ok(entries.iter().rev().find_map(|e| e.kitchen_temp_tenths_c))
}

pub(super) async fn view(
    state: &AppState,
    day: &BakeDay,
    id: BatchId,
    form: Option<(RecordForm, Errors)>,
) -> Step<RecordView> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let (form, errors) = match form {
        Some(given) => given,
        None => {
            let stored = record::get(&mut conn, id)
                .await
                .map_err(|e| production_error(state, &e))?;
            (RecordForm::of(&stored), Errors::default())
        }
    };
    let kitchen = kitchen_temp(state, &mut conn, day).await?;
    drop(conn);
    Ok(shown(state, day, id, form, errors, kitchen))
}

fn shown(
    state: &AppState,
    day: &BakeDay,
    id: BatchId,
    form: RecordForm,
    errors: Errors,
    kitchen: Option<i32>,
) -> RecordView {
    let warm = record::parse_temp(&form.dough_temp).is_some_and(record::dough_needs_a_look);
    RecordView {
        path: batch_path(day, id),
        dough_hint: if warm {
            t(state, "batch-record-warm-dough")
        } else {
            String::new()
        },
        room_hint: kitchen.map_or_else(String::new, |tenths| {
            t_with(
                state,
                "batch-record-room-hint",
                &[("temp", temp_text(Some(tenths)))],
            )
        }),
        results: Rating::ALL
            .into_iter()
            .map(|rating| SelectOption {
                value: rating.code().to_owned(),
                label: t(state, result_text(rating)),
                selected: form.result == rating.code(),
            })
            .collect(),
        form,
        errors,
    }
}

/// "Last time" at the top of the batch page: what the latest earlier batch of the recipe
/// with a record measured and learned.
pub struct LastTime {
    pub title: String,
    pub rows: Vec<(String, String)>,
    pub href: String,
}

pub(super) async fn last_time(state: &AppState, id: BatchId) -> Step<Option<LastTime>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let earlier = record::last_time(&mut conn, id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    Ok(earlier.map(|earlier| last_time_view(state, &earlier)))
}

fn last_time_view(state: &AppState, earlier: &Earlier) -> LastTime {
    let r = &earlier.record;
    let mut rows = Vec::new();
    if let Some(tenths) = r.dough_temp {
        rows.push((
            t(state, "batch-last-dough-temp"),
            t_with(
                state,
                "batch-record-temp",
                &[("temp", temp_text(Some(tenths)))],
            ),
        ));
    }
    if let Some(minutes) = r.bulk_minutes {
        rows.push((
            t(state, "batch-last-bulk"),
            t_with(
                state,
                "batch-record-bulk-time",
                &[
                    ("h", (minutes / 60).to_string()),
                    ("m", format!("{:02}", minutes % 60)),
                ],
            ),
        ));
    }
    if let Some(rating) = r.rating {
        rows.push((t(state, "batch-last-result"), t(state, result_text(rating))));
    }
    if !r.next_time.is_empty() {
        rows.push((t(state, "batch-last-next-time"), r.next_time.clone()));
    }
    LastTime {
        title: t_with(
            state,
            "batch-last-title",
            &[
                ("code", earlier.code.to_string()),
                ("date", state.staff_i18n.short_date(earlier.code.date)),
            ],
        ),
        rows,
        href: format!(
            "/staff/bake-days/{}/batches/{}",
            earlier.bake_day_id.get(),
            earlier.batch_id.get()
        ),
    }
}

/// One field of the bake record after a save: the field, and on a refusal a toast.
#[derive(Template)]
#[template(path = "staff/batch_record_field.html")]
struct FieldPage<'a> {
    layout: pages::Layout<'a>,
    field: &'static str,
    v: RecordView,
    toast: String,
    toast_id: String,
    toast_href: String,
}

/// One field of the bake record (ADR 0056, ADR 0072), saved on its own at any status of
/// the batch and on any day. htmx gets the field back, 200 or 422 with a toast; a plain
/// post goes back to the batch page, or shows it with the error.
pub async fn save_field(
    State(state): State<AppState>,
    staff: crate::staff::Staff,
    session: Session,
    headers: HeaderMap,
    Path((id, batch, field)): Path<(String, String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let (day, batch) = load_batch(&state, &id, &batch).await?;
        let field = Field::from_slug(&field).ok_or_else(|| not_found(&state))?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let stored = record::get(&mut conn, batch.id)
            .await
            .map_err(|e| production_error(&state, &e))?;
        let mut form = RecordForm::of(&stored);
        form.take(field, &fields);
        let outcome = match form.change(&state, field) {
            Ok(change) => {
                match record::save(
                    &mut conn,
                    batch.id,
                    change,
                    actor(&staff),
                    state.clock.as_ref(),
                )
                .await
                {
                    Ok(saved) => Ok(saved),
                    Err(production::Error::Invalid(_)) => Err(t(&state, "form-has-errors")),
                    Err(error) => return Err(production_error(&state, &error)),
                }
            }
            Err(text) => Err(text),
        };
        let kitchen = kitchen_temp(&state, &mut conn, &day).await?;
        drop(conn);
        match (outcome, is_htmx(&headers)) {
            (Ok(_), false) => Ok(redirect(
                &headers,
                format!("{}#bakverslag", batch_path(&day, batch.id)),
            )),
            (Ok(saved), true) => {
                let mut shown_form = RecordForm::of(&saved);
                if field.typed() {
                    shown_form.next_time.clone_from(&form.next_time);
                    shown_form.notes.clone_from(&form.notes);
                }
                if field == Field::Bulk {
                    form.bulk_hours
                        .trim()
                        .clone_into(&mut shown_form.bulk_hours);
                    form.bulk_minutes
                        .trim()
                        .clone_into(&mut shown_form.bulk_minutes);
                }
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    v: shown(
                        &state,
                        &day,
                        batch.id,
                        shown_form,
                        Errors::default(),
                        kitchen,
                    ),
                    toast: String::new(),
                    toast_id: String::new(),
                    toast_href: String::new(),
                };
                Ok(pages::render(&state, StatusCode::OK, &page))
            }
            (Err(text), true) => {
                let mut errors = Errors::default();
                errors.add(field.slug(), text.clone());
                let page = FieldPage {
                    layout: layout(&state, &session).await?,
                    field: field.slug(),
                    toast: t_with(
                        &state,
                        "toast-not-saved",
                        &[("field", t(&state, field.label())), ("error", text)],
                    ),
                    toast_id: format!("toast-veld-{}", field.slug()),
                    toast_href: format!("#veld-{}", field.slug()),
                    v: shown(&state, &day, batch.id, form, errors, kitchen),
                };
                Ok(pages::render(
                    &state,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &page,
                ))
            }
            (Err(text), false) => {
                let mut errors = Errors::default();
                errors.add(field.slug(), text);
                render_batch(
                    &state,
                    &session,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &day,
                    batch,
                    BatchAnswer::Record { form, errors },
                )
                .await
            }
        }
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_field_has_a_slug_and_a_text() {
        let english = i18n::Translator::english().expect("English texts");
        for field in Field::ALL {
            assert_eq!(Field::from_slug(field.slug()), Some(field));
            english.t(field.label(), None).expect("label");
        }
        for rating in Rating::ALL {
            english.t(result_text(rating), None).expect("result");
        }
    }

    #[test]
    fn a_stored_record_shows_as_typed() {
        let form = RecordForm::of(&Record {
            dough_temp: Some(255),
            water_temp: Some(-15),
            room_temp: Some(200),
            bulk_minutes: Some(275),
            rating: Some(Rating::Poor),
            ..Record::default()
        });
        assert_eq!(
            (
                form.dough_temp.as_str(),
                form.water_temp.as_str(),
                form.room_temp.as_str()
            ),
            ("25.5", "-1.5", "20.0")
        );
        assert_eq!(
            (form.bulk_hours.as_str(), form.bulk_minutes.as_str()),
            ("4", "35")
        );
        assert_eq!(form.result, "poor");
        let empty = RecordForm::of(&Record::default());
        assert_eq!(empty.bulk_hours, "");
        assert_eq!(empty.result, "");
    }
}
