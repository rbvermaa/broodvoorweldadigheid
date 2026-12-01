#![forbid(unsafe_code)]

use std::process::ExitCode;

use auth::Role;
use cli::{Command, Error, StaffCommand, backup, execute};
use sqlx::PgPool;

fn database_url(pool: &PgPool) -> String {
    let admin = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let database = pool
        .connect_options()
        .get_database()
        .expect("test database name")
        .to_owned();
    backup::with_database(&admin, &database).expect("url")
}

fn add(pool: &PgPool, email: &str, role: Role) -> Command {
    Command::Staff(StaffCommand::Add {
        database_url: database_url(pool),
        name: "Bakker Bas".to_string(),
        email: Some(email.to_string()),
        role,
    })
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_add_stores_the_person_with_the_role_and_a_random_sub(pool: PgPool) {
    let code = execute(
        add(&pool, " bas@example.org ", Role::Baker),
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await
    .expect("add");
    assert_eq!(code, ExitCode::SUCCESS);
    let staff = auth::staff::list(&pool).await.expect("list");
    assert_eq!(staff.len(), 1);
    assert_eq!(staff[0].role, Role::Baker);
    assert_eq!(staff[0].email.as_deref(), Some("bas@example.org"));
    assert!(auth::identity::canonical_uuid(&staff[0].oidc_sub).is_some());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn staff_add_needs_an_email(pool: PgPool) {
    for email in [None, Some(""), Some("  ")] {
        let command = Command::Staff(StaffCommand::Add {
            database_url: database_url(&pool),
            name: "Tineke".to_string(),
            email: email.map(str::to_string),
            role: Role::Counter,
        });
        let error = execute(command, jiff::Timestamp::UNIX_EPOCH)
            .await
            .expect_err("no way to sign in");
        assert!(matches!(error, Error::NoWayToSignIn), "{error}");
    }
    assert!(auth::staff::list(&pool).await.expect("list").is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn set_email_changes_where_links_go_and_refuses_an_unknown_id(pool: PgPool) {
    let code = execute(
        add(&pool, "eigenaar@example.org", Role::Owner),
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await
    .expect("add");
    assert_eq!(code, ExitCode::SUCCESS);
    let owner = auth::staff::list(&pool).await.expect("list")[0].clone();
    let set = |id: i64, email: &str| {
        Command::Staff(StaffCommand::SetEmail {
            database_url: database_url(&pool),
            id,
            email: email.to_string(),
        })
    };
    let code = execute(
        set(owner.id.get(), " baas@example.org "),
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await
    .expect("set");
    assert_eq!(code, ExitCode::SUCCESS);
    let after = auth::staff::find(&pool, owner.id)
        .await
        .expect("find")
        .expect("there");
    assert_eq!(after.email.as_deref(), Some("baas@example.org"));
    let code = execute(set(owner.id.get(), ""), jiff::Timestamp::UNIX_EPOCH)
        .await
        .expect("clear");
    assert_eq!(code, ExitCode::SUCCESS);
    let after = auth::staff::find(&pool, owner.id)
        .await
        .expect("find")
        .expect("there");
    assert_eq!(after.email, None);

    let error = execute(
        set(owner.id.get() + 100, "x@example.org"),
        jiff::Timestamp::UNIX_EPOCH,
    )
    .await
    .expect_err("unknown id");
    assert!(matches!(error, Error::NoSuchStaff(_)), "{error}");
}

#[test]
fn the_staff_table_shows_one_line_per_person() {
    let staff = [auth::StaffUser {
        id: domain::StaffUserId::new(7),
        oidc_sub: "0d2f1f9e-1c2b-4e3a-9f00-000000000004".to_string(),
        name: "Bas".to_string(),
        email: None,
        role: Role::Baker,
        active: false,
    }];
    assert_eq!(
        cli::staff_table(&staff),
        "id\trole\tactive\tname\temail\n7\tbaker\tno\tBas\t-\n"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_mistyped_email_is_refused(pool: PgPool) {
    for email in ["bas.example.org", "bas@example", "bas @example.org"] {
        let command = Command::Staff(StaffCommand::Add {
            database_url: database_url(&pool),
            name: "Bas".to_string(),
            email: Some(email.to_string()),
            role: Role::Baker,
        });
        let error = execute(command, jiff::Timestamp::UNIX_EPOCH)
            .await
            .expect_err(email);
        assert!(matches!(error, Error::BadEmail(_)), "{error}");
    }
    assert!(auth::staff::list(&pool).await.expect("list").is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn passkey_reset_removes_one_persons_passkeys_and_tells_the_owners(pool: PgPool) {
    for (sub, email, role) in [
        (
            "0d2f1f9e-1c2b-4e3a-9f00-0000000000a1",
            "eigenaar@example.org",
            "owner",
        ),
        (
            "0d2f1f9e-1c2b-4e3a-9f00-0000000000a2",
            "bas@example.org",
            "baker",
        ),
    ] {
        sqlx::query("INSERT INTO staff_user (oidc_sub, name, email, role) VALUES ($1, $1, $2, $3)")
            .bind(sub)
            .bind(email)
            .bind(role)
            .execute(&pool)
            .await
            .expect("staff");
    }
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM staff_user ORDER BY id")
        .fetch_all(&pool)
        .await
        .expect("ids");
    for (n, staff) in [ids[1], ids[1], ids[0]].into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO staff_passkey (staff_id, credential_id, public_key, alg, sign_count,
                backup_eligible, backup_state, name, created_at)
             VALUES ($1, $2, '\\x01', -7, 0, false, false, 'Key', now())",
        )
        .bind(staff)
        .bind(vec![u8::try_from(n).expect("small")])
        .execute(&pool)
        .await
        .expect("passkey");
    }
    let login = auth::login::start(
        &pool,
        domain::StaffUserId::new(ids[1]),
        "2026-12-01T09:00:00Z"
            .parse::<jiff::Timestamp>()
            .expect("time"),
    )
    .await
    .expect("login");
    let reset = |id| {
        Command::Staff(StaffCommand::PasskeyReset {
            database_url: database_url(&pool),
            id,
        })
    };
    let code = execute(reset(ids[1]), jiff::Timestamp::UNIX_EPOCH)
        .await
        .expect("reset");
    assert_eq!(code, ExitCode::SUCCESS);
    let left: Vec<i64> = sqlx::query_scalar("SELECT staff_id FROM staff_passkey")
        .fetch_all(&pool)
        .await
        .expect("left");
    assert_eq!(left, [ids[0]]);
    assert!(
        auth::login::current(
            &pool,
            &login,
            "2026-12-01T09:00:00Z"
                .parse::<jiff::Timestamp>()
                .expect("time")
        )
        .await
        .expect("current")
        .is_none(),
        "the reset ends their logins"
    );
    let notices: Vec<(String, String)> = sqlx::query_as(
        "SELECT to_address, subject FROM email_outbox WHERE kind = 'staff_passkey_changed'",
    )
    .fetch_all(&pool)
    .await
    .expect("notices");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].0, "eigenaar@example.org");
    assert!(notices[0].1.contains("were removed"), "{}", notices[0].1);

    let missing = execute(reset(9999), jiff::Timestamp::UNIX_EPOCH)
        .await
        .expect_err("no such staff");
    assert!(matches!(missing, Error::NoSuchStaff(9999)), "{missing}");
}
