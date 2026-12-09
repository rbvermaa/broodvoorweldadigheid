#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU32, Ordering};

use db::PgPool;
use db::server_role::{self, Problem};
use sqlx::postgres::PgPoolOptions;

fn unique_role() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "bvw_server_test_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

async fn connect_as(pool: &PgPool, role: &str) -> PgPool {
    let options = (*pool.connect_options()).clone().username(role);
    PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .expect("connect as the server role")
}

async fn set_up(pool: &PgPool) -> String {
    let role = unique_role();
    server_role::ensure(pool, &role, "not-a-real-password")
        .await
        .expect("ensure");
    assert!(server_role::grant(pool, &role).await.expect("grant"));
    role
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

async fn refused(server: &PgPool, sql: &'static str) {
    let error = sqlx::query(sql)
        .execute(server)
        .await
        .expect_err(sql)
        .to_string();
    assert!(
        error.contains("permission denied") || error.contains("must be"),
        "{sql}: {error}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_server_role_has_no_rights_beyond_rows(pool: PgPool) {
    let role = set_up(&pool).await;
    let server = connect_as(&pool, &role).await;

    let (superuser, createdb, createrole, replication, bypassrls): (bool, bool, bool, bool, bool) =
        sqlx::query_as(
            "SELECT rolsuper, rolcreatedb, rolcreaterole, rolreplication, rolbypassrls
            FROM pg_roles WHERE rolname = current_user",
        )
        .fetch_one(&server)
        .await
        .expect("attributes");
    assert!(!(superuser || createdb || createrole || replication || bypassrls));

    refused(&server, "CREATE TABLE intruder (id integer)").await;
    refused(&server, "CREATE TEMP TABLE intruder (id integer)").await;
    refused(&server, "CREATE SCHEMA intruder").await;
    refused(&server, "ALTER TABLE company ADD COLUMN intruder integer").await;
    refused(&server, "DROP TABLE faq_entry").await;
    refused(&server, "TRUNCATE email_outbox").await;
    refused(&server, "COPY (SELECT 1) TO PROGRAM 'true'").await;
    refused(&server, "COPY company FROM PROGRAM 'true'").await;
    refused(&server, "SELECT rolpassword FROM pg_authid").await;
    refused(&server, "SELECT pg_read_file('PG_VERSION')").await;
    refused(&server, "DELETE FROM _sqlx_migrations").await;
    refused(&server, "CREATE ROLE intruder").await;
    refused(&server, "CREATE DATABASE intruder").await;

    drop(server);
    drop_role(&pool, &role).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_server_role_can_do_the_servers_work(pool: PgPool) {
    let role = set_up(&pool).await;
    let server = connect_as(&pool, &role).await;

    let mut tx = server.begin().await.expect("begin");
    sqlx::query("SELECT pg_advisory_xact_lock(42)")
        .execute(&mut *tx)
        .await
        .expect("advisory lock");
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
        .execute(&mut *tx)
        .await
        .expect("set local");
    sqlx::query("LOCK TABLE faq_entry IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .expect("lock table");
    sqlx::query("SELECT id FROM company FOR SHARE")
        .execute(&mut *tx)
        .await
        .expect("row lock");
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO faq_entry (question, answer_md, position) VALUES ('V?', 'A.', 99) RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await
    .expect("insert with a sequence");
    sqlx::query("UPDATE faq_entry SET answer_md = 'B.' WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .expect("update");
    sqlx::query("SELECT id FROM faq_entry WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *tx)
        .await
        .expect("for update");
    sqlx::query("DELETE FROM faq_entry WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .expect("delete");
    sqlx::query("SELECT count(*) FROM _sqlx_migrations")
        .execute(&mut *tx)
        .await
        .expect("read the migrations");
    tx.rollback().await.expect("rollback");
    sqlx::raw_sql("LISTEN bvw_test; NOTIFY bvw_test")
        .execute(&server)
        .await
        .expect("listen and notify");

    assert_eq!(
        server_role::unusable(&pool, &role).await.expect("check"),
        Vec::<Problem>::new()
    );

    drop(server);
    drop_role(&pool, &role).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_table_added_later_by_the_migrating_role_is_usable(pool: PgPool) {
    let role = set_up(&pool).await;
    sqlx::query("CREATE TABLE added_later (id bigint GENERATED ALWAYS AS IDENTITY, note text)")
        .execute(&pool)
        .await
        .expect("create");
    assert_eq!(
        server_role::unusable(&pool, &role).await.expect("check"),
        Vec::<Problem>::new()
    );
    let server = connect_as(&pool, &role).await;
    sqlx::query("INSERT INTO added_later (note) VALUES ('x')")
        .execute(&server)
        .await
        .expect("insert");
    drop(server);
    drop_role(&pool, &role).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn unusable_names_a_table_without_grants(pool: PgPool) {
    let role = set_up(&pool).await;
    sqlx::raw_sql("CREATE SCHEMA elsewhere; CREATE TABLE elsewhere.hidden (id integer)")
        .execute(&pool)
        .await
        .expect("create");
    assert_eq!(
        server_role::unusable(&pool, &role).await.expect("check"),
        vec![
            Problem::Schema("elsewhere".into()),
            Problem::Table("elsewhere.hidden".into())
        ]
    );
    assert!(server_role::grant(&pool, &role).await.expect("grant"));
    sqlx::query("DROP SCHEMA elsewhere CASCADE")
        .execute(&pool)
        .await
        .expect("drop");
    drop_role(&pool, &role).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn ensure_repairs_a_role_that_was_given_too_much(pool: PgPool) {
    let role = set_up(&pool).await;
    let mut conn = pool.acquire().await.expect("connection");
    sqlx::query("SELECT set_config('bvw.role', $1, false)")
        .bind(&role)
        .execute(&mut *conn)
        .await
        .expect("name");
    sqlx::query(
        "DO $$ BEGIN
            EXECUTE format('ALTER ROLE %I CREATEDB CREATEROLE', current_setting('bvw.role'));
            EXECUTE format('GRANT pg_read_server_files TO %I', current_setting('bvw.role'));
            EXECUTE format('CREATE ROLE %I', current_setting('bvw.role') || '_grantor');
            EXECUTE format('GRANT pg_signal_backend TO %I WITH ADMIN OPTION',
                current_setting('bvw.role') || '_grantor');
            EXECUTE format('GRANT pg_signal_backend TO %I GRANTED BY %I',
                current_setting('bvw.role'), current_setting('bvw.role') || '_grantor');
            EXECUTE format('GRANT CREATE ON SCHEMA public TO %I', current_setting('bvw.role'));
            EXECUTE format('GRANT TRUNCATE ON faq_entry TO %I', current_setting('bvw.role'));
            EXECUTE format('GRANT CREATE, TEMPORARY ON DATABASE %I TO %I',
                current_database(), current_setting('bvw.role'));
            EXECUTE format('CREATE TABLE widened_by_hand (id int)');
            EXECUTE format('ALTER TABLE widened_by_hand OWNER TO %I', current_setting('bvw.role'));
        END $$",
    )
    .execute(&mut *conn)
    .await
    .expect("widen");
    drop(conn);
    for _ in 0..2 {
        server_role::ensure(&pool, &role, "another-password")
            .await
            .expect("ensure");
        assert!(server_role::grant(&pool, &role).await.expect("grant"));
    }
    let (createdb, createrole, memberships): (bool, bool, i64) = sqlx::query_as(
        "SELECT rolcreatedb, rolcreaterole,
            (SELECT count(*) FROM pg_auth_members m WHERE m.member = r.oid)
        FROM pg_roles r WHERE rolname = $1",
    )
    .bind(&role)
    .fetch_one(&pool)
    .await
    .expect("attributes");
    assert!(!createdb && !createrole);
    assert_eq!(memberships, 0);
    let (create, truncate, database, owner): (bool, bool, bool, String) = sqlx::query_as(
        "SELECT has_schema_privilege($1, 'public', 'CREATE'),
            has_table_privilege($1, 'faq_entry', 'TRUNCATE'),
            has_database_privilege($1, current_database(), 'CREATE, TEMPORARY'),
            pg_get_userbyid(relowner) FROM pg_class WHERE relname = 'widened_by_hand'",
    )
    .bind(&role)
    .fetch_one(&pool)
    .await
    .expect("rights");
    assert!(
        !create && !truncate && !database,
        "{create} {truncate} {database}"
    );
    assert_ne!(owner, role);
    drop_role(&pool, &role).await;
    drop_role(&pool, &format!("{role}_grantor")).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn grant_without_the_role_does_nothing(pool: PgPool) {
    assert!(
        !server_role::grant(&pool, &unique_role())
            .await
            .expect("grant")
    );
}

#[sqlx::test(migrations = false)]
async fn ensure_refuses_a_name_that_is_not_plain(pool: PgPool) {
    for name in ["", "Bvw", "bvw-server", "bvw server", "postgres", "pg_x"] {
        assert!(
            server_role::ensure(&pool, name, "pw").await.is_err(),
            "{name}"
        );
    }
}
