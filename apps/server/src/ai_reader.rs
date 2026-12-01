//! Reads recipe photos in the background (F20, ADR 0061). The upload stores the task and
//! its photos; [`start`] claims it, asks the chosen provider and stores the answer or the
//! failure. A task outlives the server only in the database: a server that stops while
//! reading leaves it pending or running, and [`is_stale`] tells the page so. A task for a
//! chat app waits for its pasted answer instead.

use std::time::Duration;

use ai::recipe::PastedSource;
use ai::tasks::{self, Status, Task};
use ai::{AiProvider, Choice, Image, Providers};
use domain::AiTaskId;
use jiff::Timestamp;

use crate::state::AppState;

/// Room on top of the two attempts a client may make before a task counts as lost.
const STALE_MARGIN: Duration = Duration::from_secs(60);

/// The chat apps an answer can be pasted from, in the order the page offers them.
pub const CHAT_APPS: [PastedSource; 2] = [PastedSource::ClaudeApp, PastedSource::GeminiApp];

/// The providers set up on this server.
#[derive(Debug, Clone)]
pub struct Reader {
    providers: Providers,
}

impl Reader {
    #[must_use]
    pub const fn new(providers: Providers) -> Self {
        Self { providers }
    }

    /// The providers the "Read with" choice offers.
    #[must_use]
    pub fn configured(&self) -> Vec<Choice> {
        self.providers.configured()
    }

    /// `preferred` when it is set up, else the first that is.
    #[must_use]
    pub fn pick(&self, preferred: AiProvider) -> Option<AiProvider> {
        self.providers.pick(preferred)
    }

    /// What `ai_task.model` records for `provider`, such as `local:qwen2.5-vl-7b`; `None`
    /// when it is not set up.
    ///
    /// # Errors
    /// When its client cannot be built.
    pub fn task_model(&self, provider: AiProvider) -> Result<Option<String>, ai::Error> {
        Ok(self
            .providers
            .provider(provider)?
            .map(|provider| provider.task_model()))
    }

    /// How long a task may stay pending or running: two attempts of the slowest provider
    /// and a margin.
    fn stale_after(&self) -> Duration {
        let p = &self.providers;
        let slowest = [
            p.local.as_ref().map(|c| c.timeout),
            p.local2.as_ref().map(|c| c.timeout),
            p.claude.as_ref().map(|c| c.timeout),
            p.gemini.as_ref().map(|c| c.timeout),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(ai::DEFAULT_TIMEOUT);
        slowest * 2 + STALE_MARGIN
    }
}

/// The chat app a task waits on for a pasted answer, from its recorded model.
#[must_use]
pub fn chat_app(task: &Task) -> Option<PastedSource> {
    CHAT_APPS
        .into_iter()
        .find(|source| source.model() == task.model)
}

/// The provider a task was read with, from its recorded model (`claude:…`).
#[must_use]
pub fn provider_of(task: &Task) -> Option<AiProvider> {
    let (slug, _) = task.model.split_once(':')?;
    AiProvider::from_slug(slug).ok()
}

/// Whether a pending or running task has waited longer than any reading can take: the
/// server stopped while it read. A task waiting for a pasted answer never is.
#[must_use]
pub fn is_stale(reader: Option<&Reader>, task: &Task, now: Timestamp) -> bool {
    if !matches!(task.status, Status::Pending | Status::Running) || chat_app(task).is_some() {
        return false;
    }
    let limit = reader.map_or(ai::DEFAULT_TIMEOUT * 2 + STALE_MARGIN, Reader::stale_after);
    let since = task.started_at.unwrap_or(task.created_at);
    let waited = now.duration_since(since);
    waited.is_positive() && waited.unsigned_abs() > limit
}

/// Reads the task's photos with `provider` in a background task.
pub fn start(state: AppState, id: AiTaskId, provider: AiProvider) {
    tokio::spawn(async move {
        if let Err(error) = run(&state, id, provider).await {
            tracing::error!(%error, task = id.get(), "reading recipe photos failed");
        }
    });
}

async fn run(state: &AppState, id: AiTaskId, provider: AiProvider) -> Result<(), tasks::Error> {
    let mut conn = state.pool.acquire().await?;
    match tasks::claim(&mut conn, state.clock.as_ref(), id).await {
        Ok(()) => {}
        Err(tasks::Error::Status(_)) => return Ok(()),
        Err(other) => return Err(other),
    }
    let client = state
        .ai
        .as_ref()
        .map(|reader| reader.providers.provider(provider));
    let client = match client {
        Some(Ok(Some(client))) => client,
        Some(Err(error)) => {
            let error = error.to_string();
            return tasks::fail(&mut conn, state.clock.as_ref(), id, &error, &[]).await;
        }
        Some(Ok(None)) | None => {
            let error = format!("{} is not set up", provider.slug());
            return tasks::fail(&mut conn, state.clock.as_ref(), id, &error, &[]).await;
        }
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
    let read = ai::recipe::extract(&client, &images).await;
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
