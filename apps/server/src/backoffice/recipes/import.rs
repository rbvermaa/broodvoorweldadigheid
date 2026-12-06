//! Recipe import from photos (F20, ADR 0061): upload, reading in the background, the
//! review of the draft proposal, and creating the draft recipe from it.

use std::collections::HashMap;

use ai::AiProvider;
use ai::recipe::{PasteError, PastedSource};
use ai::tasks::{self, Kind, NewImage, NewTask, Status, Task};
use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::multipart::{Field, Multipart};
use axum::extract::{DefaultBodyLimit, Form, Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use db::audit::{self, Actor};
use domain::{AiTaskId, IngredientId, RecipeId, RecipeVersionId};
use recipes::flour::{self, Share};
use recipes::import::{
    self as proposal, Extract, ExtractLine, LineWarning, Match, Proposal, ProposedLine, Section,
    SectionHint, StarterProposal, Unit, Warning,
};
use recipes::recipes::{self as store, AUDIT_ENTITY, AUDIT_IMPORTED, MAX_LINE_PCT, MAX_LINES};
use recipes::{
    DraftInput, Ingredient, IngredientInput, IngredientRole, LineInput, LinePart, MAX_NESTING,
    Method, MethodKind, Pct, RecipeInput, RecipeKind, pct_for_grams,
};
use sqlx::PgConnection;
use tower_sessions::Session;

use super::super::form::{Errors, Fields, bakers_pct_value, pct_text};
use super::super::ingredients::{parse_hydration, role_label};
use super::super::settings::provider_label;
use super::super::{
    Outcome, Rejection, Step, fail, invalid_status, layout, not_found, path_id, redirect, require,
    t, t_count, t_with,
};
use super::{PhotoLink, Source, date_text, grams_text, kind_options, recipe_path};
use crate::ai_reader;
use crate::components::{Pill, SelectOption};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub const UPLOAD: &str = "/staff/recipes/import";
pub const MAX_FILES: usize = 6;
pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
/// Every photo at its largest, and room for the form around them.
const BODY_LIMIT: usize = MAX_FILES * MAX_FILE_BYTES + 1024 * 1024;
const MAX_FILENAME_CHARS: usize = 255;
/// What the file input offers; iOS then hands over HEIC photos as JPEG.
pub const ACCEPT: &str = "image/jpeg,image/png,image/webp";
const NEW: &str = "new";
/// The longest name the review takes for a new ingredient, in characters.
const MAX_NEW_NAME: usize = 80;
/// The values of a preferment's "use as" field: one starter ingredient, or its own recipe.
const AS_STARTER: &str = "starter";
const AS_RECIPE: &str = "recipe";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            UPLOAD,
            get(upload_form)
                .post(upload)
                .layer(DefaultBodyLimit::max(BODY_LIMIT)),
        )
        .route("/staff/recipes/import/{task}", get(task_page))
        .route("/staff/recipes/import/{task}/create", post(create))
        .route("/staff/recipes/import/{task}/retry", post(retry))
        .route("/staff/recipes/import/{task}/paste", post(paste))
        .route("/staff/recipes/import/{task}/switch", post(switch))
        .route("/staff/recipes/import/{task}/photos/{n}", get(photo))
}

fn task_path(id: AiTaskId) -> String {
    format!("{UPLOAD}/{}", id.get())
}

fn photo_path(id: AiTaskId, sort_order: i32) -> String {
    format!("{UPLOAD}/{}/photos/{sort_order}", id.get())
}

fn task_error(state: &AppState, error: &tasks::Error) -> Rejection {
    match error {
        tasks::Error::NotFound => not_found(state).into(),
        other => fail(state, other).into(),
    }
}

async fn load_task(state: &AppState, raw: &str) -> Step<Task> {
    let id = AiTaskId::new(path_id(state, raw)?);
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let task = tasks::get(&mut conn, id)
        .await
        .map_err(|e| task_error(state, &e))?;
    if task.kind == Kind::RecipeImport {
        Ok(task)
    } else {
        Err(not_found(state).into())
    }
}

/// The type of an image from its first bytes; the name a browser gives is not trusted.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Who reads the photos: a model set up on the server, or a chat app the owner pastes the
/// answer from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadWith {
    Model(AiProvider),
    App(PastedSource),
}

impl ReadWith {
    fn value(self) -> &'static str {
        match self {
            Self::Model(provider) => provider.slug(),
            Self::App(PastedSource::ClaudeApp) => "claude-app",
            Self::App(PastedSource::GeminiApp) => "gemini-app",
            Self::App(PastedSource::Other) => "other-app",
        }
    }

    fn parse(state: &AppState, value: &str) -> Option<Self> {
        if let Some(app) = ai_reader::CHAT_APPS
            .into_iter()
            .find(|app| Self::App(*app).value() == value)
        {
            return Some(Self::App(app));
        }
        let provider = AiProvider::from_slug(value).ok()?;
        let reader = state.ai.as_deref()?;
        reader
            .configured()
            .iter()
            .any(|choice| choice.provider == provider)
            .then_some(Self::Model(provider))
    }
}

const fn app_label(app: PastedSource) -> &'static str {
    match app {
        PastedSource::ClaudeApp => "import-read-with-claude-app",
        PastedSource::GeminiApp => "import-read-with-gemini-app",
        PastedSource::Other => "import-read-with-other-app",
    }
}

/// The default: the model chosen in Settings when it is set up, else the first model that
/// is, else the Claude app.
async fn default_read_with(state: &AppState) -> Step<ReadWith> {
    let Some(reader) = state.ai.as_deref() else {
        return Ok(ReadWith::App(PastedSource::ClaudeApp));
    };
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let preferred = catalog::company::import_provider(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    Ok(reader
        .pick(preferred)
        .map_or(ReadWith::App(PastedSource::ClaudeApp), ReadWith::Model))
}

fn read_with_options(state: &AppState, chosen: ReadWith) -> Vec<SelectOption> {
    let models = state
        .ai
        .as_deref()
        .map(ai_reader::Reader::configured)
        .unwrap_or_default();
    let models = models.into_iter().map(|choice| {
        let name = choice
            .label
            .unwrap_or_else(|| t(state, provider_label(choice.provider)));
        (
            ReadWith::Model(choice.provider),
            t_with(
                state,
                "import-read-with-model",
                &[("name", name), ("model", choice.model)],
            ),
        )
    });
    let apps = ai_reader::CHAT_APPS
        .into_iter()
        .map(|app| (ReadWith::App(app), t(state, app_label(app))));
    models
        .chain(apps)
        .map(|(read_with, label)| SelectOption {
            value: read_with.value().to_owned(),
            label,
            selected: read_with == chosen,
        })
        .collect()
}

#[derive(Template)]
#[template(path = "staff/recipe_import.html")]
struct UploadPage<'a> {
    layout: Layout<'a>,
    /// A model is set up; without one only the chat apps read.
    models: bool,
    read_with: Vec<SelectOption>,
    hint: String,
    accept: &'static str,
    error: String,
    clip: Clip,
}

/// The paste box for screenshots (`design/app.js`): one slot per photo the upload takes,
/// and the messages the script shows.
struct Clip {
    pages: Vec<ClipPage>,
    max: usize,
    max_bytes: usize,
    full: String,
    too_large: String,
}

struct ClipPage {
    label: String,
    added: String,
}

fn clip(state: &AppState) -> Clip {
    let mb = (MAX_FILE_BYTES / 1024 / 1024).to_string();
    Clip {
        pages: (1..=MAX_FILES)
            .map(|n| {
                let n = [("n", n.to_string())];
                ClipPage {
                    label: t_with(state, "import-clip-page", &n),
                    added: t_with(state, "import-clip-added", &n),
                }
            })
            .collect(),
        max: MAX_FILES,
        max_bytes: MAX_FILE_BYTES,
        full: t_with(state, "import-clip-full", &[("max", MAX_FILES.to_string())]),
        too_large: t_with(state, "import-clip-too-large", &[("mb", mb)]),
    }
}

async fn render_upload(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    chosen: Option<ReadWith>,
    error: String,
) -> Outcome {
    let chosen = match chosen {
        Some(chosen) => chosen,
        None => default_read_with(state).await?,
    };
    Ok(pages::render(
        state,
        status,
        &UploadPage {
            layout: layout(state, session).await?,
            models: state.ai.is_some(),
            read_with: read_with_options(state, chosen),
            hint: t_with(
                state,
                "import-photos-hint",
                &[
                    ("max", MAX_FILES.to_string()),
                    ("mb", (MAX_FILE_BYTES / 1024 / 1024).to_string()),
                ],
            ),
            accept: ACCEPT,
            error,
            clip: clip(state),
        },
    ))
}

pub async fn upload_form(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        render_upload(&state, &session, StatusCode::OK, None, String::new()).await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// A photo as received and checked.
struct Upload {
    filename: String,
    mime: &'static str,
    bytes: Vec<u8>,
}

/// Why an upload is refused, as the message the form shows.
fn upload_error(state: &AppState, id: &str, name: &str) -> String {
    t_with(
        state,
        id,
        &[
            ("name", name.to_owned()),
            ("max", MAX_FILES.to_string()),
            ("mb", (MAX_FILE_BYTES / 1024 / 1024).to_string()),
        ],
    )
}

async fn read_photo(state: &AppState, field: Field<'_>) -> Result<Option<Upload>, String> {
    let filename: String = field
        .file_name()
        .unwrap_or_default()
        .chars()
        .take(MAX_FILENAME_CHARS)
        .collect();
    let bytes = field
        .bytes()
        .await
        .map_err(|_| upload_error(state, "import-error-upload", ""))?;
    if bytes.is_empty() && filename.is_empty() {
        return Ok(None);
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err(upload_error(state, "import-error-too-large", &filename));
    }
    let Some(mime) = sniff(&bytes) else {
        return Err(upload_error(state, "import-error-type", &filename));
    };
    Ok(Some(Upload {
        filename,
        mime,
        bytes: bytes.to_vec(),
    }))
}

/// The photos of an upload. The "Read with" choice comes before them in the form, so it is
/// in `read_with` also when the photos are refused.
async fn read_upload(
    state: &AppState,
    mut multipart: Multipart,
    read_with: &mut Option<ReadWith>,
) -> Result<Vec<Upload>, String> {
    let mut photos = Vec::new();
    let mut too_many = false;
    loop {
        let field = multipart
            .next_field()
            .await
            .map_err(|_| upload_error(state, "import-error-upload", ""))?;
        let Some(field) = field else { break };
        match field.name() {
            Some("read_with") => {
                let value = field
                    .text()
                    .await
                    .map_err(|_| upload_error(state, "import-error-upload", ""))?;
                *read_with = ReadWith::parse(state, value.trim());
            }
            Some("photos") => {
                if let Some(photo) = read_photo(state, field).await? {
                    too_many |= photos.len() == MAX_FILES;
                    if !too_many {
                        photos.push(photo);
                    }
                }
            }
            _ => {}
        }
    }
    if too_many {
        return Err(upload_error(state, "import-error-too-many", ""));
    }
    if photos.is_empty() {
        return Err(upload_error(state, "import-error-none", ""));
    }
    Ok(photos)
}

/// The model a task records for `read_with`.
fn task_model(state: &AppState, read_with: ReadWith) -> Step<String> {
    Ok(match read_with {
        ReadWith::App(app) => app.model().to_owned(),
        ReadWith::Model(provider) => state
            .ai
            .as_deref()
            .map(|reader| reader.task_model(provider))
            .transpose()
            .map_err(|e| fail(state, &e))?
            .flatten()
            .ok_or_else(|| fail(state, &"the provider is not set up"))?,
    })
}

/// Stores the photos with a new task. A model starts reading them; a chat app waits for
/// the answer the owner pastes.
async fn start_task(
    state: &AppState,
    conn: &mut PgConnection,
    staff: &Staff,
    read_with: ReadWith,
    images: &[NewImage<'_>],
) -> Step<AiTaskId> {
    let model = task_model(state, read_with)?;
    let id = tasks::create(
        conn,
        state.clock.as_ref(),
        &NewTask {
            kind: Kind::RecipeImport,
            model: &model,
            prompt: ai::recipe::RECIPE_PROMPT,
            staff_user_id: Some(staff.0.id),
        },
        images,
    )
    .await
    .map_err(|e| fail(state, &e))?;
    if let ReadWith::Model(provider) = read_with {
        ai_reader::start(state.clone(), id, provider);
    }
    Ok(id)
}

/// The upload is posted by htmx: the CSRF token travels in its header, since the check
/// reads a token from urlencoded forms only.
pub async fn upload(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let mut read_with = None;
        let posted = match multipart {
            Ok(multipart) => read_upload(&state, multipart, &mut read_with).await,
            Err(_) => Err(upload_error(&state, "import-error-upload", "")),
        };
        let (photos, read_with) = match (posted, read_with) {
            (Ok(photos), Some(read_with)) => (photos, read_with),
            (Ok(_), None) => {
                let error = t(&state, "import-error-read-with");
                return render_upload(&state, &session, invalid_status(&headers), None, error)
                    .await;
            }
            (Err(error), chosen) => {
                return render_upload(&state, &session, invalid_status(&headers), chosen, error)
                    .await;
            }
        };
        let images: Vec<NewImage<'_>> = photos
            .iter()
            .map(|photo| NewImage {
                filename: &photo.filename,
                mime: photo.mime,
                bytes: &photo.bytes,
            })
            .collect();
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let id = start_task(&state, &mut conn, &staff, read_with, &images).await?;
        Ok(redirect(&headers, task_path(id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Try again": a new task with the same photos, read by the model or chat app chosen
/// next to the button. The failed one stays as it is.
pub async fn retry(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let task = load_task(&state, &raw).await?;
        let failed = task.status == Status::Failed
            || ai_reader::is_stale(state.ai.as_deref(), &task, state.clock.now());
        let Some(read_with) = ReadWith::parse(&state, fields.text("read_with")).filter(|_| failed)
        else {
            return Ok(redirect(&headers, task_path(task.id)));
        };
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let stored = tasks::images(&mut conn, task.id)
            .await
            .map_err(|e| fail(&state, &e))?;
        let images: Vec<NewImage<'_>> = stored
            .iter()
            .map(|image| NewImage {
                filename: &image.filename,
                mime: &image.mime,
                bytes: &image.bytes,
            })
            .collect();
        let id = start_task(&state, &mut conn, &staff, read_with, &images).await?;
        Ok(redirect(&headers, task_path(id)))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// "Read with this instead" on an import that waits for a chat app: the same task, with
/// its photos, goes to the model or chat app chosen next to the button.
pub async fn switch(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let task = load_task(&state, &raw).await?;
        let path = task_path(task.id);
        let waiting = ai_reader::chat_app(&task).is_some() && task.status == Status::Pending;
        let Some(read_with) = ReadWith::parse(&state, fields.text("read_with")).filter(|_| waiting)
        else {
            return Ok(redirect(&headers, path));
        };
        let to = task_model(&state, read_with)?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        match tasks::switch_model(&mut conn, state.clock.as_ref(), task.id, &task.model, &to).await
        {
            Ok(()) => {
                if let ReadWith::Model(provider) = read_with {
                    ai_reader::start(state.clone(), task.id, provider);
                }
            }
            Err(tasks::Error::Status(_)) => {}
            Err(other) => return Err(fail(&state, &other).into()),
        }
        Ok(redirect(&headers, path))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// The original photo, byte for byte.
pub async fn photo(
    State(state): State<AppState>,
    staff: Staff,
    Path((raw, n)): Path<(String, String)>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let task = load_task(&state, &raw).await?;
        let sort_order = i32::try_from(path_id(&state, &n)?).map_err(|_| not_found(&state))?;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let image = tasks::image(&mut conn, task.id, sort_order)
            .await
            .map_err(|e| task_error(&state, &e))?;
        let mime = if ACCEPT.split(',').any(|allowed| allowed == image.mime) {
            HeaderValue::from_str(&image.mime).map_err(|e| fail(&state, &e))?
        } else {
            HeaderValue::from_static("application/octet-stream")
        };
        Ok((
            [
                (CONTENT_TYPE, mime),
                (
                    CACHE_CONTROL,
                    HeaderValue::from_static("private, max-age=86400"),
                ),
            ],
            image.bytes,
        )
            .into_response())
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

fn photo_links(state: &AppState, id: AiTaskId, images: &[tasks::ImageInfo]) -> Vec<PhotoLink> {
    images
        .iter()
        .map(|image| PhotoLink {
            href: photo_path(id, image.sort_order),
            alt: t_with(
                state,
                "recipe-source-photo",
                &[
                    ("n", (image.sort_order + 1).to_string()),
                    ("name", image.filename.clone()),
                ],
            ),
        })
        .collect()
}

/// The imports a recipe was made from, for its page.
pub(super) async fn sources(state: &AppState, recipe: RecipeId) -> Step<Vec<Source>> {
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let imports = tasks::for_recipe(&mut conn, recipe)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    let mut sources = Vec::with_capacity(imports.len());
    for import in imports {
        let who = match import.task.staff_user_id {
            Some(id) => auth::staff::find(&state.pool, id)
                .await
                .map_err(|e| fail(state, &e))?
                .map(|staff| staff.name)
                .unwrap_or_default(),
            None => String::new(),
        };
        sources.push(Source {
            text: t_with(
                state,
                "recipe-source-import",
                &[
                    ("date", date_text(state, import.task.created_at)),
                    ("who", who),
                    (
                        "model",
                        import
                            .task
                            .answered_model
                            .clone()
                            .unwrap_or_else(|| import.task.model.clone()),
                    ),
                ],
            ),
            photos: photo_links(state, import.task.id, &import.images),
        });
    }
    Ok(sources)
}

/// What was read, as `recipes::import` takes it. The model writes canonical decimals
/// (`"1.25"`); `recipes::import` reads numbers the Dutch way, so the point becomes a comma.
fn to_extract(read: &ai::RecipeExtract) -> Extract {
    Extract {
        name: read.name.trim().to_owned(),
        kind: read.kind.as_deref().and_then(kind_from_text),
        yield_text: read.yield_text.clone(),
        dough_weight_g: read.dough_weight_g.as_deref().map(dutch_decimal),
        sections: read
            .sections
            .iter()
            .map(|section| Section {
                title: section.title.clone(),
                hint: match section.kind_hint {
                    ai::SectionHint::Starter => SectionHint::Starter,
                    ai::SectionHint::Dough => SectionHint::Dough,
                    ai::SectionHint::Filling => SectionHint::Filling,
                    ai::SectionHint::Topping => SectionHint::Topping,
                    ai::SectionHint::Other => SectionHint::Other,
                    ai::SectionHint::Note => SectionHint::Note,
                },
                text: section.text.clone(),
            })
            .collect(),
        lines: read.lines.iter().map(to_line).collect(),
        steps: read.steps.clone(),
        notes: read.notes.clone(),
    }
}

fn to_line(line: &ai::ExtractLine) -> ExtractLine {
    let unit = match line.unit {
        ai::Unit::Gram => Unit::G,
        ai::Unit::Kilogram => Unit::Kg,
        ai::Unit::Millilitre => Unit::Ml,
        ai::Unit::Litre => Unit::L,
        ai::Unit::Percent => Unit::Pct,
        ai::Unit::Pieces => Unit::Pcs,
        ai::Unit::Tablespoon => Unit::El,
        ai::Unit::Teaspoon => Unit::Tl,
        ai::Unit::Other => Unit::Other,
    };
    let amount = line.amount.as_deref().map(dutch_decimal);
    ExtractLine {
        text: line.text.clone(),
        name: line.name.clone(),
        pct: if unit == Unit::Pct {
            amount.clone()
        } else {
            line.pct.as_deref().map(dutch_decimal)
        },
        amount,
        unit,
        role_hint: match line.role_hint {
            ai::RoleHint::Flour => IngredientRole::Flour,
            ai::RoleHint::Water => IngredientRole::Water,
            ai::RoleHint::Starter => IngredientRole::Starter,
            ai::RoleHint::Other => IngredientRole::Other,
        },
        section: line.section.clone(),
        refers_to: line.refers_to.clone(),
        hydration_pct: None,
    }
}

fn dutch_decimal(canonical: &str) -> String {
    canonical.replace('.', ",")
}

/// The recipe kind from what the model read, in Dutch or English; `None` when it is not
/// clear, and the baker chooses.
fn kind_from_text(text: &str) -> Option<RecipeKind> {
    let key = i18n::search_key(text);
    if let Ok(kind) = key.parse() {
        return Some(kind);
    }
    let words: [(&str, RecipeKind); 9] = [
        ("brood", RecipeKind::Dough),
        ("deeg", RecipeKind::Dough),
        ("bread", RecipeKind::Dough),
        ("voordeeg", RecipeKind::Preferment),
        ("levain", RecipeKind::Preferment),
        ("poolish", RecipeKind::Preferment),
        ("vulling", RecipeKind::Filling),
        ("weekmengsel", RecipeKind::Soaker),
        ("soaker", RecipeKind::Soaker),
    ];
    words
        .into_iter()
        .find(|(word, _)| key == *word)
        .map(|(_, kind)| kind)
}

fn unit_text(unit: Unit) -> &'static str {
    match unit {
        Unit::G => "g",
        Unit::Kg => "kg",
        Unit::Ml => "ml",
        Unit::L => "l",
        Unit::Pct => "%",
        Unit::Pcs => "pcs",
        Unit::El => "el",
        Unit::Tl => "tl",
        Unit::Other => "?",
    }
}

fn role_text(state: &AppState, role: IngredientRole) -> String {
    t(state, role_label(role)).to_lowercase()
}

fn line_warning(state: &AppState, warning: &LineWarning) -> String {
    match warning {
        LineWarning::AmountUnreadable => t(state, "import-warn-amount-unreadable"),
        LineWarning::AmbiguousNumber => t(state, "import-warn-ambiguous-number"),
        LineWarning::NotAWeight(unit) => t_with(
            state,
            "import-warn-not-a-weight",
            &[("unit", unit_text(*unit).to_owned())],
        ),
        LineWarning::NoPct => t(state, "import-warn-no-pct"),
        LineWarning::PctUnreadable => t(state, "import-warn-pct-unreadable"),
        LineWarning::PctDiffers { read, computed } => t_with(
            state,
            "import-warn-pct-differs",
            &[("read", pct_text(*read)), ("computed", pct_text(*computed))],
        ),
        LineWarning::PctOutOfRange => t(state, "import-warn-pct-out-of-range"),
        LineWarning::NoMatch => t(state, "import-warn-no-match"),
        LineWarning::AmbiguousMatch => t(state, "import-warn-ambiguous-match"),
        LineWarning::SimilarName { ingredient_name } => t_with(
            state,
            "import-warn-similar-name",
            &[("name", ingredient_name.clone())],
        ),
        LineWarning::RoleDiffers { read, ingredient } => t_with(
            state,
            "import-warn-role-differs",
            &[
                ("read", role_text(state, *read)),
                ("ingredient", role_text(state, *ingredient)),
            ],
        ),
        LineWarning::StarterNoHydration => t(state, "import-warn-starter-no-hydration"),
        LineWarning::StarterHydrationAssumed { hydration } => t_with(
            state,
            "import-warn-starter-hydration-assumed",
            &[("hydration", pct_text(*hydration))],
        ),
        LineWarning::StarterFromSection { title } => t_with(
            state,
            "import-warn-starter-from-section",
            &[("section", title.clone())],
        ),
        LineWarning::HydrationUnreadable => t(state, "import-warn-hydration-unreadable"),
        LineWarning::HydrationDiffers { read, ingredient } => t_with(
            state,
            "import-warn-hydration-differs",
            &[
                ("read", pct_text(*read)),
                ("ingredient", pct_text(*ingredient)),
            ],
        ),
        LineWarning::UnresolvedReference { to } => t_with(
            state,
            "import-warn-unresolved-reference",
            &[("section", to.clone())],
        ),
        LineWarning::AmountNotMeasurable => t(state, "import-warn-amount-not-measurable"),
    }
}

fn warning(state: &AppState, warning: &Warning) -> String {
    match warning {
        Warning::FlourRescaled { from } => t_with(
            state,
            "import-warn-flour-rescaled",
            &[("from", pct_text(*from))],
        ),
        Warning::NoMainFlour => t(state, "import-warn-no-main-flour"),
        Warning::DoughWeightUnreadable => t(state, "import-warn-dough-weight-unreadable"),
        Warning::DoughWeightAmbiguous => t(state, "import-warn-dough-weight-ambiguous"),
    }
}

/// Thousandths of a gram as whole grams, rounded half up.
fn whole_grams_text(grams_x1000: u64) -> String {
    grams_text(grams_x1000.saturating_add(500) / 1000)
}

/// A line that can go into a draft: a percentage a draft line can hold.
fn usable(line: &ProposedLine) -> Option<Pct> {
    line.pct
        .filter(|pct| pct.thousandths() > 0 && *pct <= MAX_LINE_PCT)
}

/// The name a new ingredient gets: the one proposed, or else the name as read.
fn new_name(line: &ProposedLine) -> String {
    match &line.matched {
        Match::New { name } => name.clone(),
        Match::Existing(_) | Match::Section(_) => line.name.clone(),
    }
}

/// Every line of every section with its section, in the order the review shows them. A
/// line's place here is its number in the form.
fn flat_lines(proposal: &Proposal) -> impl Iterator<Item = (usize, &ProposedLine)> {
    proposal
        .sections
        .iter()
        .enumerate()
        .flat_map(|(s, section)| section.draft.lines.iter().map(move |line| (s, line)))
}

/// The section a line links only because no other line uses it: the baker can leave it
/// out of the main recipe.
fn optional_link(proposal: &Proposal, line: &ProposedLine) -> Option<usize> {
    match line.matched {
        Match::Section(to)
            if proposal
                .sections
                .get(to)
                .is_some_and(|section| section.add_to_main.is_some()) =>
        {
            Some(to)
        }
        _ => None,
    }
}

/// Whether the main recipe's line for section `s` has a percentage a draft can hold: every
/// line of the section has a weight.
fn can_add(proposal: &Proposal, s: usize) -> bool {
    proposal
        .main()
        .draft
        .lines
        .iter()
        .any(|line| line.matched == Match::Section(s) && usable(line).is_some())
}

/// Whether section `s` is made into one starter ingredient instead of a recipe: it can be,
/// and the review says so.
fn as_starter(proposal: &Proposal, review: &Review, s: usize) -> bool {
    proposal
        .sections
        .get(s)
        .is_some_and(|section| section.starter.is_some())
        && review.sections.get(s).is_some_and(|r| r.starter.on)
}

/// Whether a line goes into its draft as the review stands: it has a usable percentage,
/// and a section it links only optionally is ticked.
fn kept(proposal: &Proposal, review: &Review, line: &ProposedLine) -> bool {
    usable(line).is_some()
        && optional_link(proposal, line)
            .is_none_or(|to| review.sections.get(to).is_some_and(|r| r.add))
}

/// How many levels of sub-recipes each section's draft would have below it, with the lines
/// the review keeps.
fn levels(proposal: &Proposal, review: &Review) -> Vec<usize> {
    fn below(proposal: &Proposal, review: &Review, s: usize, known: &mut [Option<usize>]) -> usize {
        if let Some(levels) = known[s] {
            return levels;
        }
        // The proposal has no loops; a loop would count as too deep instead of recursing.
        known[s] = Some(usize::MAX);
        let mut levels = 0;
        for line in &proposal.sections[s].draft.lines {
            if let Match::Section(to) = line.matched
                && kept(proposal, review, line)
                && !as_starter(proposal, review, to)
            {
                levels = levels.max(below(proposal, review, to, known).saturating_add(1));
            }
        }
        known[s] = Some(levels);
        levels
    }
    let mut known = vec![None; proposal.sections.len()];
    (0..proposal.sections.len())
        .map(|s| below(proposal, review, s, &mut known))
        .collect()
}

/// The form field of a section: the main recipe keeps the plain name.
fn section_field(prefix: &str, s: usize, main: bool) -> String {
    if main {
        prefix.to_owned()
    } else {
        format!("{prefix}-{s}")
    }
}

/// The proposal for a done task, against the ingredients there are now.
/// A model's answer is the JSON alone; a pasted one is read again as it was pasted.
struct Proposed {
    proposal: Proposal,
    ingredients: Vec<Ingredient>,
    /// The paste held more than one recipe; the first was taken.
    more_than_one: bool,
}

async fn proposal_for(state: &AppState, task: &Task) -> Step<Proposed> {
    let raw = task
        .raw_output
        .as_deref()
        .ok_or_else(|| fail(state, &"done task without output"))?;
    let (read, more_than_one) = match serde_json::from_str::<ai::RecipeExtract>(raw) {
        Ok(read) => (read, false),
        Err(_) => {
            let pasted = ai::recipe::parse_pasted(raw).map_err(|e| fail(state, &e))?;
            (pasted.value, pasted.more_than_one)
        }
    };
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let ingredients = recipes::ingredients::list(&mut conn)
        .await
        .map_err(|e| fail(state, &e))?;
    Ok(Proposed {
        proposal: proposal::propose_recipes(&to_extract(&read), &ingredients),
        ingredients,
        more_than_one,
    })
}

/// One section of the review form.
struct SectionReview {
    name: String,
    kind: String,
    /// "Add to the main recipe" is ticked.
    add: bool,
    starter: StarterReview,
}

/// The choice for a preferment that can be one starter ingredient.
#[derive(Default)]
struct StarterReview {
    /// "Starter ingredient", not "Own recipe".
    on: bool,
    /// An ingredient id or [`NEW`].
    choice: String,
    /// The name and hydration of a new starter.
    name: String,
    hydration: String,
}

/// The review form as posted, or as proposed before the first post.
struct Review {
    sections: Vec<SectionReview>,
    method: String,
    notes: String,
    /// Per line: an ingredient id or [`NEW`]; empty for a sub-recipe line.
    choices: Vec<String>,
    /// Per line: the name a new ingredient gets.
    names: Vec<String>,
    roles: Vec<String>,
    hydrations: Vec<String>,
}

fn steps_text(steps: &[String]) -> String {
    steps
        .iter()
        .map(|step| step.trim())
        .filter(|step| !step.is_empty())
        .enumerate()
        .map(|(i, step)| format!("{}. {step}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Review {
    fn proposed(proposal: &Proposal) -> Self {
        let main = &proposal.main().draft;
        Self {
            sections: proposal
                .sections
                .iter()
                .enumerate()
                .map(|(s, section)| SectionReview {
                    name: section.draft.name.clone(),
                    kind: section.kind.code().to_owned(),
                    add: section.add_to_main.unwrap_or(false) && can_add(proposal, s),
                    starter: section.starter.as_ref().map_or_else(
                        StarterReview::default,
                        |starter| StarterReview {
                            on: starter.default,
                            choice: starter
                                .existing
                                .map_or_else(|| NEW.to_owned(), |(id, _)| id.get().to_string()),
                            name: starter.name.clone(),
                            hydration: bakers_pct_value(starter.hydration),
                        },
                    ),
                })
                .collect(),
            method: steps_text(&main.steps),
            notes: main.notes.clone().unwrap_or_default(),
            choices: flat_lines(proposal)
                .map(|(_, line)| match &line.matched {
                    Match::Existing(id) => id.get().to_string(),
                    Match::New { .. } => NEW.to_owned(),
                    Match::Section(_) => String::new(),
                })
                .collect(),
            names: flat_lines(proposal)
                .map(|(_, line)| new_name(line))
                .collect(),
            roles: flat_lines(proposal)
                .map(|(_, line)| line.role.code().to_owned())
                .collect(),
            hydrations: flat_lines(proposal)
                .map(|(_, line)| line.hydration.map(bakers_pct_value).unwrap_or_default())
                .collect(),
        }
    }

    /// The form as posted. A preferment that can be a starter ingredient posts only the
    /// fields of the choice made (`design/app.js` switches the others off); the other
    /// choice keeps what was proposed, so it is still filled in when the baker switches.
    /// A form without a line's name field keeps the name proposed.
    fn posted(fields: &Fields, proposal: &Proposal) -> Self {
        let mut proposed = Self::proposed(proposal);
        let section_of: Vec<usize> = flat_lines(proposal).map(|(s, _)| s).collect();
        let on: Vec<bool> = proposal
            .sections
            .iter()
            .enumerate()
            .map(|(s, section)| {
                section.starter.is_some() && fields.text(&format!("as-{s}")) == AS_STARTER
            })
            .collect();
        let each = |prefix: &str, proposed: Vec<String>| {
            proposed
                .into_iter()
                .enumerate()
                .map(|(i, proposed)| {
                    let field = format!("{prefix}-{i}");
                    if on[section_of[i]] || (prefix == "new-name" && !fields.checked(&field)) {
                        proposed
                    } else {
                        fields.text(&field).to_owned()
                    }
                })
                .collect()
        };
        Self {
            names: each("new-name", std::mem::take(&mut proposed.names)),
            choices: each("line", std::mem::take(&mut proposed.choices)),
            roles: each("role", std::mem::take(&mut proposed.roles)),
            hydrations: each("hydration", std::mem::take(&mut proposed.hydrations)),
            sections: proposed
                .sections
                .into_iter()
                .enumerate()
                .map(|(s, proposed)| {
                    let field = |prefix| section_field(prefix, s, s == proposal.main);
                    let add = !fields.text(&format!("add-{s}")).is_empty();
                    if on[s] {
                        SectionReview {
                            add,
                            starter: StarterReview {
                                on: true,
                                choice: fields.text(&format!("starter-{s}")).to_owned(),
                                name: fields.text(&format!("starter-name-{s}")).to_owned(),
                                hydration: fields
                                    .text(&format!("starter-hydration-{s}"))
                                    .to_owned(),
                            },
                            ..proposed
                        }
                    } else {
                        SectionReview {
                            name: fields.text(&field("name")).to_owned(),
                            kind: fields.text(&field("kind")).to_owned(),
                            add,
                            starter: StarterReview {
                                on: false,
                                ..proposed.starter
                            },
                        }
                    }
                })
                .collect(),
            method: fields.raw("method").to_owned(),
            notes: fields.raw("notes").trim().to_owned(),
        }
    }
}

/// An ingredient to choose for a line, with the role it counts as (empty for a new one).
struct ChoiceOption {
    value: String,
    label: String,
    selected: bool,
    role: String,
}

struct LineView {
    index: usize,
    text: String,
    section: String,
    grams: String,
    pct: String,
    /// Why the line stays out of the draft; empty when it goes in.
    left_out: String,
    /// The recipe a sub-recipe line uses, instead of an ingredient to choose.
    sub: String,
    /// For a line that uses a preferment that can be a starter ingredient: that section's
    /// "use as" field, what the line is as a starter, and whether that is the choice.
    sub_as: String,
    sub_starter: String,
    sub_starter_on: bool,
    choice: String,
    options: Vec<ChoiceOption>,
    /// A new ingredient is chosen: its name, role and hydration fields show.
    new: bool,
    name: String,
    name_value: String,
    /// The role of the chosen ingredient, shown instead of the role field.
    role_text: String,
    role: String,
    roles: Vec<SelectOption>,
    hydration: String,
    hydration_value: String,
    /// The hydration field shows: a new starter.
    starter: bool,
    warnings: Vec<String>,
}

/// One section of the review: the recipe it makes and its lines.
struct SectionView {
    /// Unique per table on the page; empty for the first, so a recipe without sections
    /// keeps the ids it always had.
    suffix: String,
    title: String,
    main: bool,
    name: String,
    name_value: String,
    kind: String,
    kinds: Vec<SelectOption>,
    /// The "add to the main recipe" checkbox; empty when the section has none.
    add: String,
    add_checked: bool,
    /// Which recipes use this one.
    used_in: String,
    warnings: Vec<String>,
    /// What the lines weigh together as read; empty when no line has a weight.
    total: String,
    /// How many lines are not in the total; empty when every line is.
    total_note: String,
    lines: Vec<LineView>,
    starter: Option<StarterView>,
}

/// The choice for a preferment of flour and water: one starter ingredient or its own recipe.
struct StarterView {
    /// The "use as" field. The fields of each choice carry `data-import-as`.
    mode: String,
    modes: Vec<SelectOption>,
    on: bool,
    as_starter: String,
    as_recipe: String,
    /// The grain and hydration worked out from the section.
    computed: String,
    /// What was read for the section's lines with a warning that matters for that.
    doubts: Vec<Doubt>,
    choice: String,
    options: Vec<SelectOption>,
    /// A new starter is chosen: its name and hydration fields show.
    new: bool,
    name: String,
    name_value: String,
    hydration: String,
    hydration_value: String,
}

struct Doubt {
    text: String,
    warning: String,
}

fn as_value(s: usize, choice: &str) -> String {
    format!("as-{s}:{choice}")
}

fn starter_view(
    state: &AppState,
    s: usize,
    lines: &[ProposedLine],
    starter: &StarterProposal,
    ingredients: &[Ingredient],
    review: &StarterReview,
) -> StarterView {
    let grain = starter.grain.map_or_else(
        || t(state, "import-starter-grain-unknown"),
        |grain| {
            let grain = t_with(
                state,
                "import-starter-grain",
                &[("grain", grain.to_owned())],
            );
            if starter.wholegrain {
                t_with(state, "import-starter-grain-whole", &[("grain", grain)])
            } else {
                grain
            }
        },
    );
    let mut computed = t_with(
        state,
        "import-starter-computed",
        &[("grain", grain), ("hydration", pct_text(starter.hydration))],
    );
    if starter.seed {
        computed.push(' ');
        computed.push_str(&t(state, "import-starter-seed"));
    }
    let mut options = vec![SelectOption {
        value: NEW.to_owned(),
        label: t(state, "import-starter-new"),
        selected: review.choice == NEW,
    }];
    options.extend(
        ingredients
            .iter()
            .filter(|ingredient| ingredient.role == IngredientRole::Starter)
            .map(|ingredient| {
                let value = ingredient.id.get().to_string();
                SelectOption {
                    selected: review.choice == value,
                    value,
                    label: match ingredient.hydration {
                        Some(hydration) => t_with(
                            state,
                            "import-starter-existing",
                            &[
                                ("name", ingredient.name.clone()),
                                ("hydration", pct_text(hydration)),
                            ],
                        ),
                        None => ingredient.name.clone(),
                    },
                }
            }),
    );
    StarterView {
        mode: format!("as-{s}"),
        modes: [
            (AS_STARTER, "import-starter-as-starter"),
            (AS_RECIPE, "import-starter-as-recipe"),
        ]
        .into_iter()
        .map(|(value, label)| SelectOption {
            value: value.to_owned(),
            label: t(state, label),
            selected: review.on == (value == AS_STARTER),
        })
        .collect(),
        on: review.on,
        as_starter: as_value(s, AS_STARTER),
        as_recipe: as_value(s, AS_RECIPE),
        computed,
        doubts: lines
            .iter()
            .flat_map(|line| {
                line.warnings
                    .iter()
                    .filter(|warning| {
                        !matches!(
                            warning,
                            LineWarning::NoMatch
                                | LineWarning::AmbiguousMatch
                                | LineWarning::StarterNoHydration
                        )
                    })
                    .map(|warning| Doubt {
                        text: line.text.clone(),
                        warning: line_warning(state, warning),
                    })
            })
            .collect(),
        choice: format!("starter-{s}"),
        options,
        new: review.choice == NEW,
        name: format!("starter-name-{s}"),
        name_value: review.name.clone(),
        hydration: format!("starter-hydration-{s}"),
        hydration_value: review.hydration.clone(),
    }
}

fn line_view(
    state: &AppState,
    i: usize,
    line: &ProposedLine,
    proposal: &Proposal,
    ingredients: &[Ingredient],
    review: &Review,
) -> LineView {
    let starter_of = match line.matched {
        Match::Section(to) if proposal.starter_for(line).is_some() => Some(to),
        _ => None,
    };
    let chosen = review.choices.get(i).map_or("", String::as_str);
    let sub = match line.matched {
        Match::Section(to) => t_with(
            state,
            "import-line-sub",
            &[(
                "recipe",
                review
                    .sections
                    .get(to)
                    .map(|section| section.name.clone())
                    .unwrap_or_default(),
            )],
        ),
        _ => String::new(),
    };
    let mut options = Vec::new();
    if sub.is_empty() {
        options.push(ChoiceOption {
            value: NEW.to_owned(),
            label: t(state, "import-line-new"),
            selected: chosen == NEW,
            role: String::new(),
        });
        options.extend(ingredients.iter().map(|ingredient| {
            let value = ingredient.id.get().to_string();
            ChoiceOption {
                selected: chosen == value,
                value,
                label: ingredient.name.clone(),
                role: t(state, role_label(ingredient.role)),
            }
        }));
    }
    let role_text = options
        .iter()
        .find(|option| option.selected)
        .map(|option| option.role.clone())
        .unwrap_or_default();
    let role = review.roles.get(i).map_or("", String::as_str);
    let new = chosen == NEW;
    LineView {
        index: i,
        text: line.text.clone(),
        section: line
            .section
            .as_deref()
            .filter(|_| review.sections.len() == 1)
            .map_or_else(String::new, |section| {
                t_with(
                    state,
                    "import-line-section",
                    &[("section", section.to_owned())],
                )
            }),
        grams: line.grams_x1000.map_or_else(String::new, |grams| {
            t_with(
                state,
                "import-line-grams",
                &[("grams", whole_grams_text(grams))],
            )
        }),
        pct: line.pct.map_or_else(String::new, pct_text),
        left_out: match usable(line) {
            Some(_) => String::new(),
            None => t(state, "import-line-left-out"),
        },
        sub,
        sub_as: starter_of.map_or_else(String::new, |to| format!("as-{to}")),
        sub_starter: starter_of.map_or_else(String::new, |to| {
            t_with(
                state,
                "import-line-starter",
                &[("section", proposal.sections[to].title.clone())],
            )
        }),
        sub_starter_on: starter_of.is_some_and(|to| as_starter(proposal, review, to)),
        choice: format!("line-{i}"),
        options,
        new,
        name: format!("new-name-{i}"),
        name_value: review.names.get(i).cloned().unwrap_or_default(),
        role_text,
        role: format!("role-{i}"),
        roles: IngredientRole::ALL
            .into_iter()
            .map(|r| SelectOption {
                value: r.code().to_owned(),
                label: t(state, role_label(r)),
                selected: r.code() == role,
            })
            .collect(),
        hydration: format!("hydration-{i}"),
        hydration_value: review.hydrations.get(i).cloned().unwrap_or_default(),
        starter: new && role == IngredientRole::Starter.code(),
        warnings: line
            .warnings
            .iter()
            .map(|warning| line_warning(state, warning))
            .collect(),
    }
}

fn section_views(
    state: &AppState,
    proposal: &Proposal,
    ingredients: &[Ingredient],
    review: &Review,
) -> Vec<SectionView> {
    let levels = levels(proposal, review);
    let mut first = 0;
    proposal
        .sections
        .iter()
        .enumerate()
        .map(|(s, section)| {
            let main = s == proposal.main;
            let kind = review.sections.get(s).map_or("", |r| r.kind.as_str());
            let lines = section
                .draft
                .lines
                .iter()
                .enumerate()
                .map(|(n, line)| line_view(state, first + n, line, proposal, ingredients, review))
                .collect();
            first += section.draft.lines.len();
            let users: Vec<String> = section
                .used_in
                .iter()
                .filter_map(|user| review.sections.get(*user))
                .map(|user| user.name.clone())
                .collect();
            let mut warnings: Vec<String> = section
                .draft
                .warnings
                .iter()
                .map(|w| warning(state, w))
                .collect();
            let total = proposal.total(s, |to| review.sections.get(to).is_some_and(|r| r.add));
            if let Some((total, printed)) =
                total.and_then(|total| Some((total, total.printed_differs?)))
            {
                warnings.push(t_with(
                    state,
                    "import-warn-total-differs",
                    &[
                        ("printed", whole_grams_text(printed)),
                        ("sum", whole_grams_text(total.grams_x1000)),
                    ],
                ));
            }
            if section.add_to_main.is_some() && !can_add(proposal, s) {
                warnings.push(t(state, "import-warn-section-no-weight"));
            }
            if levels[s] > MAX_NESTING {
                warnings.push(t(state, "import-warn-too-deep"));
            }
            SectionView {
                suffix: suffix(s),
                title: section.title.clone(),
                main,
                name: section_field("name", s, main),
                name_value: review
                    .sections
                    .get(s)
                    .map(|r| r.name.clone())
                    .unwrap_or_default(),
                kind: section_field("kind", s, main),
                kinds: kind_options(state, kind),
                add: if section.add_to_main.is_some() {
                    format!("add-{s}")
                } else {
                    String::new()
                },
                add_checked: review.sections.get(s).is_some_and(|r| r.add),
                used_in: if users.is_empty() {
                    String::new()
                } else {
                    t_with(
                        state,
                        "import-section-used-in",
                        &[("recipes", users.join(", "))],
                    )
                },
                warnings,
                total: total.map_or_else(String::new, |total| {
                    t_with(
                        state,
                        "import-total",
                        &[("grams", whole_grams_text(total.grams_x1000))],
                    )
                }),
                total_note: total.filter(|total| total.uncounted > 0).map_or_else(
                    String::new,
                    |total| {
                        t_count(
                            state,
                            "import-total-uncounted",
                            u32::try_from(total.uncounted).unwrap_or(u32::MAX),
                        )
                    },
                ),
                lines,
                starter: section.starter.as_ref().zip(review.sections.get(s)).map(
                    |(starter, review)| {
                        starter_view(
                            state,
                            s,
                            &section.draft.lines,
                            starter,
                            ingredients,
                            &review.starter,
                        )
                    },
                ),
            }
        })
        .collect()
}

/// The page of one import: reading, the review, or why it failed.
#[derive(Template)]
#[template(path = "staff/recipe_import_task.html")]
struct TaskPage<'a> {
    layout: Layout<'a>,
    path: String,
    /// Still reading: the page asks again every 2 s.
    polling: bool,
    chips: Vec<Pill>,
    state: PageState,
    photos: Vec<PhotoLink>,
    errors: Errors,
}

enum PageState {
    Reading,
    /// A chat app reads: copy the prompt, attach the photos there, paste the answer here.
    Paste {
        prompt: String,
        /// The chat app the paste form is for, so a form from before a switch is refused.
        app: &'static str,
        app_href: &'static str,
        app_label: String,
        action: String,
        answer: String,
        /// Why the last paste was refused, and the message to paste back into the chat.
        refusal: String,
        fix: String,
        /// Where to send the photos to another reader instead.
        switch: String,
        read_with: Vec<SelectOption>,
    },
    Failed {
        reason: String,
        retry: String,
        read_with: Vec<SelectOption>,
    },
    Made {
        text: String,
        href: String,
    },
    Review {
        action: String,
        warnings: Vec<String>,
        sections: Vec<SectionView>,
        method_text: String,
        notes_text: String,
    },
}

/// A refused paste, shown again with its reason.
#[derive(Default)]
struct PasteForm {
    answer: String,
    error: String,
    fix: String,
}

const fn app_link(app: PastedSource) -> (&'static str, &'static str) {
    match app {
        PastedSource::ClaudeApp => ("https://claude.ai/new", "import-open-claude"),
        PastedSource::GeminiApp => ("https://gemini.google.com/app", "import-open-gemini"),
        PastedSource::Other => ("", ""),
    }
}

fn paste_error(state: &AppState, error: &PasteError) -> String {
    match error {
        PasteError::TooLarge => t(state, "import-paste-too-large"),
        PasteError::NoJson => t(state, "import-paste-no-json"),
        PasteError::BadJson(detail) => t_with(
            state,
            "import-paste-bad-json",
            &[("detail", detail.clone())],
        ),
        PasteError::Invalid(reason) => {
            t_with(state, "import-paste-invalid", &[("reason", reason.clone())])
        }
    }
}

async fn failed(state: &AppState, task: &Task, path: &str, reason: String) -> Step<PageState> {
    let chosen = match ai_reader::provider_of(task).map(ReadWith::Model) {
        Some(ReadWith::Model(provider)) if ReadWith::parse(state, provider.slug()).is_some() => {
            ReadWith::Model(provider)
        }
        _ => default_read_with(state).await?,
    };
    Ok(PageState::Failed {
        reason: t_with(state, "import-failed-reason", &[("reason", reason)]),
        retry: format!("{path}/retry"),
        read_with: read_with_options(state, chosen),
    })
}

async fn render_task(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    task: &Task,
    review: Option<Review>,
    paste: PasteForm,
    errors: Errors,
) -> Outcome {
    let path = task_path(task.id);
    let page_state = match task.status {
        _ if ai_reader::is_stale(state.ai.as_deref(), task, state.clock.now()) => {
            failed(state, task, &path, t(state, "import-interrupted")).await?
        }
        Status::Pending | Status::Running => match ai_reader::chat_app(task) {
            Some(app) => {
                let (app_href, app_label) = app_link(app);
                PageState::Paste {
                    prompt: ai::recipe::chat_prompt(),
                    app: ReadWith::App(app).value(),
                    app_href,
                    app_label: t(state, app_label),
                    action: format!("{path}/paste"),
                    answer: paste.answer,
                    refusal: paste.error,
                    fix: paste.fix,
                    switch: format!("{path}/switch"),
                    read_with: read_with_options(state, ReadWith::App(app)),
                }
            }
            None => PageState::Reading,
        },
        Status::Failed => {
            failed(state, task, &path, task.error.clone().unwrap_or_default()).await?
        }
        Status::Done => match task.recipe_id {
            Some(recipe_id) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
                let recipe = store::get(&mut conn, recipe_id)
                    .await
                    .map_err(|e| fail(state, &e))?;
                PageState::Made {
                    text: t_with(state, "import-made", &[("recipe", recipe.name)]),
                    href: recipe_path(recipe_id),
                }
            }
            None => {
                let Proposed {
                    proposal,
                    ingredients,
                    more_than_one,
                } = proposal_for(state, task).await?;
                let review = review.unwrap_or_else(|| Review::proposed(&proposal));
                let mut warnings = Vec::new();
                if more_than_one {
                    warnings.push(t(state, "import-paste-more-than-one"));
                }
                PageState::Review {
                    action: format!("{path}/create"),
                    warnings,
                    sections: section_views(state, &proposal, &ingredients, &review),
                    method_text: review.method,
                    notes_text: review.notes,
                }
            }
        },
    };
    let mut conn = state.pool.acquire().await.map_err(|e| fail(state, &e))?;
    let images = tasks::image_infos(&mut conn, task.id)
        .await
        .map_err(|e| fail(state, &e))?;
    drop(conn);
    Ok(pages::render(
        state,
        status,
        &TaskPage {
            layout: layout(state, session).await?,
            path,
            polling: matches!(page_state, PageState::Reading),
            chips: Vec::new(),
            state: page_state,
            photos: photo_links(state, task.id, &images),
            errors,
        },
    ))
}

/// The answer pasted from a chat app. A refused paste comes back with its reason and a
/// message to paste back into the chat; an accepted one finishes the task for review.
pub async fn paste(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let task = load_task(&state, &raw).await?;
        let waiting = task.status == Status::Pending;
        let Some(app) = ai_reader::chat_app(&task)
            .filter(|app| waiting && fields.text("app") == ReadWith::App(*app).value())
        else {
            return Ok(redirect(&headers, task_path(task.id)));
        };
        let answer = fields.raw("answer");
        let refused = match ai::recipe::parse_pasted(answer) {
            Ok(_) => {
                let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
                match tasks::finish_pasted(&mut conn, state.clock.as_ref(), task.id, app, answer)
                    .await
                {
                    Ok(()) | Err(tasks::Error::Status(_)) => {
                        return Ok(redirect(&headers, task_path(task.id)));
                    }
                    Err(tasks::Error::TooLarge) => PasteError::TooLarge,
                    Err(other) => return Err(fail(&state, &other).into()),
                }
            }
            Err(error) => error,
        };
        let mut errors = Errors::default();
        errors.add("answer", paste_error(&state, &refused));
        let form = PasteForm {
            answer: answer.to_owned(),
            error: paste_error(&state, &refused),
            fix: refused.fix(),
        };
        render_task(
            &state,
            &session,
            invalid_status(&headers),
            &task,
            None,
            form,
            errors,
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn task_page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Path(raw): Path<String>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let task = load_task(&state, &raw).await?;
        render_task(
            &state,
            &session,
            StatusCode::OK,
            &task,
            None,
            PasteForm::default(),
            Errors::default(),
        )
        .await
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// One line of a draft to create.
struct Planned {
    part: Part,
    pct: Pct,
    flour: bool,
    /// Counted as flour in the proposal.
    proposed_flour: bool,
    grams_x1000: Option<u64>,
}

#[derive(Clone, Copy)]
enum Part {
    Existing(IngredientId),
    /// An index into the new ingredients.
    New(usize),
    /// The draft made from another section, by its index in the proposal.
    Section(usize),
}

/// One recipe to create, from a section of the proposal.
struct PlannedRecipe {
    section: usize,
    main: bool,
    input: RecipeInput,
    lines: Vec<Planned>,
}

impl PlannedRecipe {
    /// The dough weight at which the draft's lines weigh what was read.
    fn weight_as_read(&self) -> Option<u32> {
        proposal::weight_as_read(
            &self
                .lines
                .iter()
                .map(|line| (line.grams_x1000, line.pct))
                .collect::<Vec<_>>(),
        )
    }
}

struct Plan {
    /// In the order to create them: a section before every section that uses it.
    recipes: Vec<PlannedRecipe>,
    new_ingredients: Vec<IngredientInput>,
    /// Per new ingredient, the section of the first line it is for.
    new_in: Vec<usize>,
    method: String,
    notes: String,
}

/// The suffix of a section's ids and error keys, as [`SectionView::suffix`].
fn suffix(s: usize) -> String {
    if s == 0 {
        String::new()
    } else {
        format!("-{s}")
    }
}

/// The drafts the reviewed form asks for, or the form's mistakes. Lines without a usable
/// percentage are left out, and so is the line for a section the baker does not add to
/// the main recipe; that section is still made, on its own. Each draft's flour ends at
/// exactly 100%.
fn plan(
    state: &AppState,
    proposal: &Proposal,
    ingredients: &[Ingredient],
    review: &Review,
) -> Result<Plan, Errors> {
    let mut errors = Errors::default();
    let by_id: HashMap<String, &Ingredient> = ingredients
        .iter()
        .map(|ingredient| (ingredient.id.get().to_string(), ingredient))
        .collect();
    let mut new_ingredients: Vec<IngredientInput> = Vec::new();
    let mut new_in: Vec<usize> = Vec::new();
    let mut recipes = Vec::with_capacity(proposal.sections.len());
    // Per section made into a starter ingredient, once a line uses it: its ingredient, or
    // `None` when the form has a mistake there.
    let mut starters: HashMap<usize, Option<Part>> = HashMap::new();
    let mut i = 0;
    for (s, section) in proposal.sections.iter().enumerate() {
        if as_starter(proposal, review, s) {
            i += section.draft.lines.len();
            continue;
        }
        let main = s == proposal.main;
        let (name, kind) = review
            .sections
            .get(s)
            .map_or(("", ""), |r| (r.name.trim(), r.kind.as_str()));
        if name.is_empty() {
            errors.add(
                &section_field("name", s, main),
                t(state, "recipe-error-name"),
            );
        }
        let kind = kind.parse::<RecipeKind>();
        if kind.is_err() {
            errors.add(
                &section_field("kind", s, main),
                t(state, "recipe-error-kind"),
            );
        }
        let mut lines = Vec::new();
        for line in &section.draft.lines {
            let index = i;
            i += 1;
            let link = optional_link(proposal, line);
            if link.is_some_and(|to| !review.sections.get(to).is_some_and(|r| r.add)) {
                continue;
            }
            let Some(pct) = usable(line) else {
                if let Some(to) = link {
                    errors.add(
                        &format!("add-{to}"),
                        t(state, "import-error-section-no-weight"),
                    );
                }
                continue;
            };
            if let Match::Section(to) = line.matched
                && as_starter(proposal, review, to)
            {
                let part = *starters.entry(to).or_insert_with(|| {
                    starter_part(
                        state,
                        (to, s),
                        &review.sections[to].starter,
                        &by_id,
                        (&mut new_ingredients, &mut new_in),
                        &mut errors,
                    )
                });
                if let Some(part) = part {
                    lines.push(Planned {
                        part,
                        pct,
                        flour: false,
                        proposed_flour: false,
                        grams_x1000: line.grams_x1000,
                    });
                }
                continue;
            }
            if let Match::Section(to) = line.matched {
                lines.push(Planned {
                    part: Part::Section(to),
                    pct,
                    flour: false,
                    proposed_flour: false,
                    grams_x1000: line.grams_x1000,
                });
                continue;
            }
            let choice = review.choices.get(index).map_or("", String::as_str);
            let (part, role) = if choice == NEW {
                let Ok(role) = review.roles.get(index).map_or("", String::as_str).parse() else {
                    errors.add(&format!("role-{index}"), t(state, "ingredient-error-role"));
                    continue;
                };
                let hydration = if role == IngredientRole::Starter {
                    let typed = review.hydrations.get(index).map_or("", String::as_str);
                    let Some(hydration) = parse_hydration(typed) else {
                        errors.add(
                            &format!("hydration-{index}"),
                            t(state, "import-error-hydration"),
                        );
                        continue;
                    };
                    Some(hydration)
                } else {
                    None
                };
                let name = review.names.get(index).map_or("", |name| name.trim());
                let key = i18n::search_key(name);
                let name_field = format!("new-name-{index}");
                if name.is_empty() {
                    errors.add(&name_field, t(state, "ingredient-error-name"));
                    continue;
                }
                if name.chars().count() > MAX_NEW_NAME {
                    errors.add(
                        &name_field,
                        t_with(
                            state,
                            "import-error-name-long",
                            &[("max", MAX_NEW_NAME.to_string())],
                        ),
                    );
                    continue;
                }
                if by_id
                    .values()
                    .any(|ingredient| i18n::search_key(&ingredient.name) == key)
                {
                    errors.add(&name_field, t(state, "import-error-duplicate-ingredient"));
                    continue;
                }
                let at = match new_ingredients
                    .iter()
                    .position(|new| i18n::search_key(&new.name) == key)
                {
                    Some(at) => {
                        if new_ingredients[at].role != role
                            || new_ingredients[at].hydration != hydration
                        {
                            errors.add(&name_field, t(state, "import-error-name-twice"));
                            continue;
                        }
                        at
                    }
                    None => {
                        new_in.push(s);
                        new_ingredients.push(IngredientInput {
                            name: name.to_owned(),
                            label_name: String::new(),
                            role,
                            hydration,
                            supplier_name: String::new(),
                            allergens: std::collections::BTreeSet::new(),
                        });
                        new_ingredients.len() - 1
                    }
                };
                (Part::New(at), role)
            } else if let Some(ingredient) = by_id.get(choice) {
                (Part::Existing(ingredient.id), ingredient.role)
            } else {
                errors.add(&format!("line-{index}"), t(state, "import-error-choose"));
                continue;
            };
            lines.push(Planned {
                part,
                pct,
                flour: role == IngredientRole::Flour,
                proposed_flour: line.role == IngredientRole::Flour,
                grams_x1000: line.grams_x1000,
            });
        }
        if lines.len() > MAX_LINES {
            errors.add(
                &format!("lines{}", suffix(s)),
                t_with(
                    state,
                    "import-error-too-many-lines",
                    &[("max", MAX_LINES.to_string())],
                ),
            );
        }
        if let Ok(kind) = kind {
            recipes.push(PlannedRecipe {
                section: s,
                main,
                input: RecipeInput {
                    name: name.to_owned(),
                    kind,
                },
                lines,
            });
        }
    }
    for (s, levels) in levels(proposal, review).into_iter().enumerate() {
        if levels > MAX_NESTING {
            errors.add(
                &format!("lines{}", suffix(s)),
                t(state, "recipe-error-nesting"),
            );
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    for recipe in &mut recipes {
        regram(&mut recipe.lines);
        let shares: Vec<Share> = recipe
            .lines
            .iter()
            .map(|line| Share {
                pct: line.pct,
                flour: line.flour,
            })
            .collect();
        for (line, pct) in recipe.lines.iter_mut().zip(flour::round_tenths(&shares)) {
            line.pct = pct;
        }
    }
    Ok(Plan {
        recipes: in_creation_order(recipes),
        new_ingredients,
        new_in,
        method: review.method.clone(),
        notes: review.notes.clone(),
    })
}

/// The starter ingredient the review chose for section `to`, first used by a line of
/// section `user`: an existing starter, or a new one with the name and hydration typed.
/// `None` with the mistake added to `errors`.
fn starter_part(
    state: &AppState,
    (to, user): (usize, usize),
    review: &StarterReview,
    by_id: &HashMap<String, &Ingredient>,
    (new_ingredients, new_in): (&mut Vec<IngredientInput>, &mut Vec<usize>),
    errors: &mut Errors,
) -> Option<Part> {
    if review.choice != NEW {
        return match by_id.get(review.choice.as_str()) {
            Some(ingredient) if ingredient.role == IngredientRole::Starter => {
                Some(Part::Existing(ingredient.id))
            }
            _ => {
                errors.add(&format!("starter-{to}"), t(state, "import-error-choose"));
                None
            }
        };
    }
    let name = review.name.trim();
    let key = i18n::search_key(name);
    let name_field = format!("starter-name-{to}");
    if name.is_empty() {
        errors.add(&name_field, t(state, "ingredient-error-name"));
    } else if by_id
        .values()
        .any(|ingredient| i18n::search_key(&ingredient.name) == key)
    {
        errors.add(&name_field, t(state, "import-error-duplicate-ingredient"));
    }
    let hydration = parse_hydration(&review.hydration);
    if hydration.is_none() {
        errors.add(
            &format!("starter-hydration-{to}"),
            t(state, "import-error-hydration"),
        );
    }
    if !errors.get(&name_field).is_empty() {
        return None;
    }
    let hydration = hydration?;
    if let Some(at) = new_ingredients
        .iter()
        .position(|new| i18n::search_key(&new.name) == key)
    {
        let same = new_ingredients[at].role == IngredientRole::Starter
            && new_ingredients[at].hydration == Some(hydration);
        if !same {
            errors.add(&name_field, t(state, "import-error-duplicate-ingredient"));
        }
        return same.then_some(Part::New(at));
    }
    new_in.push(user);
    new_ingredients.push(IngredientInput {
        name: name.to_owned(),
        label_name: String::new(),
        role: IngredientRole::Starter,
        hydration: Some(hydration),
        supplier_name: String::new(),
        allergens: std::collections::BTreeSet::new(),
    });
    Some(Part::New(new_ingredients.len() - 1))
}

/// `recipes` with every section after the sections its lines use. The proposal has no
/// loops; a recipe in one would come last.
fn in_creation_order(mut recipes: Vec<PlannedRecipe>) -> Vec<PlannedRecipe> {
    let mut ordered: Vec<PlannedRecipe> = Vec::with_capacity(recipes.len());
    while !recipes.is_empty() {
        let ready = recipes
            .iter()
            .position(|recipe| {
                recipe.lines.iter().all(|line| match line.part {
                    Part::Section(to) => ordered.iter().any(|made| made.section == to),
                    Part::Existing(_) | Part::New(_) => true,
                })
            })
            .unwrap_or(0);
        ordered.push(recipes.remove(ready));
    }
    ordered
}

/// When the baker's choices change which lines are flour, every line is worked out again
/// from its grams against the new flour (ADR 0053). Without grams on every line, or when a
/// result does not fit a draft line, the percentages stay as proposed.
fn regram(lines: &mut [Planned]) {
    if lines.iter().all(|line| line.flour == line.proposed_flour) {
        return;
    }
    let Some(grams) = lines
        .iter()
        .map(|line| line.grams_x1000)
        .collect::<Option<Vec<u64>>>()
    else {
        return;
    };
    let base: u64 = lines
        .iter()
        .zip(&grams)
        .filter(|(line, _)| line.flour)
        .map(|(_, grams)| *grams)
        .sum();
    let hundred = u64::from(Pct::HUNDRED.thousandths());
    let pcts: Option<Vec<Pct>> = grams
        .iter()
        .map(|grams| {
            pct_for_grams(*grams, base, hundred)
                .filter(|pct| pct.thousandths() > 0 && *pct <= MAX_LINE_PCT)
        })
        .collect();
    if let Some(pcts) = pcts.filter(|_| base > 0) {
        for (line, pct) in lines.iter_mut().zip(pcts) {
            line.pct = pct;
        }
    }
}

/// Why the drafts could not be made, for the field the baker can fix.
enum Refused {
    Form(Errors),
    Linked(RecipeId),
}

fn refused(field: &str, message: String) -> Refused {
    let mut errors = Errors::default();
    errors.add(field, message);
    Refused::Form(errors)
}

/// Every recipe of the plan with its draft v1, the new ingredients, the method and the
/// links from the task, in one transaction; a section's draft before the drafts that use
/// it. New ingredients start without allergens: nothing is approved, so labels stay
/// blocked until someone checks them (F17). Nothing is frozen. Returns the main recipe.
async fn make(
    state: &AppState,
    staff: &Staff,
    task: &Task,
    plan: &Plan,
) -> Result<Result<RecipeId, Refused>, Rejection> {
    let mut tx = state.pool.begin().await.map_err(|e| fail(state, &e))?;
    let mut created = Vec::with_capacity(plan.new_ingredients.len());
    for (input, section) in plan.new_ingredients.iter().zip(&plan.new_in) {
        match recipes::ingredients::create(&mut tx, input).await {
            Ok(ingredient) => created.push(ingredient.id),
            Err(recipes::Error::Duplicate) => {
                return Ok(Err(refused(
                    &format!("lines{}", suffix(*section)),
                    t(state, "import-error-duplicate-ingredient"),
                )));
            }
            Err(other) => return Err(fail(state, &other).into()),
        }
    }
    let mut made: HashMap<usize, (RecipeId, RecipeVersionId)> = HashMap::new();
    let mut main = None;
    for recipe in &plan.recipes {
        let (made_recipe, draft) = match store::create(&mut tx, &recipe.input).await {
            Ok(created) => created,
            Err(recipes::Error::Duplicate) => {
                return Ok(Err(refused(
                    &section_field("name", recipe.section, recipe.main),
                    t(state, "recipe-error-duplicate"),
                )));
            }
            Err(other) => return Err(fail(state, &other).into()),
        };
        if let Some(grams) = recipe.weight_as_read() {
            store::set_source_dough(&mut tx, made_recipe.id, grams)
                .await
                .map_err(|e| fail(state, &e))?;
        }
        let mut lines = Vec::with_capacity(recipe.lines.len());
        for line in &recipe.lines {
            let part = match line.part {
                Part::Existing(id) => LinePart::Ingredient(id),
                Part::New(index) => LinePart::Ingredient(created[index]),
                Part::Section(to) => match made.get(&to) {
                    Some((_, version)) => LinePart::Sub(*version),
                    None => return Err(fail(state, &"a section before the one it uses").into()),
                },
            };
            lines.push(LineInput {
                pct: line.pct,
                part,
            });
        }
        let notes = if recipe.main {
            plan.notes.clone()
        } else {
            String::new()
        };
        match store::save_draft(
            &mut tx,
            draft.id,
            &DraftInput {
                lines,
                lead_time_hours: None,
                notes,
            },
        )
        .await
        {
            Ok(_) => {}
            Err(recipes::Error::Nesting) => {
                return Ok(Err(refused(
                    &format!("lines{}", suffix(recipe.section)),
                    t(state, "recipe-error-nesting"),
                )));
            }
            Err(other) => return Err(fail(state, &other).into()),
        }
        if recipe.main && !plan.method.trim().is_empty() {
            let seen = recipes::method::stamp(&Method::None);
            recipes::method::set_kind(&mut tx, draft.id, &seen, MethodKind::Text)
                .await
                .map_err(|e| fail(state, &e))?;
            match recipes::method::save_text(&mut tx, draft.id, &plan.method).await {
                Ok(_) => {}
                Err(recipes::Error::Invalid(_)) => {
                    return Ok(Err(refused("method", t(state, "import-error-method"))));
                }
                Err(other) => return Err(fail(state, &other).into()),
            }
        }
        audit::record(
            &mut tx,
            &audit::Entry {
                entity: AUDIT_ENTITY,
                entity_id: made_recipe.id.get(),
                action: AUDIT_IMPORTED,
                before: None,
                after: Some(serde_json::json!({
                    "ai_task_id": task.id.get(),
                    "version_id": draft.id.get(),
                })),
                actor: Actor::Staff(staff.0.id),
                at: state.clock.now(),
            },
        )
        .await
        .map_err(|e| fail(state, &e))?;
        if recipe.main {
            main = Some(made_recipe.id);
        }
        made.insert(recipe.section, (made_recipe.id, draft.id));
    }
    let Some(main) = main else {
        return Err(fail(state, &"an import without a main recipe").into());
    };
    match tasks::set_recipe(&mut tx, task.id, main).await {
        Ok(()) => {}
        Err(tasks::Error::Linked(made)) => return Ok(Err(Refused::Linked(made))),
        Err(other) => return Err(fail(state, &other).into()),
    }
    for (recipe, _) in made.values() {
        tasks::add_recipe(&mut tx, task.id, *recipe)
            .await
            .map_err(|e| fail(state, &e))?;
    }
    tx.commit().await.map_err(|e| fail(state, &e))?;
    Ok(Ok(main))
}

/// "Create draft recipe". A second post for the same import changes nothing and opens
/// the recipe the first one made.
pub async fn create(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        require(&state, &staff, Permission::Production)?;
        let task = load_task(&state, &raw).await?;
        if let Some(made) = task.recipe_id {
            return Ok(redirect(&headers, recipe_path(made)));
        }
        if task.status != Status::Done {
            return Ok(redirect(&headers, task_path(task.id)));
        }
        let Proposed {
            proposal,
            ingredients,
            ..
        } = proposal_for(&state, &task).await?;
        let review = Review::posted(&fields, &proposal);
        let refused = match plan(&state, &proposal, &ingredients, &review) {
            Ok(plan) => match make(&state, &staff, &task, &plan).await? {
                Ok(recipe) => {
                    let weight = plan
                        .recipes
                        .iter()
                        .find(|planned| planned.main)
                        .and_then(PlannedRecipe::weight_as_read)
                        .map_or_else(String::new, |grams| format!("&gewicht={grams}"));
                    return Ok(redirect(
                        &headers,
                        format!("{}?nieuw=1{weight}", recipe_path(recipe)),
                    ));
                }
                Err(refused) => refused,
            },
            Err(errors) => Refused::Form(errors),
        };
        if let Refused::Form(_) = refused {
            // A double click: the other post may have made the recipe while this one waited
            // on its name.
            if let Some(made) = load_task(&state, &raw).await?.recipe_id {
                return Ok(redirect(&headers, recipe_path(made)));
            }
        }
        match refused {
            Refused::Linked(made) => Ok(redirect(&headers, recipe_path(made))),
            Refused::Form(errors) => {
                render_task(
                    &state,
                    &session,
                    invalid_status(&headers),
                    &task,
                    Some(review),
                    PasteForm::default(),
                    errors,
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

    fn read_line(amount: &str, unit: ai::Unit) -> ai::ExtractLine {
        ai::ExtractLine {
            text: format!("{amount} {unit:?} tarwebloem"),
            name: "tarwebloem".to_owned(),
            amount: Some(amount.to_owned()),
            unit,
            pct: None,
            role_hint: ai::RoleHint::Flour,
            section: None,
            refers_to: None,
        }
    }

    fn read(lines: Vec<ai::ExtractLine>) -> ai::RecipeExtract {
        ai::RecipeExtract {
            name: " Desembrood ".to_owned(),
            kind: Some("Brood".to_owned()),
            yield_text: None,
            dough_weight_g: None,
            sections: Vec::new(),
            lines,
            steps: vec!["Mengen".to_owned()],
            notes: None,
        }
    }

    fn water(amount: &str) -> ai::ExtractLine {
        ai::ExtractLine {
            text: format!("{amount} g water"),
            name: "water".to_owned(),
            amount: Some(amount.to_owned()),
            unit: ai::Unit::Gram,
            pct: None,
            role_hint: ai::RoleHint::Water,
            section: None,
            refers_to: None,
        }
    }

    #[test]
    fn canonical_decimals_become_grams_without_ambiguity() {
        let extract = to_extract(&read(vec![
            read_line("1.25", ai::Unit::Kilogram),
            water("500"),
        ]));
        assert_eq!(extract.lines[0].amount.as_deref(), Some("1,25"));
        let proposal = proposal::propose(&extract, &[]);
        assert_eq!(proposal.lines[0].grams_x1000, Some(1_250_000));
        assert_eq!(proposal.lines[1].grams_x1000, Some(500_000));
        for line in &proposal.lines {
            assert!(
                !line.warnings.contains(&LineWarning::AmbiguousNumber),
                "{line:?}"
            );
        }
        assert_eq!(proposal.lines[0].pct, Some(Pct::HUNDRED));
        assert_eq!(proposal.lines[1].pct, Some(Pct::from_thousandths(40_000)));
        assert_eq!(proposal.name, "Desembrood");
        assert_eq!(proposal.kind, Some(RecipeKind::Dough));
    }

    #[test]
    fn a_thousand_written_canonically_is_not_ambiguous() {
        let extract = to_extract(&read(vec![read_line("1000", ai::Unit::Gram)]));
        let proposal = proposal::propose(&extract, &[]);
        assert_eq!(proposal.lines[0].grams_x1000, Some(1_000_000));
        assert!(
            !proposal.lines[0]
                .warnings
                .contains(&LineWarning::AmbiguousNumber)
        );
    }

    #[test]
    fn a_percent_line_carries_its_amount_as_the_percentage() {
        let mut line = water("70");
        line.unit = ai::Unit::Percent;
        let extract = to_extract(&read(vec![line]));
        assert_eq!(extract.lines[0].pct.as_deref(), Some("70"));
        assert_eq!(extract.lines[0].unit, Unit::Pct);
        assert_eq!(extract.lines[0].hydration_pct, None);
        let grams = to_extract(&read(vec![water("70")]));
        assert_eq!(grams.lines[0].pct, None);
    }

    #[test]
    fn every_unit_and_role_maps_to_its_twin() {
        let units = [
            (ai::Unit::Gram, Unit::G),
            (ai::Unit::Kilogram, Unit::Kg),
            (ai::Unit::Millilitre, Unit::Ml),
            (ai::Unit::Litre, Unit::L),
            (ai::Unit::Percent, Unit::Pct),
            (ai::Unit::Pieces, Unit::Pcs),
            (ai::Unit::Tablespoon, Unit::El),
            (ai::Unit::Teaspoon, Unit::Tl),
            (ai::Unit::Other, Unit::Other),
        ];
        for (read_unit, unit) in units {
            assert_eq!(to_line(&read_line("1", read_unit)).unit, unit);
        }
        let roles = [
            (ai::RoleHint::Flour, IngredientRole::Flour),
            (ai::RoleHint::Water, IngredientRole::Water),
            (ai::RoleHint::Starter, IngredientRole::Starter),
            (ai::RoleHint::Other, IngredientRole::Other),
        ];
        for (hint, role) in roles {
            let mut line = read_line("1", ai::Unit::Gram);
            line.role_hint = hint;
            assert_eq!(to_line(&line).role_hint, role);
        }
    }

    #[test]
    fn kinds_are_read_in_dutch_and_english_or_left_to_the_baker() {
        assert_eq!(kind_from_text("dough"), Some(RecipeKind::Dough));
        assert_eq!(kind_from_text("Brood"), Some(RecipeKind::Dough));
        assert_eq!(kind_from_text("Levain"), Some(RecipeKind::Preferment));
        assert_eq!(kind_from_text("Vulling"), Some(RecipeKind::Filling));
        assert_eq!(kind_from_text("taart"), None);
    }

    #[test]
    fn only_jpeg_png_and_webp_are_recognised() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(b"ftypheic"), None);
        assert_eq!(sniff(b"GIF89a"), None);
        assert_eq!(sniff(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(sniff(b""), None);
    }

    #[test]
    fn steps_become_numbered_method_text() {
        assert_eq!(
            steps_text(&[" Mengen ".to_owned(), String::new(), "Bakken".to_owned()]),
            "1. Mengen\n2. Bakken"
        );
    }
}
