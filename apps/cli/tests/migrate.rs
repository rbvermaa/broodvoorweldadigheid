#![forbid(unsafe_code)]

use std::process::ExitCode;

use cli::{Command, ServerRoleArgs, backup, execute};
use sqlx::PgPool;

fn admin_url() -> String {
    std::env::var("DATABASE_URL").expect(
        "DATABASE_URL must point at a Postgres superuser connection; `nix flake check` starts one",
    )
}

#[sqlx::test(migrations = false)]
async fn migrate_applies_every_migration_and_is_repeatable(pool: PgPool) {
    let database = pool
        .connect_options()
        .get_database()
        .expect("test database name")
        .to_owned();
    let database_url = backup::with_database(&admin_url(), &database).expect("url");

    for _ in 0..2 {
        let code = execute(
            Command::Migrate {
                database_url: database_url.clone(),
                server: no_server_role(),
            },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .expect("migrate");
        assert_eq!(code, ExitCode::SUCCESS);
    }

    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(&pool)
        .await
        .expect("migrations table");
    assert_eq!(
        applied,
        i64::try_from(db::MIGRATOR.iter().count()).expect("count")
    );
    sqlx::query("SELECT count(*) FROM http_session")
        .execute(&pool)
        .await
        .expect("session table exists");
}

#[tokio::test]
async fn migrate_fails_when_the_database_is_unreachable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let result = execute(
        Command::Migrate {
            database_url: format!("postgres://postgres@127.0.0.1:{port}/postgres"),
            server: no_server_role(),
        },
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await;
    assert!(matches!(result, Err(cli::Error::Db(_))), "{result:?}");
}

fn no_server_role() -> ServerRoleArgs {
    ServerRoleArgs {
        role: "bvw_server_absent".into(),
        password_file: None,
    }
}

struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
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

#[sqlx::test(migrations = false)]
async fn migrate_sets_up_the_server_role_and_its_rights_every_time(pool: PgPool) {
    let database = pool
        .connect_options()
        .get_database()
        .expect("test database name")
        .to_owned();
    let database_url = backup::with_database(&admin_url(), &database).expect("url");
    let role = format!("bvw_server_migrate_{}", std::process::id());
    let password = TempFile(std::env::temp_dir().join(format!("{role}-password")));
    std::fs::write(&password.0, "0123abcd\n").expect("password file");

    for _ in 0..2 {
        let code = execute(
            Command::Migrate {
                database_url: database_url.clone(),
                server: ServerRoleArgs {
                    role: role.clone(),
                    password_file: Some(password.0.clone()),
                },
            },
            jiff::Timestamp::UNIX_EPOCH,
        )
        .await
        .expect("migrate");
        assert_eq!(code, ExitCode::SUCCESS);
    }

    let (login, superuser): (bool, bool) =
        sqlx::query_as("SELECT rolcanlogin, rolsuper FROM pg_roles WHERE rolname = $1")
            .bind(&role)
            .fetch_one(&pool)
            .await
            .expect("the role exists");
    assert!(login && !superuser);
    assert_eq!(
        db::server_role::unusable(&pool, &role)
            .await
            .expect("check"),
        Vec::new()
    );
    let apalis: bool =
        sqlx::query_scalar("SELECT has_table_privilege($1, 'apalis.jobs', 'INSERT')")
            .bind(&role)
            .fetch_one(&pool)
            .await
            .expect("apalis tables exist");
    assert!(apalis);
    drop_role(&pool, &role).await;
}

#[sqlx::test(migrations = false)]
async fn migrate_stops_when_the_password_file_is_missing(pool: PgPool) {
    let database = pool
        .connect_options()
        .get_database()
        .expect("test database name")
        .to_owned();
    let result = execute(
        Command::Migrate {
            database_url: backup::with_database(&admin_url(), &database).expect("url"),
            server: ServerRoleArgs {
                role: "bvw_server_never".into(),
                password_file: Some("/does/not/exist".into()),
            },
        },
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await;
    let error = result.expect_err("no password file").to_string();
    assert!(error.contains("/does/not/exist"), "{error}");
}
