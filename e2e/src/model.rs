//! A fake OpenAI-compatible model server for recipe import (F20, ADR 0061), like the mock
//! Mollie: the server under test reads photos through it, so no photo leaves the test.
//! A flow sets what the next reading returns.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Router;
use axum::extract::State;
use axum::routing::post;
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// What the model answers. Point the server's `AI_BASE_URL` at `http://<addr>` and set
/// `AI_MODEL` to [`MODEL`].
#[derive(Clone, Default)]
pub struct FakeModel {
    reading: Arc<Mutex<Value>>,
}

pub const MODEL: &str = "fake-vl";

impl FakeModel {
    /// Serves the fake on `listener` until the process ends.
    ///
    /// # Errors
    /// When the listener has no local address.
    pub fn start(listener: TcpListener) -> io::Result<(Self, SocketAddr)> {
        let addr = listener.local_addr()?;
        let model = Self::default();
        let app = Router::new()
            .route("/v1/chat/completions", post(complete))
            .with_state(model.clone());
        tokio::spawn(async move {
            if let Err(err) = axum::serve(listener, app).await {
                eprintln!("fake model stopped: {err}");
            }
        });
        Ok((model, addr))
    }

    /// The recipe every following request reads, in the `ai::RecipeExtract` wire format.
    pub fn answer_with(&self, reading: Value) {
        *self.reading.lock().unwrap_or_else(PoisonError::into_inner) = reading;
    }
}

async fn complete(State(model): State<FakeModel>) -> axum::Json<Value> {
    let reading = model
        .reading
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .to_string();
    axum::Json(json!({
        "model": MODEL,
        "choices": [{"message": {"content": reading}, "finish_reason": "stop"}],
    }))
}
