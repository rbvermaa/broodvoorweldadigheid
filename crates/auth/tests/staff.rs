#![forbid(unsafe_code)]

use auth::staff::{self, Error};
use auth::{NewStaff, Role};
use db::PgPool;

fn new_staff(sub: &str, role: Role) -> NewStaff {
    NewStaff {
        oidc_sub: sub.to_string(),
        name: "Toonbank Tineke".to_string(),
        email: Some("tineke@example.org".to_string()),
        role,
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn added_staff_can_be_found_by_id(pool: PgPool) {
    let added = staff::add(&pool, &new_staff("sub-1", Role::Counter))
        .await
        .expect("add");
    assert_eq!(added.role, Role::Counter);
    assert!(added.active);
    assert_eq!(
        staff::find(&pool, added.id).await.expect("find"),
        Some(added)
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_subject_is_unique(pool: PgPool) {
    staff::add(&pool, &new_staff("sub-1", Role::Baker))
        .await
        .expect("add");
    let error = staff::add(&pool, &new_staff("sub-1", Role::Owner))
        .await
        .expect_err("duplicate");
    assert!(matches!(error, Error::DuplicateSub), "{error}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_database_rejects_unknown_roles_and_empty_subjects(pool: PgPool) {
    let bad_role =
        sqlx::query("INSERT INTO staff_user (oidc_sub, name, role) VALUES ('x', 'X', 'admin')")
            .execute(&pool)
            .await;
    assert!(bad_role.is_err());
    let empty_sub =
        sqlx::query("INSERT INTO staff_user (oidc_sub, name, role) VALUES ('', 'X', 'owner')")
            .execute(&pool)
            .await;
    assert!(empty_sub.is_err());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_last_active_owner_cannot_be_demoted_deactivated_or_deleted(pool: PgPool) {
    let owner = staff::add(&pool, &new_staff("owner-1", Role::Owner))
        .await
        .expect("add");
    let error = staff::set_role(&pool, owner.id, Role::Baker)
        .await
        .expect_err("demote");
    assert!(matches!(error, Error::LastOwner), "{error}");
    let error = staff::deactivate(&pool, owner.id)
        .await
        .expect_err("deactivate");
    assert!(matches!(error, Error::LastOwner), "{error}");
    let deleted = sqlx::query("DELETE FROM staff_user WHERE id = $1")
        .bind(owner.id.get())
        .execute(&pool)
        .await;
    assert!(deleted.is_err(), "delete");

    let second = staff::add(&pool, &new_staff("owner-2", Role::Owner))
        .await
        .expect("add");
    staff::set_role(&pool, owner.id, Role::Baker)
        .await
        .expect("another owner is left");
    let error = staff::deactivate(&pool, second.id)
        .await
        .expect_err("now the last one");
    assert!(matches!(error, Error::LastOwner), "{error}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_product_approval_must_name_a_staff_user(pool: PgPool) {
    let constraint: Option<String> = sqlx::query_scalar(
        "SELECT conname::text FROM pg_constraint
         WHERE conname = 'product_allergens_approved_by_fkey'
           AND confrelid = 'staff_user'::regclass",
    )
    .fetch_optional(&pool)
    .await
    .expect("constraint");
    assert!(constraint.is_some());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn repeatable_read_cannot_remove_the_owner_another_transaction_kept(pool: PgPool) {
    let first = staff::add(&pool, &new_staff("owner-1", Role::Owner))
        .await
        .expect("add");
    let second = staff::add(&pool, &new_staff("owner-2", Role::Owner))
        .await
        .expect("add");
    let mut one = pool.begin().await.expect("begin");
    let mut two = pool.begin().await.expect("begin");
    for tx in [&mut one, &mut two] {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut **tx)
            .await
            .expect("isolation");
        sqlx::query("SELECT count(*) FROM staff_user")
            .execute(&mut **tx)
            .await
            .expect("take the snapshot");
    }
    sqlx::query("UPDATE staff_user SET role = 'baker' WHERE id = $1")
        .bind(first.id.get())
        .execute(&mut *one)
        .await
        .expect("demote the first owner");
    one.commit().await.expect("commit");
    let demote_second = sqlx::query("UPDATE staff_user SET role = 'baker' WHERE id = $1")
        .bind(second.id.get())
        .execute(&mut *two)
        .await;
    let error = demote_second.expect_err("the snapshot's other owner is gone");
    let code = error
        .as_database_error()
        .and_then(|db| db.code())
        .map(|code| code.into_owned());
    assert_eq!(code.as_deref(), Some("40001"), "{error}");
    drop(two);
    let owners: i64 =
        sqlx::query_scalar("SELECT count(*) FROM staff_user WHERE role = 'owner' AND active")
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(owners, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_staff_member_sets_a_name_that_is_not_an_address(pool: PgPool) {
    let added = staff::add(&pool, &new_staff("sub-1", Role::Owner))
        .await
        .expect("add");
    assert!(
        staff::set_name(&pool, added.id, "  Rob  ")
            .await
            .expect("rename")
    );
    let found = staff::find(&pool, added.id)
        .await
        .expect("find")
        .expect("staff");
    assert_eq!(found.name, "Rob");

    let too_long = "a".repeat(staff::MAX_NAME + 1);
    for wrong in ["", "   ", "rob@example.org", too_long.as_str()] {
        let error = staff::set_name(&pool, added.id, wrong)
            .await
            .expect_err("refused");
        assert!(matches!(error, Error::InvalidName), "{wrong:?}: {error}");
    }
    staff::set_name(&pool, added.id, &"é".repeat(staff::MAX_NAME))
        .await
        .expect("the longest name");
    let gone = staff::set_name(&pool, domain::StaffUserId::new(999), "Niemand").await;
    assert!(matches!(gone, Ok(false)), "{gone:?}");
}
