//! F20 (ADR 0061): ai_task and its images against the database.
#![forbid(unsafe_code)]

use std::time::Duration;

use ai::recipe::{self, PastedSource, RECIPE_PROMPT};
use ai::tasks::{self, Error, ImageInfo, Kind, NewImage, NewTask, Status};
use ai::{AiProvider, ApiKey, ClaudeConfig, Config, Image, Providers, Rejected};
use domain::{AiTaskId, Clock, RecipeId, StaffUserId};
use jiff::{SignedDuration, Timestamp};
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;

#[path = "support/mock.rs"]
mod mock;

use mock::{MockServer, Reply};

const NOW: &str = "2026-12-01T09:00:00Z";

fn clock() -> FakeClock {
    FakeClock::new(NOW.parse::<Timestamp>().unwrap())
}

async fn staff(conn: &mut PgConnection) -> StaffUserId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO staff_user (oidc_sub, name, role) VALUES ('baker-1', 'Bakker', 'baker')
        ON CONFLICT (oidc_sub) DO UPDATE SET name = excluded.name RETURNING id",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    StaffUserId::new(id)
}

async fn recipe(conn: &mut PgConnection, name: &str) -> RecipeId {
    let id: i64 =
        sqlx::query_scalar("INSERT INTO recipe (name, kind) VALUES ($1, 'dough') RETURNING id")
            .bind(name)
            .fetch_one(conn)
            .await
            .unwrap();
    RecipeId::new(id)
}

/// Every byte value, so nothing may be transcoded on the way.
fn all_bytes() -> Vec<u8> {
    (0..=255_u8).cycle().take(1000).collect()
}

fn rejected(raw: &str, reason: &str) -> Rejected {
    Rejected {
        raw: raw.to_owned(),
        reason: reason.to_owned(),
    }
}

const HEIC: &[u8] = b"\0\0\0\x18ftypheic fake";

async fn new_task(conn: &mut PgConnection, clock: &FakeClock) -> AiTaskId {
    task_for(conn, clock, "qwen-vl").await
}

async fn task_for(conn: &mut PgConnection, clock: &FakeClock, model: &str) -> AiTaskId {
    let staff = staff(conn).await;
    let bytes = all_bytes();
    tasks::create(
        conn,
        clock,
        &NewTask {
            kind: Kind::RecipeImport,
            model,
            prompt: "Read the recipe.",
            staff_user_id: Some(staff),
        },
        &[
            NewImage {
                filename: "IMG_0001.JPG",
                mime: "image/jpeg",
                bytes: &bytes,
            },
            NewImage {
                filename: "Schermafbeelding 2026-12-01 om 09.00.heic",
                mime: "image/heic",
                bytes: HEIC,
            },
        ],
    )
    .await
    .unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_new_task_is_pending_and_keeps_its_images_byte_for_byte(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = new_task(&mut conn, &clock).await;

    let task = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(task.id, id);
    assert_eq!(task.kind, Kind::RecipeImport);
    assert_eq!(task.status, Status::Pending);
    assert_eq!(task.model, "qwen-vl");
    assert_eq!(task.prompt, "Read the recipe.");
    assert!(task.staff_user_id.is_some());
    assert_eq!(task.recipe_id, None);
    assert_eq!(task.created_at, clock.now());
    assert_eq!((task.started_at, task.finished_at), (None, None));
    assert_eq!((task.raw_output, task.error), (None, None));

    let images = tasks::images(&mut conn, id).await.unwrap();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].sort_order, 0);
    assert_eq!(images[0].filename, "IMG_0001.JPG");
    assert_eq!(images[0].mime, "image/jpeg");
    assert_eq!(images[0].bytes, all_bytes());
    assert_eq!(
        images[1].filename,
        "Schermafbeelding 2026-12-01 om 09.00.heic"
    );
    assert_eq!(images[1].mime, "image/heic");
    assert_eq!(images[1].bytes, HEIC);
    assert_eq!(tasks::image(&mut conn, id, 1).await.unwrap(), images[1]);
    assert!(matches!(
        tasks::image(&mut conn, id, 2).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn claim_then_finish(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = new_task(&mut conn, &clock).await;

    clock.advance(SignedDuration::from_secs(1));
    tasks::claim(&mut conn, &clock, id).await.unwrap();
    assert!(matches!(
        tasks::claim(&mut conn, &clock, id).await,
        Err(Error::Status(Status::Running))
    ));
    let running = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(running.status, Status::Running);
    assert_eq!(running.started_at, Some(clock.now()));

    clock.advance(SignedDuration::from_secs(60));
    let rejected = [rejected("{\"name\":", "EOF while parsing")];
    tasks::finish(
        &mut conn,
        &clock,
        id,
        "qwen-vl-q4",
        "{\"name\":\"x\"}",
        &rejected,
    )
    .await
    .unwrap();
    let done = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(done.status, Status::Done);
    assert_eq!(done.model, "qwen-vl");
    assert_eq!(done.answered_model.as_deref(), Some("qwen-vl-q4"));
    assert_eq!(done.raw_output.as_deref(), Some("{\"name\":\"x\"}"));
    assert_eq!(done.rejected, rejected);
    assert_eq!(done.finished_at, Some(clock.now()));

    assert!(matches!(
        tasks::finish(&mut conn, &clock, id, "m", "again", &[]).await,
        Err(Error::Status(Status::Done))
    ));
    assert!(matches!(
        tasks::fail(&mut conn, &clock, id, "late", &[]).await,
        Err(Error::Status(Status::Done))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_pending_task_cannot_finish(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = new_task(&mut conn, &clock).await;

    assert!(matches!(
        tasks::finish(&mut conn, &clock, id, "m", "{}", &[]).await,
        Err(Error::Status(Status::Pending))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn fail_keeps_every_rejected_output_and_the_images(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = new_task(&mut conn, &clock).await;
    tasks::claim(&mut conn, &clock, id).await.unwrap();
    let rejected = [
        rejected("not json", "expected value"),
        rejected("[1, 2]", "invalid type"),
    ];

    tasks::fail(&mut conn, &clock, id, "invalid output", &rejected)
        .await
        .unwrap();

    let failed = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.error.as_deref(), Some("invalid output"));
    assert_eq!(failed.raw_output, None);
    assert_eq!(failed.rejected, rejected);
    assert_eq!(failed.finished_at, Some(clock.now()));
    assert_eq!(tasks::images(&mut conn, id).await.unwrap().len(), 2);
    assert!(matches!(
        tasks::claim(&mut conn, &clock, id).await,
        Err(Error::Status(Status::Failed))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_pending_task_can_fail_without_output(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = new_task(&mut conn, &clock).await;

    tasks::fail(&mut conn, &clock, id, "timeout", &[])
        .await
        .unwrap();

    let failed = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.raw_output, None);
    assert!(failed.rejected.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unknown_tasks_are_not_found(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let missing = AiTaskId::new(999);

    assert!(matches!(
        tasks::get(&mut conn, missing).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        tasks::claim(&mut conn, &clock, missing).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        tasks::set_recipe(&mut conn, missing, RecipeId::new(1)).await,
        Err(Error::NotFound)
    ));
    assert!(tasks::images(&mut conn, missing).await.unwrap().is_empty());
}

async fn done_task(conn: &mut PgConnection, clock: &FakeClock) -> AiTaskId {
    let id = new_task(conn, clock).await;
    tasks::claim(conn, clock, id).await.unwrap();
    tasks::finish(conn, clock, id, "qwen-vl", "{}", &[])
        .await
        .unwrap();
    id
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_recipe_lists_its_imports_and_they_outlive_it(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let pending = new_task(&mut conn, &clock).await;
    let done = done_task(&mut conn, &clock).await;
    let recipe = recipe(&mut conn, "Desembrood").await;

    assert!(matches!(
        tasks::set_recipe(&mut conn, pending, recipe).await,
        Err(Error::Status(Status::Pending))
    ));
    tasks::set_recipe(&mut conn, done, recipe).await.unwrap();
    let spelt = sqlx::query_scalar::<_, i64>(
        "INSERT INTO recipe (name, kind) VALUES ('Spelt', 'dough') RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert!(matches!(
        tasks::set_recipe(&mut conn, done, RecipeId::new(spelt)).await,
        Err(Error::Linked(made)) if made == recipe
    ));

    let imports = tasks::for_recipe(&mut conn, recipe).await.unwrap();
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0].task.id, done);
    assert_eq!(imports[0].task.recipe_id, Some(recipe));
    assert_eq!(
        imports[0].images,
        [
            ImageInfo {
                sort_order: 0,
                filename: "IMG_0001.JPG".to_owned(),
                mime: "image/jpeg".to_owned(),
                size: 1000,
            },
            ImageInfo {
                sort_order: 1,
                filename: "Schermafbeelding 2026-12-01 om 09.00.heic".to_owned(),
                mime: "image/heic".to_owned(),
                size: i64::try_from(HEIC.len()).unwrap(),
            },
        ]
    );

    sqlx::query("DELETE FROM recipe WHERE id = $1")
        .bind(recipe.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    let kept = tasks::get(&mut conn, done).await.unwrap();
    assert_eq!(kept.recipe_id, None);
    assert_eq!(tasks::images(&mut conn, done).await.unwrap().len(), 2);
    assert!(
        tasks::for_recipe(&mut conn, recipe)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_deleted_staff_user_leaves_the_task(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let id = new_task(&mut conn, &clock()).await;

    sqlx::query("DELETE FROM staff_user")
        .execute(&mut *conn)
        .await
        .unwrap();

    assert_eq!(tasks::get(&mut conn, id).await.unwrap().staff_user_id, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn images_cannot_be_changed_or_deleted_while_their_task_exists(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let id = new_task(&mut conn, &clock()).await;

    for statement in [
        "DELETE FROM ai_task_image WHERE ai_task_id = $1",
        "UPDATE ai_task_image SET bytes = '\\x00' WHERE ai_task_id = $1",
        "UPDATE ai_task_image SET filename = 'x' WHERE ai_task_id = $1",
    ] {
        let error = sqlx::query(statement)
            .bind(id.get())
            .execute(&mut *conn)
            .await
            .unwrap_err();
        let constraint = error.as_database_error().and_then(|e| e.constraint());
        assert_eq!(constraint, Some("ai_task_image_keep"), "{statement}");
    }
    assert_eq!(
        tasks::images(&mut conn, id).await.unwrap()[0].bytes,
        all_bytes()
    );

    sqlx::query("DELETE FROM ai_task WHERE id = $1")
        .bind(id.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(tasks::images(&mut conn, id).await.unwrap().is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_table_checks_hold(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let task = |model| NewTask {
        kind: Kind::RecipeImport,
        model,
        prompt: "p",
        staff_user_id: None,
    };
    let image = |mime, bytes| NewImage {
        filename: "a.png",
        mime,
        bytes,
    };

    assert!(
        tasks::create(&mut conn, &clock, &task(""), &[])
            .await
            .is_err()
    );
    assert!(
        tasks::create(&mut conn, &clock, &task("m"), &[image("image/png", b"")])
            .await
            .is_err()
    );
    assert!(
        tasks::create(&mut conn, &clock, &task("m"), &[image("", b"x")])
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_task")
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    assert_eq!(count, 0, "a failed create leaves nothing behind");

    let id = tasks::create(&mut conn, &clock, &task("m"), &[])
        .await
        .unwrap();
    for statement in [
        "UPDATE ai_task SET status = 'done', finished_at = now() WHERE id = $1",
        "UPDATE ai_task SET status = 'failed', finished_at = now() WHERE id = $1",
        "UPDATE ai_task SET status = 'running', finished_at = now() WHERE id = $1",
        "UPDATE ai_task SET status = 'done' WHERE id = $1",
        "UPDATE ai_task SET status = 'other' WHERE id = $1",
        "UPDATE ai_task SET rejected_outputs = '{x}' WHERE id = $1",
    ] {
        let result = sqlx::query(statement)
            .bind(id.get())
            .execute(&mut *conn)
            .await;
        assert!(result.is_err(), "{statement}");
    }
}

#[test]
fn the_store_has_no_way_to_change_or_delete_images() {
    let source = include_str!("../src/tasks.rs").to_lowercase();
    for sql in ["delete from", "update ai_task_image", "truncate"] {
        assert!(!source.contains(sql), "ai::tasks must not run {sql}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_pasted_answer_is_kept_whole_under_its_app(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = task_for(&mut conn, &clock, "claude-app (pasted)").await;
    let paste = "Here you go:\n```json\n{\"name\": \"Desembrood\"}\n```";

    clock.advance(SignedDuration::from_secs(60));
    tasks::finish_pasted(&mut conn, &clock, id, PastedSource::ClaudeApp, paste)
        .await
        .unwrap();

    let task = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(task.status, Status::Done);
    assert_eq!(task.model, "claude-app (pasted)");
    assert_eq!(task.answered_model.as_deref(), Some("claude-app (pasted)"));
    assert_eq!(task.raw_output.as_deref(), Some(paste));
    assert_eq!(task.started_at, Some(clock.now()));
    assert_eq!(task.finished_at, Some(clock.now()));
    assert!(matches!(
        tasks::finish_pasted(&mut conn, &clock, id, PastedSource::ClaudeApp, "x").await,
        Err(Error::Status(Status::Done))
    ));
    let huge = "x".repeat(ai::recipe::MAX_PASTE_BYTES + 1);
    let pending = task_for(&mut conn, &clock, "other (pasted)").await;
    assert!(matches!(
        tasks::finish_pasted(&mut conn, &clock, pending, PastedSource::Other, &huge).await,
        Err(Error::TooLarge)
    ));
    assert_eq!(
        tasks::get(&mut conn, pending).await.unwrap().status,
        Status::Pending
    );

    let running = task_for(&mut conn, &clock, "gemini-app (pasted)").await;
    tasks::claim(&mut conn, &clock, running).await.unwrap();
    clock.advance(SignedDuration::from_secs(5));
    tasks::finish_pasted(&mut conn, &clock, running, PastedSource::GeminiApp, "{}")
        .await
        .unwrap();
    let task = tasks::get(&mut conn, running).await.unwrap();
    assert_eq!(task.model, "gemini-app (pasted)");
    assert!(task.started_at < task.finished_at);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_paste_for_a_task_handed_to_another_reader_is_refused(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = task_for(&mut conn, &clock, "claude-app (pasted)").await;
    tasks::switch_model(
        &mut conn,
        &clock,
        id,
        "claude-app (pasted)",
        "local:qwen-vl",
    )
    .await
    .unwrap();
    assert!(matches!(
        tasks::finish_pasted(&mut conn, &clock, id, PastedSource::ClaudeApp, "{}").await,
        Err(Error::Status(Status::Pending))
    ));
    tasks::claim(&mut conn, &clock, id).await.unwrap();
    assert!(matches!(
        tasks::finish_pasted(&mut conn, &clock, id, PastedSource::ClaudeApp, "{}").await,
        Err(Error::Status(Status::Running))
    ));
    let task = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(task.model, "local:qwen-vl");
    assert_eq!(task.raw_output, None);

    let other = new_task(&mut conn, &clock).await;
    assert!(matches!(
        tasks::finish_pasted(&mut conn, &clock, other, PastedSource::GeminiApp, "{}").await,
        Err(Error::Status(Status::Pending))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_waiting_task_switches_reader_and_keeps_its_photos(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let id = new_task(&mut conn, &clock).await;
    let before = tasks::images(&mut conn, id).await.unwrap();

    clock.advance(SignedDuration::from_secs(600));
    tasks::switch_model(&mut conn, &clock, id, "qwen-vl", "claude-app (pasted)")
        .await
        .unwrap();
    let task = tasks::get(&mut conn, id).await.unwrap();
    assert_eq!(task.model, "claude-app (pasted)");
    assert_eq!(task.status, Status::Pending);
    assert_eq!(task.started_at, Some(clock.now()));
    assert!(matches!(
        tasks::switch_model(&mut conn, &clock, id, "qwen-vl", "local:x").await,
        Err(Error::Status(Status::Pending))
    ));
    assert_eq!(
        tasks::get(&mut conn, id).await.unwrap().model,
        "claude-app (pasted)",
        "only from the model it still has"
    );

    tasks::claim(&mut conn, &clock, id).await.unwrap();
    assert!(matches!(
        tasks::switch_model(&mut conn, &clock, id, "claude-app (pasted)", "local:x").await,
        Err(Error::Status(Status::Running))
    ));
    assert_eq!(tasks::images(&mut conn, id).await.unwrap(), before);
}

/// The key a fake server echoes back in its error never reaches `ai_task`.
#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_api_key_never_reaches_a_stored_error(pool: PgPool) {
    const KEY: &str = "sk-ant-secret-key-42";
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let echo = |status| Reply::new(status, format!("{{\"error\": \"invalid key {KEY}\"}}"));

    let claude_server = MockServer::start_at("/v1/messages", vec![echo(401)]).await;
    let hosted_server = MockServer::start(vec![echo(403)]).await;
    let providers = Providers {
        claude: Some(ClaudeConfig {
            base_url: claude_server.base_url().parse().unwrap(),
            model: "claude-opus-5-5".to_owned(),
            api_key: ApiKey::new(KEY).unwrap(),
            timeout: Duration::from_secs(5),
        }),
        local: Some(Config {
            base_url: hosted_server.base_url().parse().unwrap(),
            model: "glm-5.3-flash".to_owned(),
            timeout: Duration::from_secs(5),
            api_key: ApiKey::new(KEY),
            label: Some("Hetzner".to_owned()),
        }),
        ..Providers::default()
    };
    let image = Image {
        mime: "image/png",
        bytes: b"png",
    };
    for kind in [AiProvider::Claude, AiProvider::Local] {
        let provider = providers.provider(kind).unwrap().unwrap();
        let id = tasks::create(
            &mut conn,
            &clock,
            &NewTask {
                kind: Kind::RecipeImport,
                model: &provider.task_model(),
                prompt: RECIPE_PROMPT,
                staff_user_id: None,
            },
            &[],
        )
        .await
        .unwrap();
        tasks::claim(&mut conn, &clock, id).await.unwrap();

        let failure = recipe::extract(&provider, &[image]).await.unwrap_err();
        tasks::fail(
            &mut conn,
            &clock,
            id,
            &failure.to_string(),
            &failure.rejected,
        )
        .await
        .unwrap();

        let stored: String =
            sqlx::query_scalar("SELECT row_to_json(ai_task)::text FROM ai_task WHERE id = $1")
                .bind(id.get())
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert!(!stored.contains(KEY), "{stored}");
        assert!(stored.contains("[redacted]"), "{stored}");
    }
    assert_eq!(claude_server.requests()[0]["model"], "claude-opus-5-5");
    assert_eq!(claude_server.received()[0].headers["x-api-key"], KEY);
    assert_eq!(
        hosted_server.received()[0].headers["authorization"],
        format!("Bearer {KEY}")
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_section_recipes_of_an_import_list_it_too(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    let clock = clock();
    let pending = new_task(&mut conn, &clock).await;
    let done = done_task(&mut conn, &clock).await;
    let dough = recipe(&mut conn, "Kaneelbroodjes").await;
    let starter = recipe(&mut conn, "Kaneelbroodjes – Desem").await;

    assert!(matches!(
        tasks::add_recipe(&mut conn, pending, starter).await,
        Err(Error::Status(Status::Pending))
    ));
    tasks::set_recipe(&mut conn, done, dough).await.unwrap();
    tasks::add_recipe(&mut conn, done, starter).await.unwrap();
    tasks::add_recipe(&mut conn, done, starter).await.unwrap();
    tasks::add_recipe(&mut conn, done, dough).await.unwrap();

    for made in [dough, starter] {
        let imports = tasks::for_recipe(&mut conn, made).await.unwrap();
        assert_eq!(imports.len(), 1, "{made:?}");
        assert_eq!(imports[0].task.id, done);
        assert_eq!(imports[0].task.recipe_id, Some(dough));
        assert_eq!(imports[0].images.len(), 2);
    }

    sqlx::query("DELETE FROM recipe WHERE id = $1")
        .bind(starter.get())
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(tasks::for_recipe(&mut conn, dough).await.unwrap().len(), 1);
    assert_eq!(tasks::images(&mut conn, done).await.unwrap().len(), 2);
}
