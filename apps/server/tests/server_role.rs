//! The server's work under the login it gets in the Compose stack (ADR 0075).
#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use db::server_role::{self, Problem};
use i18n::Translator;
use jobs::OrderEmails;
use notify::subscribers::Links;
use server::AppState;
use server::background::{Shutdown, run_jobs};
use server::config::Config;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use testkit::FakeClock;
use tower::ServiceExt;

const BOUND: Duration = Duration::from_secs(30);
const MINUTE: &str = "2026-10-28T12:00:00Z";

fn role() -> String {
    format!("bvw_server_test_{}", std::process::id())
}

/// What `cli migrate` does before the server starts.
async fn migrated_with_role(pool: &PgPool, role: &str) -> PgPool {
    jobs::setup(pool).await.expect("apalis tables");
    server_role::ensure(pool, role, "not-a-real-password")
        .await
        .expect("ensure");
    assert!(server_role::grant(pool, role).await.expect("grant"));
    let options = (*pool.connect_options()).clone().username(role);
    PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .expect("connect as the server role")
}

async fn drop_role(pool: &PgPool, role: &str) {
    let mut conn = pool.acquire().await.expect("connection");
    sqlx::query("SELECT set_config('bvw.drop_role', $1, false)")
        .bind(role)
        .execute(&mut *conn)
        .await
        .expect("name");
    sqlx::query(
        "DO $$ BEGIN
            EXECUTE format('DROP OWNED BY %I', current_setting('bvw.drop_role'));
            EXECUTE format('DROP ROLE %I', current_setting('bvw.drop_role'));
        END $$",
    )
    .execute(&mut *conn)
    .await
    .expect("drop role");
}

fn mail() -> jobs::Mail {
    let i18n = Arc::new(Translator::dutch().unwrap());
    jobs::Mail {
        sender: None,
        i18n: Arc::clone(&i18n),
        links: Links::new("https://shop.example.org"),
        orders: Arc::new(OrderEmails::new(i18n, "https://shop.example.org")),
        payments: Arc::new(testkit::FakePaymentProvider::new()),
    }
}

async fn status(app: &axum::Router, path: &str) -> StatusCode {
    let mut request = Request::get(path).body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo("192.0.2.7:4000".parse::<SocketAddr>().unwrap()));
    app.clone().oneshot(request).await.unwrap().status()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_server_runs_its_pages_and_jobs_as_the_server_role(pool: PgPool) {
    let role = role();
    let server = migrated_with_role(&pool, &role).await;
    assert_eq!(
        server_role::unusable(&pool, &role).await.expect("check"),
        Vec::<Problem>::new()
    );

    let config = Config::from_lookup(|key| {
        (key == "DATABASE_URL").then(|| "postgres://unused/db".to_string())
    })
    .expect("config");
    let app = server::router(
        AppState::new(server.clone(), Translator::dutch().unwrap(), config)
            .with_clock(Arc::new(FakeClock::new(MINUTE.parse().unwrap()))),
    );
    assert_eq!(status(&app, "/health").await, StatusCode::OK);
    assert_eq!(status(&app, "/drops").await, StatusCode::OK);

    jobs::work(&server, &FakeClock::new(MINUTE.parse().unwrap()), &mail())
        .await
        .expect("one tick of work as the server role");

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (shutdown, trigger) = Shutdown::on(async {
        stopped.await.ok();
    });
    tokio::spawn(trigger);
    let runner = tokio::spawn(run_jobs(
        server.clone(),
        Arc::new(FakeClock::new(MINUTE.parse().unwrap())),
        mail(),
        format!("role-test-{}", std::process::id()),
        shutdown,
    ));
    let key = jobs::scheduler::tick_key(MINUTE.parse().unwrap());
    let locked = async {
        loop {
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM apalis.jobs WHERE idempotency_key = $1")
                    .bind(&key)
                    .fetch_optional(&pool)
                    .await
                    .unwrap();
            if matches!(status.as_deref(), Some("Running" | "Done")) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(BOUND, locked)
        .await
        .expect("the server role queues the tick and locks it for its worker");
    stop.send(()).unwrap();
    tokio::time::timeout(BOUND, runner)
        .await
        .expect("stops at shutdown")
        .unwrap();

    server.close().await;
    drop_role(&pool, &role).await;
}
