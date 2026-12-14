#![forbid(unsafe_code)]

pub mod backup;
pub mod dev_secrets;
pub mod entrypoint;
pub mod mail;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use sqlx::Connection;

#[derive(Debug, Parser)]
#[command(name = "cli", about = "Brood voor Weldadigheid maintenance tasks")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    #[command(subcommand, about = "Encrypted backups with rustic")]
    Backup(BackupCommand),
    #[command(about = "Write random secrets for deploy/compose.yaml into DIR; never overwrites")]
    DevSecrets {
        dir: PathBuf,
        #[arg(
            long,
            help = "only add the files of a group that is missing as a whole, such as the server's \
                    login in a directory from before it existed; never reads an existing file"
        )]
        add_missing: bool,
    },
    #[command(
        subcommand,
        about = "Container entrypoints: first-start setup, then exec the service"
    )]
    Entrypoint(entrypoint::Service),
    #[command(subcommand, about = "Email through the SMTP relay")]
    Mail(MailCommand),
    #[command(
        about = "Apply the database migrations, set up the server's login and its rights, then exit"
    )]
    Migrate {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        #[command(flatten)]
        server: ServerRoleArgs,
    },
    #[command(subcommand, about = "Staff who may log in to the back office (F13)")]
    Staff(StaffCommand),
}

/// The login the server uses (ADR 0075). Without a password file an existing role still gets
/// its rights on every table.
#[derive(Debug, Args)]
pub struct ServerRoleArgs {
    /// Tests only: restores always grant to `db::server_role::NAME`.
    #[arg(long = "server-role", hide = true, default_value = db::server_role::NAME)]
    pub role: String,
    #[arg(
        long = "server-password-file",
        env = "SERVER_DB_PASSWORD_FILE",
        help = "creates the role if needed and sets this password"
    )]
    pub password_file: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum MailCommand {
    #[command(
        about = "Send one short test email through the relay in SMTP_* and MAIL_FROM, the \
                 settings the server uses"
    )]
    Test(mail::TestArgs),
}

#[derive(Debug, Subcommand)]
pub enum StaffCommand {
    #[command(
        about = "Let a person into the back office with a role. They sign in with an email link \
                 to --email, then add a passkey"
    )]
    Add {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long, env = "STAFF_NAME", value_parser = trimmed)]
        name: String,
        #[arg(long, env = "STAFF_EMAIL", help = "where sign-in links go")]
        email: String,
        #[arg(long, env = "STAFF_ROLE", help = "owner, baker or counter")]
        role: auth::Role,
    },
    #[command(about = "List the staff: id, role, active, name and email")]
    List {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
    },
    #[command(
        about = "Remove all passkeys of a staff member, for a lost or stolen device; they sign in \
                 with an email link and add a new passkey. The owners get an email"
    )]
    PasskeyReset {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long, env = "STAFF_ID")]
        id: i64,
    },
    #[command(about = "Set the address that sign-in links go to; empty clears it")]
    SetEmail {
        #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
        database_url: String,
        #[arg(long, env = "STAFF_ID")]
        id: i64,
        #[arg(long, env = "STAFF_EMAIL")]
        email: String,
    },
}

fn trimmed(raw: &str) -> Result<String, String> {
    let value = raw.trim();
    if value.is_empty() {
        Err("must not be empty".to_string())
    } else {
        Ok(value.to_string())
    }
}

#[derive(Debug, Subcommand)]
pub enum BackupCommand {
    #[command(about = "Back up the database (and uploads) to every repository")]
    Run(RunArgs),
    #[command(about = "Restore the latest backup into a scratch database and verify it")]
    RestoreTest(RestoreTestArgs),
    #[command(about = "List the backup runs in a repository, newest first")]
    List(RepoArgs),
    #[command(about = "Forget the runs the --keep-* policy drops, then remove their data")]
    Prune(PruneArgs),
    #[command(
        about = "Replace the database with a backup run; stop the server first (make restore-local)"
    )]
    Restore(RestoreArgs),
}

#[derive(Debug, Args)]
pub struct RepoArgs {
    #[arg(long)]
    pub repo: String,
    #[arg(long)]
    pub password_file: PathBuf,
}

#[derive(Debug, Args)]
pub struct PruneArgs {
    #[command(flatten)]
    pub repo: RepoArgs,
    #[arg(
        long,
        default_value_t = 0,
        help = "newest run of each of the last N hours"
    )]
    pub keep_hourly: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "newest run of each of the last N days"
    )]
    pub keep_daily: usize,
    #[arg(
        long,
        default_value_t = 0,
        help = "newest run of each of the last N ISO weeks"
    )]
    pub keep_weekly: usize,
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    #[command(flatten)]
    pub repo: RepoArgs,
    #[arg(
        long,
        env = "DATABASE_URL",
        hide_env_values = true,
        help = "the database to replace; the login must be allowed to drop and create databases"
    )]
    pub database_url: String,
    #[arg(
        long,
        default_value = "latest",
        help = "run id from `backup list`, or latest"
    )]
    pub run: String,
    #[arg(
        long,
        help = "required: the current database is replaced (kept as <name>_before_<n>)"
    )]
    pub yes_overwrite: bool,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[arg(
        long = "repo",
        required = true,
        help = "rustic repository; repeat for off-site copies"
    )]
    pub repos: Vec<String>,
    #[arg(long)]
    pub password_file: PathBuf,
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    pub database_url: String,
    #[arg(long)]
    pub uploads: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct RestoreTestArgs {
    #[arg(long = "repo", required = true)]
    pub repos: Vec<String>,
    #[arg(long)]
    pub password_file: PathBuf,
    #[arg(
        long,
        env = "DATABASE_URL",
        hide_env_values = true,
        help = "connection with the right to create and drop databases"
    )]
    pub database_url: String,
    #[arg(
        long,
        default_value = "26h",
        help = "fail if the newest backup is older"
    )]
    pub max_age: jiff::SignedDuration,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Backup(#[from] backup::Error),
    #[error(transparent)]
    DevSecrets(#[from] dev_secrets::Error),
    #[error(transparent)]
    Db(#[from] db::Error),
    #[error(transparent)]
    Staff(#[from] auth::staff::Error),
    #[error("staff add needs a non-empty --email; without it the person cannot sign in")]
    NoWayToSignIn,
    #[error("{0:?} is not an email address")]
    BadEmail(String),
    #[error("there is no staff member with id {0}")]
    NoSuchStaff(i64),
    #[error(transparent)]
    Passkey(#[from] auth::passkey::Error),
    #[error(transparent)]
    Mail(#[from] mail::Error),
    #[error(transparent)]
    Notice(#[from] notify::staff::NoticeError),
    #[error(transparent)]
    I18n(#[from] i18n::I18nError),
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Jobs(#[from] jobs::Error),
    #[error("cannot read the password of the server role from {path}: {source}")]
    PasswordFile {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub async fn execute(command: Command, now: jiff::Timestamp) -> Result<ExitCode, Error> {
    match command {
        Command::Entrypoint(service) => return Ok(entrypoint::run(service)),
        Command::Migrate {
            database_url,
            server,
        } => {
            let password = server
                .password_file
                .as_deref()
                .map(read_password)
                .transpose()?;
            let pool = db::connect(&database_url).await?;
            let result = migrate(&pool, &server.role, password.as_deref()).await;
            pool.close().await;
            match result? {
                true => println!("migrations applied; role {} has its rights", server.role),
                false => println!("migrations applied; there is no role {}", server.role),
            }
        }
        Command::Staff(command) => execute_staff(command, now).await?,
        Command::Mail(MailCommand::Test(args)) => println!("{}", mail::test(&args, now).await?),
        Command::DevSecrets { dir, add_missing } => {
            let written = if add_missing {
                dev_secrets::add_missing(&dir, dev_secrets::random_password)?
            } else {
                dev_secrets::write(&dir, dev_secrets::random_password)?
            };
            for path in written {
                println!("wrote {}", path.display());
            }
        }
        Command::Backup(command) => execute_backup(command, now).await?,
    }
    Ok(ExitCode::SUCCESS)
}

/// Migrations, the apalis tables, then the server's login: created or reset when there is a
/// password, and given its rights on every table either way. `false` when the role does not exist.
pub async fn migrate(pool: &db::PgPool, role: &str, password: Option<&str>) -> Result<bool, Error> {
    db::migrate(pool).await?;
    jobs::setup(pool).await?;
    if let Some(password) = password {
        db::server_role::ensure(pool, role, password).await?;
    }
    Ok(db::server_role::grant(pool, role).await?)
}

fn read_password(path: &std::path::Path) -> Result<String, Error> {
    std::fs::read_to_string(path)
        .map(|text| text.trim_end_matches(['\r', '\n']).to_string())
        .map_err(|source| Error::PasswordFile {
            path: path.to_path_buf(),
            source,
        })
}

fn checked_email(email: Option<&str>) -> Result<Option<String>, Error> {
    match non_blank(email) {
        Some(email) if !auth::staff_link::looks_like_email(&email) => Err(Error::BadEmail(email)),
        email => Ok(email),
    }
}

fn non_blank(email: Option<&str>) -> Option<String> {
    email
        .map(str::trim)
        .filter(|email| !email.is_empty())
        .map(str::to_string)
}

async fn execute_staff(command: StaffCommand, now: jiff::Timestamp) -> Result<(), Error> {
    match command {
        StaffCommand::Add {
            database_url,
            name,
            email,
            role,
        } => {
            let email = checked_email(Some(&email))?;
            if email.is_none() {
                return Err(Error::NoWayToSignIn);
            }
            let pool = db::connect(&database_url).await?;
            let added = auth::staff::add(
                &pool,
                &auth::NewStaff {
                    oidc_sub: auth::identity::random_sub(),
                    name,
                    email,
                    role,
                },
            )
            .await;
            pool.close().await;
            let added = added?;
            println!(
                "added {} as {} (id {})",
                added.name,
                added.role,
                added.id.get()
            );
        }
        StaffCommand::PasskeyReset { database_url, id } => {
            let pool = db::connect(&database_url).await?;
            let reset = reset_passkeys(&pool, domain::StaffUserId::new(id), now).await;
            pool.close().await;
            let removed = reset?.ok_or(Error::NoSuchStaff(id))?;
            println!(
                "removed {removed} passkeys of staff member {id}; they sign in with an email link now"
            );
        }
        StaffCommand::List { database_url } => {
            let pool = db::connect(&database_url).await?;
            let staff = auth::staff::list(&pool).await;
            pool.close().await;
            print!("{}", staff_table(&staff?));
        }
        StaffCommand::SetEmail {
            database_url,
            id,
            email,
        } => {
            let pool = db::connect(&database_url).await?;
            let email = checked_email(Some(&email))?;
            let set =
                auth::staff::set_email(&pool, domain::StaffUserId::new(id), email.as_deref()).await;
            pool.close().await;
            if !set? {
                return Err(Error::NoSuchStaff(id));
            }
            match email {
                Some(email) => println!("sign-in links for staff member {id} now go to {email}"),
                None => println!("staff member {id} has no email address now"),
            }
        }
    }
    Ok(())
}

struct At(jiff::Timestamp);

impl domain::Clock for At {
    fn now(&self) -> jiff::Timestamp {
        self.0
    }
}

/// Removes the passkeys and queues the owners' notice in one transaction; `None` when
/// there is no such staff member.
async fn reset_passkeys(
    pool: &db::PgPool,
    id: domain::StaffUserId,
    now: jiff::Timestamp,
) -> Result<Option<u64>, Error> {
    let Some(staff) = auth::staff::find(pool, id).await? else {
        return Ok(None);
    };
    let english = i18n::Translator::english()?;
    let mut tx = pool.begin().await?;
    let removed = auth::passkey::remove_all(&mut tx, id).await?;
    if removed > 0 {
        let owners = auth::passkey::owner_addresses(&mut tx).await?;
        notify::staff::queue_passkey_changed(
            &mut tx,
            &english,
            &At(now),
            &owners,
            &staff.name,
            "",
            notify::PasskeyChange::Reset,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Some(removed))
}

/// One line per staff member, tab-separated.
#[must_use]
pub fn staff_table(staff: &[auth::StaffUser]) -> String {
    let mut out = String::from("id\trole\tactive\tname\temail\n");
    for person in staff {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            person.id.get(),
            person.role,
            if person.active { "yes" } else { "no" },
            person.name,
            person.email.as_deref().unwrap_or("-"),
        ));
    }
    out
}

fn rustic_repo(args: &RepoArgs) -> backup::Repo<'_> {
    backup::Repo {
        location: &args.repo,
        password_file: &args.password_file,
    }
}

async fn execute_backup(command: BackupCommand, now: jiff::Timestamp) -> Result<(), Error> {
    let time_zone = domain::bakery_time_zone();
    match command {
        BackupCommand::List(args) => {
            let runs = backup::list(&rustic_repo(&args))?;
            if runs.is_empty() {
                println!("no backups in {}", args.repo);
            }
            for run in &runs {
                println!("{}", backup::retention::describe(run, &time_zone));
            }
        }
        BackupCommand::Prune(args) => {
            let policy = backup::Policy {
                hourly: args.keep_hourly,
                daily: args.keep_daily,
                weekly: args.keep_weekly,
            };
            let plan = backup::prune(&rustic_repo(&args.repo), policy, &time_zone, now)?;
            println!(
                "kept {} runs, forgot {} runs ({} snapshots) in {}",
                plan.keep.len(),
                plan.forget_runs.len(),
                plan.forget.len(),
                args.repo.repo
            );
        }
        BackupCommand::Restore(args) => {
            let run_id = backup::run_id(now)?;
            let restored = backup::restore(&backup::Restore {
                repo: &args.repo.repo,
                password_file: &args.repo.password_file,
                database_url: &args.database_url,
                run: Some(&args.run),
                scratch_database: &backup::scratch_database(&run_id),
                confirmed: args.yes_overwrite,
                now,
            })
            .await?;
            println!(
                "restored run {} into database {}: {} tables match the manifest, migrations applied\n\
                 the data from before is in database {}; drop it once you no longer need it",
                restored.run, restored.database, restored.tables, restored.previous
            );
        }
        BackupCommand::Run(args) => {
            let run_id = &backup::run_id(now)?;
            backup::run(&backup::BackupRun {
                repos: &args.repos,
                password_file: &args.password_file,
                database_url: &args.database_url,
                uploads: args.uploads.as_deref(),
                run_id,
            })
            .await?;
            let mut connection = sqlx::PgConnection::connect(&args.database_url).await?;
            if sqlx::query_scalar!(
                r#"SELECT EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass('company')
                   AND attname = 'last_backup_at' AND NOT attisdropped) AS "available!""#
            )
            .fetch_one(&mut connection)
            .await?
            {
                sqlx::query!("UPDATE company SET last_backup_at = GREATEST(last_backup_at, timestamptz 'epoch' + $1::bigint * interval '1 microsecond')", db::time::to_micros(now))
                    .execute(&mut connection).await?;
            }
            println!(
                "backup run-{run_id} stored in {} repositories",
                args.repos.len()
            );
        }
        BackupCommand::RestoreTest(args) => {
            let run_id = &backup::run_id(now)?;
            let scratch_database = backup::scratch_database(run_id);
            let mut failed = 0;
            for repo in &args.repos {
                let result = backup::restore_test(&backup::RestoreTest {
                    repo,
                    password_file: &args.password_file,
                    admin_url: &args.database_url,
                    scratch_database: &scratch_database,
                    max_age: args.max_age,
                    now,
                })
                .await;
                match result {
                    Ok(verified) => {
                        println!(
                            "restore test passed for {repo}: run {} ({:#} old), {} tables match the manifest, migrations applied",
                            verified.run, verified.age, verified.tables
                        );
                    }
                    Err(error) => {
                        failed += 1;
                        eprintln!("error: restore test failed for {repo}: {error}");
                    }
                }
            }
            if failed > 0 {
                return Err(backup::Error::RestoreTestsFailed {
                    failed,
                    total: args.repos.len(),
                }
                .into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_backup_run_with_several_repos() {
        let cli = Cli::try_parse_from([
            "cli",
            "backup",
            "run",
            "--repo",
            "/backup/local",
            "--repo",
            "opendal:sftp",
            "--password-file",
            "/run/secrets/rustic",
            "--database-url",
            "postgres://db/bakflow",
            "--uploads",
            "/data/uploads",
        ])
        .expect("valid arguments");
        let Command::Backup(BackupCommand::Run(args)) = cli.command else {
            panic!("expected backup run, got {cli:?}");
        };
        assert_eq!(args.repos, ["/backup/local", "opendal:sftp"]);
        assert_eq!(args.password_file, PathBuf::from("/run/secrets/rustic"));
        assert_eq!(args.database_url, "postgres://db/bakflow");
        assert_eq!(args.uploads, Some(PathBuf::from("/data/uploads")));
    }

    #[test]
    fn parses_restore_test() {
        let cli = Cli::try_parse_from([
            "cli",
            "backup",
            "restore-test",
            "--repo",
            "/backup/local",
            "--password-file",
            "/pw",
            "--database-url",
            "postgres://db/postgres",
        ])
        .expect("valid arguments");
        let Command::Backup(BackupCommand::RestoreTest(args)) = cli.command else {
            panic!("expected restore-test, got {cli:?}");
        };
        assert_eq!(args.repos, ["/backup/local"]);
        assert_eq!(args.max_age, jiff::SignedDuration::from_hours(26));
    }

    #[test]
    fn parses_restore_test_max_age() {
        let cli = Cli::try_parse_from([
            "cli",
            "backup",
            "restore-test",
            "--repo",
            "/backup/local",
            "--password-file",
            "/pw",
            "--database-url",
            "postgres://db/postgres",
            "--max-age",
            "2h 30m",
        ])
        .expect("valid arguments");
        let Command::Backup(BackupCommand::RestoreTest(args)) = cli.command else {
            panic!("expected restore-test, got {cli:?}");
        };
        assert_eq!(args.max_age, jiff::SignedDuration::from_mins(150));
    }

    #[test]
    fn migrate_takes_the_server_role_from_the_environment_names() {
        let cli = Cli::try_parse_from([
            "cli",
            "migrate",
            "--database-url=postgres://db/postgres",
            "--server-password-file=/run/secrets/server_db_password",
        ])
        .expect("valid arguments");
        let Command::Migrate { server, .. } = cli.command else {
            panic!("expected migrate, got {cli:?}");
        };
        assert_eq!(server.role, "bvw_server");
        assert_eq!(
            server.password_file,
            Some(PathBuf::from("/run/secrets/server_db_password"))
        );
    }

    #[test]
    fn parses_dev_secrets() {
        let cli =
            Cli::try_parse_from(["cli", "dev-secrets", "deploy/secrets"]).expect("valid arguments");
        let Command::DevSecrets { dir, add_missing } = cli.command else {
            panic!("expected dev-secrets, got {cli:?}");
        };
        assert_eq!(dir, PathBuf::from("deploy/secrets"));
        assert!(!add_missing);
        let cli = Cli::try_parse_from(["cli", "dev-secrets", "--add-missing", "/secrets"])
            .expect("valid arguments");
        assert!(matches!(
            cli.command,
            Command::DevSecrets {
                add_missing: true,
                ..
            }
        ));
    }

    #[test]
    fn parses_staff_add_with_a_role() {
        let cli = Cli::try_parse_from([
            "cli",
            "staff",
            "add",
            "--database-url",
            "postgres://db/bakflow",
            "--email",
            "bas@example.org",
            "--name",
            "Bas",
            "--role",
            "baker",
        ])
        .expect("valid arguments");
        let Command::Staff(StaffCommand::Add { role, email, .. }) = cli.command else {
            panic!("expected staff add, got {cli:?}");
        };
        assert_eq!(role, auth::Role::Baker);
        assert_eq!(email, "bas@example.org");

        let error = Cli::try_parse_from([
            "cli",
            "staff",
            "add",
            "--database-url",
            "postgres://db",
            "--name",
            "X",
            "--role",
            "admin",
        ])
        .expect_err("unknown role");
        assert!(
            error.to_string().contains("owner, baker or counter"),
            "{error}"
        );
        let error = Cli::try_parse_from([
            "cli",
            "staff",
            "add",
            "--database-url",
            "postgres://db",
            "--sub",
            "0d2f1f9e-1c2b-4e3a-9f00-123456789abc",
            "--name",
            "X",
            "--role",
            "baker",
        ])
        .expect_err("no --sub any more");
        assert!(error.to_string().contains("--sub"), "{error}");
    }

    #[test]
    fn staff_add_trims_the_name_and_refuses_a_blank_one() {
        let parse = |name: &str| {
            Cli::try_parse_from([
                "cli",
                "staff",
                "add",
                "--database-url",
                "postgres://db",
                "--email",
                "bas@example.org",
                "--name",
                name,
                "--role",
                "baker",
            ])
        };
        let error = parse("   ").expect_err("blank");
        assert!(error.to_string().contains("must not be empty"), "{error}");
        let cli = parse(" Bas van 't Hof ").expect("valid");
        let Command::Staff(StaffCommand::Add { name, .. }) = cli.command else {
            panic!("expected staff add");
        };
        assert_eq!(name, "Bas van 't Hof");
    }

    #[test]
    fn backup_run_requires_a_repo() {
        let error = Cli::try_parse_from([
            "cli",
            "backup",
            "run",
            "--password-file",
            "/pw",
            "--database-url",
            "postgres://db/bakflow",
        ])
        .expect_err("missing --repo");
        assert!(error.to_string().contains("--repo"), "{error}");
    }

    #[test]
    fn parses_backup_run() {
        let cli = Cli::try_parse_from([
            "cli",
            "backup",
            "run",
            "--repo=/backup/repo",
            "--password-file=/pw",
            "--database-url=postgres://db/postgres",
        ])
        .expect("valid arguments");
        let Command::Backup(BackupCommand::Run(args)) = cli.command else {
            panic!("expected backup run, got {cli:?}");
        };
        assert_eq!(args.repos, ["/backup/repo"]);
        assert_eq!(args.uploads, None);
    }

    #[test]
    fn parses_backup_prune_with_zero_as_the_default() {
        let cli = Cli::try_parse_from([
            "cli",
            "backup",
            "prune",
            "--repo=/backup/repo",
            "--password-file=/pw",
            "--keep-hourly=24",
            "--keep-weekly=8",
        ])
        .expect("valid arguments");
        let Command::Backup(BackupCommand::Prune(args)) = cli.command else {
            panic!("expected backup prune, got {cli:?}");
        };
        assert_eq!(args.repo.repo, "/backup/repo");
        assert_eq!(
            (args.keep_hourly, args.keep_daily, args.keep_weekly),
            (24, 0, 8)
        );
    }

    #[test]
    fn backup_restore_defaults_to_latest_and_no_confirmation() {
        let parse = |extra: &[&str]| {
            let mut args = vec![
                "cli",
                "backup",
                "restore",
                "--repo=/backup/repo",
                "--password-file=/pw",
                "--database-url=postgres://db/postgres",
            ];
            args.extend(extra);
            let cli = Cli::try_parse_from(args).expect("valid arguments");
            let Command::Backup(BackupCommand::Restore(args)) = cli.command else {
                panic!("expected backup restore, got {cli:?}");
            };
            args
        };
        let plain = parse(&[]);
        assert_eq!(plain.run, "latest");
        assert!(!plain.yes_overwrite);
        let confirmed = parse(&["--run=1795640400000000000", "--yes-overwrite"]);
        assert_eq!(confirmed.run, "1795640400000000000");
        assert!(confirmed.yes_overwrite);
    }

    #[tokio::test]
    async fn backup_restore_refuses_without_yes_overwrite_before_touching_anything() {
        let cli = Cli::try_parse_from([
            "cli",
            "backup",
            "restore",
            "--repo=/does/not/exist",
            "--password-file=/does/not/exist",
            "--database-url=postgres://nowhere.invalid/postgres",
        ])
        .expect("valid arguments");
        let error = execute(cli.command, jiff::Timestamp::UNIX_EPOCH)
            .await
            .expect_err("not confirmed");
        assert_eq!(
            error.to_string(),
            "restoring replaces the whole database with the backup; pass --yes-overwrite to go ahead"
        );
    }
}
