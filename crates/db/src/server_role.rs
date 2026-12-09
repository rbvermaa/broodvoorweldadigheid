//! The login the web server uses (ADR 0075): rows in the application's tables, nothing else.

use sqlx::PgPool;

use crate::Error;

pub const NAME: &str = "bvw_server";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Schema(String),
    Table(String),
    Sequence(String),
    Function(String),
    /// A migration ledger the server could write.
    WritableLedger(String),
}

/// The name and password travel as bind parameters through `set_config`, never inside a
/// statement's text, so a failing statement's error and context cannot carry them. Settings
/// that log bind parameters (`log_statement`, `log_min_duration_statement`) would still show
/// them; the image sets neither.
async fn with_role<'c>(
    tx: &mut sqlx::Transaction<'c, sqlx::Postgres>,
    role: &str,
    password: &str,
) -> Result<(), Error> {
    sqlx::query(
        "SELECT set_config('bvw.server_role', $1, true), set_config('bvw.server_password', $2, true)",
    )
    .bind(role)
    .bind(password)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Creates the role, or puts an existing one back to a plain login with only this password
/// and no memberships. Refuses names that are not plain lower-case identifiers, the
/// reserved `pg_` names and the connected role itself.
pub async fn ensure(pool: &PgPool, role: &str, password: &str) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    with_role(&mut tx, role, password).await?;
    sqlx::query(
        r#"DO $$
        DECLARE
            server_role text := current_setting('bvw.server_role');
            granted text;
            grantor text;
        BEGIN
            IF server_role !~ '^[a-z_][a-z0-9_]{0,62}$' OR server_role LIKE 'pg\_%' OR server_role = current_user THEN
                RAISE EXCEPTION 'refusing % as the server role', quote_literal(server_role);
            END IF;
            IF current_setting('bvw.server_password') = '' THEN
                RAISE EXCEPTION 'the password of the server role is empty';
            END IF;
            IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = server_role) THEN
                BEGIN
                    EXECUTE format('CREATE ROLE %I', server_role);
                EXCEPTION WHEN duplicate_object THEN NULL;
                END;
            END IF;
            BEGIN
                EXECUTE format(
                    'ALTER ROLE %I WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION '
                    'NOBYPASSRLS NOINHERIT CONNECTION LIMIT -1 VALID UNTIL ''infinity'' PASSWORD %L',
                    server_role, current_setting('bvw.server_password'));
            EXCEPTION WHEN OTHERS THEN
                RAISE EXCEPTION 'cannot set the attributes and password of role %: %', server_role, SQLERRM;
            END;
            FOR granted, grantor IN
                SELECT g.rolname, b.rolname FROM pg_auth_members m
                JOIN pg_roles g ON g.oid = m.roleid
                JOIN pg_roles r ON r.oid = m.member
                JOIN pg_roles b ON b.oid = m.grantor
                WHERE r.rolname = server_role
            LOOP
                EXECUTE format('REVOKE %I FROM %I GRANTED BY %I', granted, server_role, grantor);
            END LOOP;
            IF EXISTS (SELECT FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.member
                       WHERE r.rolname = server_role) THEN
                RAISE EXCEPTION 'role % still belongs to another role', server_role;
            END IF;
            EXECUTE format('ALTER ROLE %I RESET ALL', server_role);
        END $$"#,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Takes back whatever else the role was given in this database (ownership, rights on the
/// database, its schemas, tables and sequences), then gives it the rights on rows in `public`
/// and `apalis`, also on tables the connected (migrating) role creates later, and read-only
/// access to the migration ledgers. Takes temporary tables and `CREATE` on `public` away from everyone but superusers. Run it after
/// every migration and restore; `false` when the role does not exist.
pub async fn grant(pool: &PgPool, role: &str) -> Result<bool, Error> {
    let mut tx = pool.begin().await?;
    with_role(&mut tx, role, "").await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_roles WHERE rolname = $1)")
            .bind(role)
            .fetch_one(&mut *tx)
            .await?;
    if !exists {
        return Ok(false);
    }
    sqlx::query(
        r#"DO $$
        DECLARE
            server_role text := current_setting('bvw.server_role');
            schema_name text;
            ledger regclass;
        BEGIN
            EXECUTE format('REVOKE TEMPORARY ON DATABASE %I FROM PUBLIC', current_database());
            REVOKE CREATE ON SCHEMA public FROM PUBLIC;
            EXECUTE format('REASSIGN OWNED BY %I TO %I', server_role, current_user);
            EXECUTE format('REVOKE ALL ON DATABASE %I FROM %I', current_database(), server_role);
            FOR schema_name IN
                SELECT nspname FROM pg_namespace WHERE nspname = ANY (ARRAY['public', 'apalis'])
            LOOP
                EXECUTE format('REVOKE ALL ON SCHEMA %I FROM %I', schema_name, server_role);
                EXECUTE format('REVOKE ALL ON ALL TABLES IN SCHEMA %I FROM %I', schema_name, server_role);
                EXECUTE format('REVOKE ALL ON ALL SEQUENCES IN SCHEMA %I FROM %I', schema_name, server_role);
                EXECUTE format(
                    'ALTER DEFAULT PRIVILEGES IN SCHEMA %I REVOKE ALL ON TABLES FROM %I',
                    schema_name, server_role);
                EXECUTE format(
                    'ALTER DEFAULT PRIVILEGES IN SCHEMA %I REVOKE ALL ON SEQUENCES FROM %I',
                    schema_name, server_role);
                EXECUTE format('GRANT USAGE ON SCHEMA %I TO %I', schema_name, server_role);
                EXECUTE format(
                    'GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA %I TO %I',
                    schema_name, server_role);
                EXECUTE format('GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA %I TO %I', schema_name, server_role);
                EXECUTE format(
                    'ALTER DEFAULT PRIVILEGES IN SCHEMA %I GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO %I',
                    schema_name, server_role);
                EXECUTE format(
                    'ALTER DEFAULT PRIVILEGES IN SCHEMA %I GRANT USAGE, SELECT ON SEQUENCES TO %I',
                    schema_name, server_role);
            END LOOP;
            FOR ledger IN
                SELECT to_regclass(name)
                FROM unnest(ARRAY['public._sqlx_migrations', 'apalis._sqlx_migrations']) AS name
                WHERE to_regclass(name) IS NOT NULL
            LOOP
                EXECUTE format('REVOKE ALL ON %s FROM %I', ledger, server_role);
                EXECUTE format('GRANT SELECT ON %s TO %I', ledger, server_role);
            END LOOP;
        END $$"#,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Everything in a non-system schema that `role` cannot use as the server does: schemas
/// without `USAGE`, tables without all of SELECT, INSERT, UPDATE and DELETE, sequences
/// without `USAGE`, functions without `EXECUTE`, and migration ledgers it could write.
pub async fn unusable(pool: &PgPool, role: &str) -> Result<Vec<Problem>, Error> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        r#"WITH schemas AS (
            SELECT oid, nspname FROM pg_namespace
            WHERE nspname NOT IN ('pg_catalog', 'information_schema', 'pg_toast')
                AND nspname NOT LIKE 'pg\_temp\_%' AND nspname NOT LIKE 'pg\_toast\_temp\_%'
        )
        SELECT 'schema', nspname FROM schemas
        WHERE NOT has_schema_privilege($1, oid, 'USAGE')
        UNION ALL
        SELECT CASE WHEN c.relname = '_sqlx_migrations' THEN 'ledger' ELSE 'table' END,
            s.nspname || '.' || c.relname
        FROM pg_class c JOIN schemas s ON s.oid = c.relnamespace
        WHERE CASE WHEN c.relkind NOT IN ('r', 'p', 'v', 'm', 'f') THEN false
            WHEN c.relname = '_sqlx_migrations' THEN
                NOT has_table_privilege($1, c.oid, 'SELECT')
                OR has_table_privilege($1, c.oid, 'INSERT')
                OR has_table_privilege($1, c.oid, 'UPDATE')
                OR has_table_privilege($1, c.oid, 'DELETE')
                OR has_table_privilege($1, c.oid, 'TRUNCATE')
            ELSE
                NOT (has_table_privilege($1, c.oid, 'SELECT')
                    AND has_table_privilege($1, c.oid, 'INSERT')
                    AND has_table_privilege($1, c.oid, 'UPDATE')
                    AND has_table_privilege($1, c.oid, 'DELETE'))
            END
        UNION ALL
        SELECT 'sequence', s.nspname || '.' || c.relname
        FROM pg_class c JOIN schemas s ON s.oid = c.relnamespace
        WHERE CASE WHEN c.relkind = 'S' THEN NOT has_sequence_privilege($1, c.oid, 'USAGE') ELSE false END
        UNION ALL
        SELECT 'function', s.nspname || '.' || p.proname
        FROM pg_proc p JOIN schemas s ON s.oid = p.pronamespace
        WHERE NOT has_function_privilege($1, p.oid, 'EXECUTE')
        ORDER BY 1, 2"#,
    )
    .bind(role)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(kind, name)| match kind.as_str() {
            "schema" => Problem::Schema(name),
            "table" => Problem::Table(name),
            "sequence" => Problem::Sequence(name),
            "function" => Problem::Function(name),
            _ => Problem::WritableLedger(name),
        })
        .collect())
}
