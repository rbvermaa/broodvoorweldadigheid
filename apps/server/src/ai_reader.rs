//! Reads recipe photos with the configured model in the background (F20, ADR 0061). The
//! upload stores the task and its photos; [`start`] claims it and stores the answer or
//! the failure. A task outlives the server only in the database: a server that stops
//! while reading leaves it pending or running, and [`is_stale`] tells the page so.

use std::time::Duration;

use ai::tasks::{self, Status, Task};
use ai::{Client, Config, Image, RecipeExtract, Reply};
use domain::AiTaskId;
use jiff::Timestamp;

use crate::state::AppState;

/// Room on top of the two attempts the client may make before a task counts as lost.
const STALE_MARGIN: Duration = Duration::from_secs(60);

/// The configured model and its client.
#[derive(Debug, Clone)]
pub struct Reader {
    client: Client,
    config: Config,
}

impl Reader {
    /// # Errors
    /// When the client cannot be built from `config`.
    pub fn new(config: Config) -> Result<Self, ai::Error> {
        Ok(Self {
            client: Client::new(&config)?,
            config,
        })
    }

    /// The model asked for, as `ai_task.model` records it.
    pub fn model(&self) -> &str {
        &self.config.model
    }

    async fn read(&self, images: &[Image<'_>]) -> Result<Reply<RecipeExtract>, ai::Failure> {
        ai::recipe::extract(&self.client, images).await
    }

    /// How long a task may stay pending or running: two attempts and a margin.
    fn stale_after(&self) -> Duration {
        self.config.timeout * 2 + STALE_MARGIN
    }
}

/// Whether a pending or running task has waited longer than any reading can take: the
/// server stopped while it read.
pub fn is_stale(reader: Option<&Reader>, task: &Task, now: Timestamp) -> bool {
    if !matches!(task.status, Status::Pending | Status::Running) {
        return false;
    }
    let limit = reader.map_or(ai::DEFAULT_TIMEOUT * 2 + STALE_MARGIN, Reader::stale_after);
    let since = task.started_at.unwrap_or(task.created_at);
    let waited = now.duration_since(since);
    waited.is_positive() && waited.unsigned_abs() > limit
}

/// Reads the task's photos in a background task.
pub fn start(state: AppState, id: AiTaskId) {
    tokio::spawn(async move {
        if let Err(error) = run(&state, id).await {
            tracing::error!(%error, task = id.get(), "reading recipe photos failed");
        }
    });
}

async fn run(state: &AppState, id: AiTaskId) -> Result<(), tasks::Error> {
    let mut conn = state.pool.acquire().await?;
    match tasks::claim(&mut conn, state.clock.as_ref(), id).await {
        Ok(()) => {}
        Err(tasks::Error::Status(_)) => return Ok(()),
        Err(other) => return Err(other),
    }
    let Some(reader) = state.ai.clone() else {
        return tasks::fail(&mut conn, state.clock.as_ref(), id, "AI is not set up", &[]).await;
    };
    let stored = tasks::images(&mut conn, id).await?;
    drop(conn);
    let images: Vec<Image<'_>> = stored
        .iter()
        .map(|image| Image {
            mime: &image.mime,
            bytes: &image.bytes,
        })
        .collect();
    let read = reader.read(&images).await;
    let mut conn = state.pool.acquire().await?;
    match read {
        Ok(reply) => {
            tasks::finish(
                &mut conn,
                state.clock.as_ref(),
                id,
                &reply.model,
                &reply.raw,
                &reply.rejected,
            )
            .await
        }
        Err(failure) => {
            tasks::fail(
                &mut conn,
                state.clock.as_ref(),
                id,
                &failure.error.to_string(),
                &failure.rejected,
            )
            .await
        }
    }
}
