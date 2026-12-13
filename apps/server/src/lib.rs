#![forbid(unsafe_code)]

pub mod account;
#[cfg(feature = "ai")]
pub mod ai_reader;
pub mod alerts;
pub mod assets;
pub mod background;
pub mod backoffice;
pub mod bot_trap;
pub mod clock;
pub mod components;
pub mod config;
pub mod csrf;
pub mod customer_session;
pub mod donation;
pub mod gallery;
pub mod healthcheck;
#[cfg(test)]
mod icon_set;
pub mod icons;
pub mod pages;
pub mod payment_provider;
pub mod privacy;
pub mod public_donations;
pub mod rate_limit;
pub mod security;
pub mod session;
pub mod shop;
pub mod site;
pub mod staff;
pub mod staff_email;
pub mod staff_passkey;
pub mod staff_session;
pub mod state;
#[cfg(test)]
mod tokens;
pub mod votes;

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router, middleware};
use serde::Serialize;
use tokio::net::TcpListener;

pub use crate::state::AppState;

#[derive(Serialize)]
struct Health {
    status: &'static str,
    db: &'static str,
}

/// Ten login requests at once per client, then one more every six seconds: the sign-in
/// page, asking for and using an email link, and signing in with a passkey.
const LOGIN_BURST: u32 = 10;
const LOGIN_PERIOD: Duration = Duration::from_secs(6);

pub fn router(state: AppState) -> Router {
    let site = site::routes(&state);
    let mut routes = Router::new()
        .route("/", get(pages::home))
        .merge(shop::routes())
        .merge(site)
        .merge(alerts::routes(&state))
        .merge(votes::routes(&state))
        .merge(account::routes())
        .merge(donation::routes())
        .merge(privacy::routes())
        .merge(public_donations::routes())
        .route("/staff/logout", post(staff::logout))
        .merge(backoffice::routes())
        .merge(staff_passkey::routes());
    if state.config.dev_staff_login {
        routes = routes.route(staff::DEV_LOGIN_PATH, post(staff::dev_login));
    }
    if state.config.gallery {
        routes = routes.route("/gallery", get(gallery::page).post(gallery::save));
    }
    let previews = rate_limit::apply(
        sessioned(shop::preview_routes(), &state),
        &state,
        shop::PREVIEW_PERIOD,
        shop::PREVIEW_BURST,
    );
    let checkout = rate_limit::apply(
        sessioned(shop::checkout_routes(), &state),
        &state,
        shop::CHECKOUT_PERIOD,
        shop::CHECKOUT_BURST,
    );
    let login = rate_limit::apply(
        sessioned(account::login_routes(), &state),
        &state,
        account::LOGIN_PERIOD,
        account::LOGIN_BURST,
    );
    let staff_login = rate_limit::apply(
        sessioned(
            Router::new()
                .route(
                    staff::LOGIN_PATH,
                    get(staff::login).post(staff_email::request_link),
                )
                .route(staff_passkey::SIGN_IN_PATH, post(staff_passkey::sign_in))
                .route(
                    &format!("{}/{{token}}", staff_email::LINK_PATH),
                    get(staff_email::link_page).post(staff_email::use_link),
                ),
            &state,
        ),
        &state,
        LOGIN_PERIOD,
        LOGIN_BURST,
    );
    // Its own budget: the sign-in page asks for options on every view, which would
    // otherwise halve what `staff_login` leaves for the page itself.
    let passkey_options = rate_limit::apply(
        sessioned(
            Router::new().route(
                staff_passkey::SIGN_IN_OPTIONS_PATH,
                post(staff_passkey::sign_in_options),
            ),
            &state,
        ),
        &state,
        LOGIN_PERIOD,
        LOGIN_BURST,
    );
    shell(
        routes,
        Some(
            checkout
                .merge(previews)
                .merge(login)
                .merge(staff_login)
                .merge(passkey_options),
        ),
        rate_limit::apply(
            shop::webhook_routes(),
            &state,
            shop::WEBHOOK_PERIOD,
            shop::WEBHOOK_BURST,
        )
        .merge(shop::photo_routes()),
        state.clone(),
    )
    .merge(
        guarded(alerts::one_click_routes(), &state)
            .layer(middleware::map_response(security::headers))
            .with_state(state),
    )
}

/// CSRF checks inside a session layer.
fn sessioned(routes: Router<AppState>, state: &AppState) -> Router<AppState> {
    routes
        .layer(middleware::from_fn(pages::header_session))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            pages::footer_links,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), csrf::verify))
        .layer(session::layer(state.pool.clone(), &state.config))
}

/// Wraps `routes` with what every page needs: the Dutch 404 and 405 pages, CSRF checks,
/// sessions, security headers, the time limit and the per-client rate limit, and adds
/// `/health` and the static assets. Those two stay outside the session layer, which saves
/// the session on every request it sees.
pub fn with_shell(routes: Router<AppState>, state: AppState) -> Router {
    shell(routes, None, Router::new(), state)
}

/// `limited` comes with its own session, CSRF and rate-limit layers, the rate limit
/// outermost (ADR 0007). `open` gets neither session nor CSRF check.
fn shell(
    routes: Router<AppState>,
    limited: Option<Router<AppState>>,
    open: Router<AppState>,
    state: AppState,
) -> Router {
    let mut sessioned = sessioned(
        routes
            .fallback(pages::not_found)
            .method_not_allowed_fallback(pages::method_not_allowed),
        &state,
    );
    if let Some(limited) = limited {
        sessioned = sessioned.merge(limited);
    }
    let guarded = guarded(
        Router::new()
            .route("/.well-known/security.txt", get(security::security_txt))
            .route("/static/{*name}", get(assets::serve))
            .merge(open)
            .merge(sessioned),
        &state,
    );
    Router::new()
        .route("/health", get(health))
        .merge(guarded)
        .layer(middleware::map_response(security::headers))
        .layer(middleware::from_fn(pages::request_path))
        .with_state(state)
}

/// The longest a shop request may take. Checkout is the slowest: it waits for Mollie, up
/// to two tries of 15 seconds.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The same for the back office, where a phone uploads recipe photos and PDFs are made.
const STAFF_REQUEST_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Every client may send 240 requests at once, then 10 more per second. A customer on the
/// order page polls every 3 seconds and loads a few pages a minute, so a household or a
/// phone carrier's shared address with a dozen customers stays far below it.
const CLIENT_BURST: u32 = 240;
const CLIENT_PERIOD: Duration = Duration::from_millis(100);

// Mollie calls the webhook from a few addresses; only its own limit may slow them down.
const _: () = assert!(
    CLIENT_BURST >= shop::WEBHOOK_BURST
        && CLIENT_PERIOD.as_nanos() <= shop::WEBHOOK_PERIOD.as_nanos()
);

async fn within_time(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let limit = time_limit(path);
    if pages::is_staff_path(path) {
        // A new task does not inherit the task-locals that `pages::request_path` set outside.
        let answer = pages::request_path(request, next);
        return answer_within(&state, limit, finished(&state, answer)).await;
    }
    answer_within(&state, limit, next.run(request)).await
}

/// Runs `answer` as its own task, so it finishes also when nobody waits for it any more.
/// Back-office work such as a sick-day cancel sends refunds one by one after its commit
/// and must not stop halfway.
async fn finished(
    state: &AppState,
    answer: impl Future<Output = Response> + Send + 'static,
) -> Response {
    match tokio::spawn(answer).await {
        Ok(response) => response,
        Err(err) => {
            tracing::error!(error = %err, "request task failed");
            pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

fn time_limit(path: &str) -> Duration {
    if pages::is_staff_path(path) {
        STAFF_REQUEST_TIMEOUT
    } else {
        REQUEST_TIMEOUT
    }
}

/// Past `limit` the handler is dropped, which gives back its database connection, and the
/// client gets the 503 page.
async fn answer_within(
    state: &AppState,
    limit: Duration,
    answer: impl Future<Output = Response>,
) -> Response {
    if let Ok(response) = tokio::time::timeout(limit, answer).await {
        return response;
    }
    tracing::warn!(?limit, "request took too long");
    pages::error(state, StatusCode::SERVICE_UNAVAILABLE)
}

/// The time limit and the per-client rate limit that every route but `/health` gets.
fn guarded<S>(routes: Router<S>, state: &AppState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    rate_limit::apply(
        routes.layer(middleware::from_fn_with_state(state.clone(), within_time)),
        state,
        CLIENT_PERIOD,
        CLIENT_BURST,
    )
}

const PING_TIMEOUT: Duration = Duration::from_secs(3);

async fn health(State(state): State<AppState>) -> (StatusCode, Json<Health>) {
    health_within(db::ping(&state.pool), PING_TIMEOUT).await
}

async fn health_within<E: std::fmt::Display>(
    ping: impl Future<Output = Result<(), E>>,
    timeout: Duration,
) -> (StatusCode, Json<Health>) {
    let result = match tokio::time::timeout(timeout, ping).await {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(_) => Err(format!("no answer within {timeout:?}")),
    };
    match result {
        Ok(()) => (
            StatusCode::OK,
            Json(Health {
                status: "ok",
                db: "ok",
            }),
        ),
        Err(error) => {
            tracing::warn!(%error, "database ping failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(Health {
                    status: "degraded",
                    db: "down",
                }),
            )
        }
    }
}

pub async fn serve(
    listener: TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let cleanup = tokio::spawn(session::delete_expired_forever(session::store(
        state.pool.clone(),
    )));
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    let served = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await;
    cleanup.abort();
    served
}

pub async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(%error, "cannot listen for ctrl-c");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(%error, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[tokio::test]
    async fn stalled_ping_counts_as_down() {
        let (status, Json(body)) = health_within(
            std::future::pending::<Result<(), String>>(),
            Duration::from_millis(50),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body.db, "down");
    }

    fn state() -> AppState {
        let config = config::Config::from_lookup(|key| {
            (key == "DATABASE_URL").then(|| "postgres://unused/db".to_owned())
        })
        .expect("config");
        let pool = db::connect_lazy("postgres://postgres@127.0.0.1:1/unused", PING_TIMEOUT)
            .expect("lazy pool");
        AppState::new(
            pool,
            i18n::Translator::dutch().expect("Dutch texts"),
            config,
        )
    }

    #[tokio::test]
    async fn a_request_that_takes_too_long_gets_the_503_page() {
        let state = state();
        let stalled = answer_within(
            &state,
            Duration::from_millis(50),
            std::future::pending::<Response>(),
        )
        .await;
        assert_eq!(stalled.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(stalled.into_body(), 1024 * 1024)
            .await
            .expect("body");
        let title = state.i18n.t("error-server-title", None).expect("text");
        assert!(String::from_utf8_lossy(&body).contains(&title));

        let in_time = answer_within(&state, Duration::from_secs(5), async {
            StatusCode::NO_CONTENT.into_response()
        })
        .await;
        assert_eq!(in_time.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn back_office_work_finishes_after_its_time_is_up() {
        let state = state();
        let (done, was_done) = tokio::sync::oneshot::channel();
        let work = finished(&state, async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            done.send(()).expect("someone still listens");
            StatusCode::NO_CONTENT.into_response()
        });
        let late = answer_within(&state, Duration::from_millis(20), work).await;
        assert_eq!(late.status(), StatusCode::SERVICE_UNAVAILABLE);
        was_done.await.expect("the work went on");

        let failed = finished(&state, async { panic!("handler bug") }).await;
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
    #[test]
    fn the_back_office_gets_more_time_than_the_shop() {
        for path in ["/", "/drops/3/bestellen", "/contact", "/staffing"] {
            assert_eq!(time_limit(path), REQUEST_TIMEOUT, "{path}");
        }
        for path in ["/staff", "/staff/recipes/import", "/staff/login"] {
            assert_eq!(time_limit(path), STAFF_REQUEST_TIMEOUT, "{path}");
        }
        assert!(REQUEST_TIMEOUT < STAFF_REQUEST_TIMEOUT);
    }
}
