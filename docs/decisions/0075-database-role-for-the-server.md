# 0075 A database role for the server

Status: accepted, 2026-12-09. Adds to ADR 0002, ADR 0011 and ADR 0050.

The server connected to Postgres as `postgres`, the superuser, like the migrate and backup
jobs. No SQL injection was found, but with that login any bug in the server would mean full
control of the database, including `COPY … PROGRAM`, which runs commands in the database
container. The server only needs to read and write rows.

| Choice | Why |
|---|---|
| Two logins. `postgres` stays the owner: it runs migrations, the apalis setup, backups and restores. The server logs in as `bvw_server`: `LOGIN`, no superuser, no `CREATEDB`, `CREATEROLE`, `REPLICATION` or `BYPASSRLS`, no memberships | A separate owner role below the superuser would need its own password, its own migration of ownership on existing databases and changes to backup and restore, for little gain: the jobs that use it run only on demand |
| `bvw_server` gets `USAGE` on the schemas `public` and `apalis`, `SELECT, INSERT, UPDATE, DELETE` on all their tables, `USAGE, SELECT` on their sequences, and only `SELECT` on both `_sqlx_migrations` ledgers. Temporary tables and `CREATE` on `public` are revoked from `PUBLIC` | Read from the server's queries: row locks (`FOR UPDATE`, `FOR SHARE`, `LOCK TABLE … SHARE ROW EXCLUSIVE`), `pg_advisory_xact_lock`, `SET LOCAL`, apalis' functions, trigger and `LISTEN/NOTIFY` all work with these rights. Nothing in the server needs temporary tables, DDL or `TRUNCATE` |
| `cli migrate` creates or repairs the role, sets its password and grants, on every run, after the migrations (`db::server_role::ensure` and `grant`). Grants are also given by `ALTER DEFAULT PRIVILEGES` for tables `postgres` creates later | A migration cannot hold the password, which is a secret. The migrate job runs before the server on every `make up`, so a new table gets its grants without anyone remembering; the default privileges also cover a table made by hand. Running every time also puts back a role someone widened: attributes, memberships (by every grantor), ownership and direct rights on the database, `public`, `apalis` and their tables and sequences are taken back first |
| The password reaches the database only as a bind parameter of `set_config`, read in a `DO` block. Errors in that block are raised again without the statement | `ALTER ROLE … PASSWORD '…'` as plain text could end up in the Postgres log when it fails. Bind parameters are logged only with `log_statement` or `log_min_duration_statement`, which the image does not set |
| The server calls `jobs::setup` as before, but it changes nothing when the ledger holds exactly the apalis migrations with their checksums; anything else runs apalis' own setup, which rejects a changed history. `cli migrate` runs the apalis setup as `postgres` first | apalis' setup creates a schema and extensions, which `bvw_server` may not do. Tests that start from an empty database still get the apalis tables |
| `secrets/server-db-password` and `secrets/server-database.env` (the server's `DATABASE_URL`) come from `cli dev-secrets`, like the owner's files. `make up`, `staff-*` and `restore-local` first run `cli dev-secrets --add-missing` from the `bvw-backup` image when `database.env` exists and `server-database.env` does not, and stop with "run make images first" when that image is older. The server's env file is optional in Compose, so `make backup` and `make down` load the project without the new files and keep working with the old images until `make images`. That mode writes only groups of files that are missing as a whole and never reads an existing file | An existing install gets the new secret on the next `make up` without a manual step and without the owner's password being read, changed or printed. The image already has the `cli`, so no toolchain is needed on the live host |
| `cli backup restore` and `restore-test` bring the apalis tables up to date and give the rights again after restoring, when the role exists | `pg_restore --no-privileges` restores no grants, and backups from before this change have none. A snapshot with older apalis tables would otherwise leave the server unable to upgrade them |

Consequences:

- `db::server_role::unusable` lists every schema, table, sequence or function outside the
  system schemas that the role cannot use. Tests fail when it is not empty after migrate,
  so a table in a new schema needs the schema added to `grant`.
- The server's own test (`apps/server/tests/server_role.rs`) and the e2e VM run the server as
  the role; `make smoke` checks that the running server's connections are `bvw_server`.
- `sqlx::test` still connects as the superuser of the test cluster; it has to create
  databases. Tests that need the role make one with a unique name and drop it.
- A backup run only by `postgres` could later move to a role with read rights only
  (`pg_read_all_data`); not done here.
- `make staff-*` run as `postgres` through the migrate service, as before.
- Rolling back the server to an image from before this change needs the owner login again: its
  apalis setup always runs DDL. `BVW_SERVER_DATABASE_ENV=database.env` together with the old
  `BVW_IMAGE_TAG` does that; without it the server starts but its background jobs stop.
- `bvw_server` keeps `CONNECT` on every database, also the `postgres_before_*` copies a restore
  keeps, where its old grants still apply.
- `cli migrate --server-role` (hidden) exists for tests; restores always grant to `bvw_server`.
