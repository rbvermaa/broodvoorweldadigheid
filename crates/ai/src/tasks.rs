//! `ai_task`: every model call with its prompt, output and model, and the photos it read
//! (ADR 0061). Photos are kept exactly as uploaded; this module has no way to change or
//! remove them.

use db::time::{from_micros, to_micros};
use domain::{AiTaskId, Clock, RecipeId, StaffUserId};
use jiff::Timestamp;
use sqlx::{Acquire, PgConnection};

use crate::client::Rejected;
use crate::recipe::{MAX_PASTE_BYTES, PastedSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    RecipeImport,
    /// A draft caption for a Bread Drop (ADR 0066).
    InstagramPost,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::RecipeImport => "recipe_import",
            Self::InstagramPost => "instagram_post",
        }
    }

    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "recipe_import" => Ok(Self::RecipeImport),
            "instagram_post" => Ok(Self::InstagramPost),
            other => Err(Error::Corrupt(format!("task kind {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Running,
    Done,
    Failed,
}

impl Status {
    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "pending" => Ok(Self::Pending),
            "running" => Ok(Self::Running),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            other => Err(Error::Corrupt(format!("task status {other:?}"))),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("ai task not found")]
    NotFound,
    /// The task is not in a status that allows the change.
    #[error("ai task is {0:?}")]
    Status(Status),
    /// The task already made this recipe.
    #[error("ai task already made recipe {}", .0.get())]
    Linked(RecipeId),
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("stored data is invalid: {0}")]
    Corrupt(String),
    /// A pasted answer longer than [`MAX_PASTE_BYTES`].
    #[error("the pasted answer is too long")]
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTask<'a> {
    pub kind: Kind,
    pub model: &'a str,
    pub prompt: &'a str,
    pub staff_user_id: Option<StaffUserId>,
}

/// An uploaded file exactly as received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewImage<'a> {
    pub filename: &'a str,
    pub mime: &'a str,
    pub bytes: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: AiTaskId,
    pub kind: Kind,
    pub status: Status,
    /// The model asked for.
    pub model: String,
    /// The model the server says answered.
    pub answered_model: Option<String>,
    pub prompt: String,
    pub raw_output: Option<String>,
    pub rejected: Vec<Rejected>,
    pub error: Option<String>,
    pub staff_user_id: Option<StaffUserId>,
    pub recipe_id: Option<RecipeId>,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

/// An image without its bytes; `sort_order` fetches them with [`image`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub sort_order: i32,
    pub filename: String,
    pub mime: String,
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredImage {
    pub sort_order: i32,
    pub filename: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskImages {
    pub task: Task,
    pub images: Vec<ImageInfo>,
}

fn timestamp(micros: Option<i64>) -> Result<Option<Timestamp>, Error> {
    micros
        .map(from_micros)
        .transpose()
        .map_err(|e| Error::Corrupt(e.to_string()))
}

/// A pending task with its images, numbered from 0 in the order given.
///
/// # Errors
/// [`Error::Db`], also when a value breaks a table check.
pub async fn create(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    task: &NewTask<'_>,
    images: &[NewImage<'_>],
) -> Result<AiTaskId, Error> {
    let mut tx = conn.begin().await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO ai_task (kind, model, prompt, staff_user_id, created_at)
        VALUES ($1, $2, $3, $4, timestamptz 'epoch' + $5::bigint * interval '1 microsecond')
        RETURNING id",
        task.kind.as_str(),
        task.model,
        task.prompt,
        task.staff_user_id.map(StaffUserId::get),
        to_micros(clock.now()),
    )
    .fetch_one(&mut *tx)
    .await?;
    for (sort_order, image) in (0_i32..).zip(images) {
        sqlx::query!(
            "INSERT INTO ai_task_image (ai_task_id, sort_order, filename, mime, bytes)
            VALUES ($1, $2, $3, $4, $5)",
            id,
            sort_order,
            image.filename,
            image.mime,
            image.bytes,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(AiTaskId::new(id))
}

async fn status(conn: &mut PgConnection, id: AiTaskId) -> Result<Status, Error> {
    let status = sqlx::query_scalar!("SELECT status FROM ai_task WHERE id = $1", id.get())
        .fetch_optional(conn)
        .await?
        .ok_or(Error::NotFound)?;
    Status::parse(&status)
}

/// Moves a pending task to running. Only one caller wins.
///
/// # Errors
/// [`Error::Status`] unless the task is pending, [`Error::NotFound`] or [`Error::Db`].
pub async fn claim(conn: &mut PgConnection, clock: &dyn Clock, id: AiTaskId) -> Result<(), Error> {
    let claimed = sqlx::query!(
        "UPDATE ai_task
        SET status = 'running',
            started_at = timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        WHERE id = $1 AND status = 'pending'",
        id.get(),
        to_micros(clock.now()),
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if claimed == 1 {
        Ok(())
    } else {
        Err(Error::Status(status(conn, id).await?))
    }
}

/// Hands a pending task whose model is still `from` to the reader `to`, such as from a
/// chat app to a model; the wait for an answer starts again. Its photos stay as they are.
///
/// # Errors
/// [`Error::Status`] with the task's status when it is not pending or its model is no
/// longer `from`, [`Error::NotFound`] or [`Error::Db`].
pub async fn switch_model(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: AiTaskId,
    from: &str,
    to: &str,
) -> Result<(), Error> {
    let switched = sqlx::query!(
        "UPDATE ai_task
        SET model = $3,
            started_at = timestamptz 'epoch' + $4::bigint * interval '1 microsecond'
        WHERE id = $1 AND status = 'pending' AND model = $2",
        id.get(),
        from,
        to,
        to_micros(clock.now()),
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if switched == 1 {
        Ok(())
    } else {
        Err(Error::Status(status(conn, id).await?))
    }
}

fn split(rejected: &[Rejected]) -> (Vec<String>, Vec<String>) {
    rejected
        .iter()
        .map(|r| (r.raw.clone(), r.reason.clone()))
        .unzip()
}

/// Stores the accepted output, the outputs rejected before it and the model that answered,
/// and marks a running task done.
///
/// # Errors
/// [`Error::Status`] unless the task is running, [`Error::NotFound`] or [`Error::Db`].
pub async fn finish(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: AiTaskId,
    answered_model: &str,
    raw_output: &str,
    rejected: &[Rejected],
) -> Result<(), Error> {
    let (outputs, reasons) = split(rejected);
    let finished = sqlx::query!(
        "UPDATE ai_task
        SET status = 'done', answered_model = $2, raw_output = $3,
            rejected_outputs = $4, rejected_reasons = $5,
            finished_at = timestamptz 'epoch' + $6::bigint * interval '1 microsecond'
        WHERE id = $1 AND status = 'running'",
        id.get(),
        answered_model,
        raw_output,
        &outputs,
        &reasons,
        to_micros(clock.now()),
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if finished == 1 {
        Ok(())
    } else {
        Err(Error::Status(status(conn, id).await?))
    }
}

/// Stores an answer pasted from a chat app and marks a pending or running task that waits
/// for that app ([`PastedSource::model`], such as `claude-app (pasted)`) done. `raw` is the
/// whole paste as received.
///
/// # Errors
/// [`Error::TooLarge`] past [`MAX_PASTE_BYTES`]; [`Error::Status`] when the task already
/// finished or was handed to another reader, [`Error::NotFound`] or [`Error::Db`].
pub async fn finish_pasted(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: AiTaskId,
    source: PastedSource,
    raw: &str,
) -> Result<(), Error> {
    if raw.len() > MAX_PASTE_BYTES {
        return Err(Error::TooLarge);
    }
    let finished = sqlx::query!(
        "UPDATE ai_task
        SET status = 'done', answered_model = $2, raw_output = $3,
            started_at = coalesce(started_at,
                timestamptz 'epoch' + $4::bigint * interval '1 microsecond'),
            finished_at = timestamptz 'epoch' + $4::bigint * interval '1 microsecond'
        WHERE id = $1 AND status IN ('pending', 'running') AND model = $2",
        id.get(),
        source.model(),
        raw,
        to_micros(clock.now()),
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if finished == 1 {
        Ok(())
    } else {
        Err(Error::Status(status(conn, id).await?))
    }
}

/// Marks a pending or running task failed, with the outputs that were rejected.
///
/// # Errors
/// [`Error::Status`] when the task already finished, [`Error::NotFound`] or [`Error::Db`].
pub async fn fail(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: AiTaskId,
    error: &str,
    rejected: &[Rejected],
) -> Result<(), Error> {
    let (outputs, reasons) = split(rejected);
    let failed = sqlx::query!(
        "UPDATE ai_task
        SET status = 'failed', error = $2, rejected_outputs = $3, rejected_reasons = $4,
            finished_at = timestamptz 'epoch' + $5::bigint * interval '1 microsecond'
        WHERE id = $1 AND status IN ('pending', 'running')",
        id.get(),
        error,
        &outputs,
        &reasons,
        to_micros(clock.now()),
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if failed == 1 {
        Ok(())
    } else {
        Err(Error::Status(status(conn, id).await?))
    }
}

/// Links a done task to the recipe made from it. A task makes one recipe: once linked, it
/// stays linked until that recipe is deleted.
///
/// # Errors
/// [`Error::Linked`] when the task already made a recipe, [`Error::Status`] unless the
/// task is done, [`Error::NotFound`] or [`Error::Db`].
pub async fn set_recipe(
    conn: &mut PgConnection,
    id: AiTaskId,
    recipe_id: RecipeId,
) -> Result<(), Error> {
    let linked = sqlx::query!(
        "UPDATE ai_task SET recipe_id = $2
        WHERE id = $1 AND status = 'done' AND recipe_id IS NULL",
        id.get(),
        recipe_id.get(),
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if linked == 1 {
        return Ok(());
    }
    let task = get(conn, id).await?;
    match task.recipe_id {
        Some(made) if task.status == Status::Done => Err(Error::Linked(made)),
        _ => Err(Error::Status(task.status)),
    }
}

/// Links a done task to another recipe made from it, such as the starter or filling of a
/// recipe with sections. The main recipe stays [`set_recipe`]'s. Linking twice, or
/// the main recipe, changes nothing.
///
/// # Errors
/// [`Error::Status`] unless the task is done, [`Error::NotFound`] or [`Error::Db`].
pub async fn add_recipe(
    conn: &mut PgConnection,
    id: AiTaskId,
    recipe_id: RecipeId,
) -> Result<(), Error> {
    let task = get(conn, id).await?;
    if task.status != Status::Done {
        return Err(Error::Status(task.status));
    }
    if task.recipe_id == Some(recipe_id) {
        return Ok(());
    }
    sqlx::query!(
        "INSERT INTO ai_task_recipe (ai_task_id, recipe_id) VALUES ($1, $2)
        ON CONFLICT DO NOTHING",
        id.get(),
        recipe_id.get(),
    )
    .execute(conn)
    .await?;
    Ok(())
}

struct TaskRow {
    id: i64,
    kind: String,
    status: String,
    model: String,
    answered_model: Option<String>,
    prompt: String,
    raw_output: Option<String>,
    rejected_outputs: Vec<String>,
    rejected_reasons: Vec<String>,
    error: Option<String>,
    staff_user_id: Option<i64>,
    recipe_id: Option<i64>,
    created_at: Option<i64>,
    started_at: Option<i64>,
    finished_at: Option<i64>,
}

impl TaskRow {
    fn into_task(self) -> Result<Task, Error> {
        Ok(Task {
            id: AiTaskId::new(self.id),
            kind: Kind::parse(&self.kind)?,
            status: Status::parse(&self.status)?,
            model: self.model,
            answered_model: self.answered_model,
            prompt: self.prompt,
            raw_output: self.raw_output,
            rejected: self
                .rejected_outputs
                .into_iter()
                .zip(self.rejected_reasons)
                .map(|(raw, reason)| Rejected { raw, reason })
                .collect(),
            error: self.error,
            staff_user_id: self.staff_user_id.map(StaffUserId::new),
            recipe_id: self.recipe_id.map(RecipeId::new),
            created_at: timestamp(self.created_at)?
                .ok_or_else(|| Error::Corrupt("task without created_at".to_owned()))?,
            started_at: timestamp(self.started_at)?,
            finished_at: timestamp(self.finished_at)?,
        })
    }
}

/// # Errors
/// [`Error::NotFound`] or [`Error::Db`].
pub async fn get(conn: &mut PgConnection, id: AiTaskId) -> Result<Task, Error> {
    sqlx::query_as!(
        TaskRow,
        r#"SELECT id, kind, status, model, answered_model, prompt, raw_output, rejected_outputs,
            rejected_reasons, error, staff_user_id, recipe_id,
            (extract(epoch FROM created_at) * 1000000)::bigint AS created_at,
            (extract(epoch FROM started_at) * 1000000)::bigint AS started_at,
            (extract(epoch FROM finished_at) * 1000000)::bigint AS finished_at
        FROM ai_task WHERE id = $1"#,
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .into_task()
}

/// The images of a task with their bytes, in order.
///
/// # Errors
/// [`Error::Db`].
pub async fn images(conn: &mut PgConnection, id: AiTaskId) -> Result<Vec<StoredImage>, Error> {
    Ok(sqlx::query_as!(
        StoredImage,
        "SELECT sort_order, filename, mime, bytes FROM ai_task_image
        WHERE ai_task_id = $1 ORDER BY sort_order",
        id.get(),
    )
    .fetch_all(conn)
    .await?)
}

/// # Errors
/// [`Error::NotFound`] or [`Error::Db`].
pub async fn image(
    conn: &mut PgConnection,
    id: AiTaskId,
    sort_order: i32,
) -> Result<StoredImage, Error> {
    sqlx::query_as!(
        StoredImage,
        "SELECT sort_order, filename, mime, bytes FROM ai_task_image
        WHERE ai_task_id = $1 AND sort_order = $2",
        id.get(),
        sort_order,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)
}

/// The images of a task without their bytes, in order.
///
/// # Errors
/// [`Error::Db`].
pub async fn image_infos(conn: &mut PgConnection, id: AiTaskId) -> Result<Vec<ImageInfo>, Error> {
    Ok(sqlx::query_as!(
        ImageInfo,
        r#"SELECT sort_order, filename, mime, octet_length(bytes)::bigint AS "size!"
        FROM ai_task_image WHERE ai_task_id = $1 ORDER BY sort_order"#,
        id.get(),
    )
    .fetch_all(conn)
    .await?)
}

/// The imports a recipe was made from, as main recipe or from a section, oldest first,
/// with their images but not the bytes.
///
/// # Errors
/// [`Error::Db`].
pub async fn for_recipe(
    conn: &mut PgConnection,
    recipe_id: RecipeId,
) -> Result<Vec<TaskImages>, Error> {
    let rows = sqlx::query_as!(
        TaskRow,
        r#"SELECT id, kind, status, model, answered_model, prompt, raw_output, rejected_outputs,
            rejected_reasons, error, staff_user_id, recipe_id,
            (extract(epoch FROM created_at) * 1000000)::bigint AS created_at,
            (extract(epoch FROM started_at) * 1000000)::bigint AS started_at,
            (extract(epoch FROM finished_at) * 1000000)::bigint AS finished_at
        FROM ai_task t
        WHERE recipe_id = $1
            OR EXISTS (SELECT 1 FROM ai_task_recipe r WHERE r.ai_task_id = t.id AND r.recipe_id = $1)
        ORDER BY created_at, id"#,
        recipe_id.get(),
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut tasks = Vec::with_capacity(rows.len());
    for row in rows {
        let task = row.into_task()?;
        let images = image_infos(conn, task.id).await?;
        tasks.push(TaskImages { task, images });
    }
    Ok(tasks)
}
