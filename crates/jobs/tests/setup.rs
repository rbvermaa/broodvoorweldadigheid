#![forbid(unsafe_code)]

use sqlx::PgPool;

#[sqlx::test(migrations = false)]
async fn setup_twice_changes_nothing_the_second_time(pool: PgPool) {
    jobs::setup(&pool).await.expect("first setup");
    jobs::setup(&pool).await.expect("second setup");
}

#[sqlx::test(migrations = false)]
async fn setup_rejects_an_applied_migration_whose_checksum_changed(pool: PgPool) {
    jobs::setup(&pool).await.expect("first setup");
    sqlx::query(
        "UPDATE apalis._sqlx_migrations SET checksum = '\\x00'
        WHERE version = (SELECT min(version) FROM apalis._sqlx_migrations)",
    )
    .execute(&pool)
    .await
    .expect("tamper");
    assert!(jobs::setup(&pool).await.is_err());
}

#[sqlx::test(migrations = false)]
async fn setup_rejects_a_failed_migration_in_the_ledger(pool: PgPool) {
    jobs::setup(&pool).await.expect("first setup");
    sqlx::query(
        "UPDATE apalis._sqlx_migrations SET success = false
        WHERE version = (SELECT max(version) FROM apalis._sqlx_migrations)",
    )
    .execute(&pool)
    .await
    .expect("mark dirty");
    assert!(jobs::setup(&pool).await.is_err());
}
