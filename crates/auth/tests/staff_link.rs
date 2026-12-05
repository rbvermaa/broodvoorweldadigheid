#![forbid(unsafe_code)]

use auth::staff_link::{self, LINK_VALID, LINKS_PER_WINDOW, LinkRequest, LoginLink};
use auth::{BootstrapOwner, NewStaff, Role, StaffUser};
use db::PgPool;
use jiff::{SignedDuration, Timestamp};
use sha2::{Digest, Sha256};

fn start() -> Timestamp {
    "2026-11-24T09:00:00Z".parse().expect("timestamp")
}

fn no_bootstrap() -> BootstrapOwner {
    BootstrapOwner::default()
}

fn bootstrap(email: &str) -> BootstrapOwner {
    BootstrapOwner {
        email: Some(email.to_string()),
    }
}

async fn staff(pool: &PgPool, sub: &str, email: Option<&str>, role: Role) -> StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: sub.to_string(),
            name: "Bakker Bas".to_string(),
            email: email.map(str::to_string),
            role,
        },
    )
    .await
    .expect("add staff")
}

async fn request_with(
    pool: &PgPool,
    email: &str,
    bootstrap: &BootstrapOwner,
    now: Timestamp,
) -> LinkRequest {
    let mut conn = pool.acquire().await.expect("conn");
    staff_link::request_link(&mut conn, email, bootstrap, now)
        .await
        .expect("request")
}

async fn request(pool: &PgPool, email: &str, now: Timestamp) -> LinkRequest {
    request_with(pool, email, &no_bootstrap(), now).await
}

async fn issue(pool: &PgPool, email: &str, now: Timestamp) -> LoginLink {
    match request(pool, email, now).await {
        LinkRequest::Issued(link) => link,
        other => panic!("expected a link, got {other:?}"),
    }
}

async fn redeem_with(
    pool: &PgPool,
    token: &str,
    bootstrap: &BootstrapOwner,
    now: Timestamp,
) -> Option<StaffUser> {
    staff_link::redeem_link(pool, token, bootstrap, now)
        .await
        .expect("redeem")
}

async fn redeem(pool: &PgPool, token: &str, now: Timestamp) -> Option<StaffUser> {
    redeem_with(pool, token, &no_bootstrap(), now).await
}

async fn sign_ins(pool: &PgPool) -> Vec<(i64, String, String, Timestamp)> {
    let rows: Vec<(i64, String, serde_json::Value, i64)> = sqlx::query_as(
        "SELECT entity_id, actor, after, (extract(epoch FROM at) * 1000000)::bigint
         FROM audit_log WHERE entity = 'staff_user' AND action = 'signed_in' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .expect("audit");
    rows.into_iter()
        .map(|(id, actor, after, at)| {
            assert_eq!(
                after.as_object().map(|o| o.len()),
                Some(1),
                "only the method: {after}"
            );
            let method = after["method"].as_str().expect("method").to_owned();
            (
                id,
                actor,
                method,
                Timestamp::from_microsecond(at).expect("at"),
            )
        })
        .collect()
}

async fn valid(pool: &PgPool, token: &str, now: Timestamp) -> bool {
    let mut conn = pool.acquire().await.expect("conn");
    staff_link::link_is_valid(&mut conn, token, &no_bootstrap(), now)
        .await
        .expect("peek")
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_link_is_only_issued_for_active_staff_with_that_email(pool: PgPool) {
    let bas = staff(&pool, "uuid-bas", Some("Bas@Example.org"), Role::Baker).await;
    let link = issue(&pool, "  bas@EXAMPLE.org ", start()).await;
    assert_eq!(link.email, "bas@example.org");
    assert_eq!(link.expires_at, start() + LINK_VALID);
    assert_eq!(link.staff, Some(bas.id));

    assert_eq!(
        request(&pool, "ander@example.org", start()).await,
        LinkRequest::Unknown
    );
    assert_eq!(request(&pool, "   ", start()).await, LinkRequest::Unknown);

    staff(&pool, "uuid-tim", Some("tim@example.org"), Role::Counter).await;
    sqlx::query("UPDATE staff_user SET active = false WHERE oidc_sub = 'uuid-tim'")
        .execute(&pool)
        .await
        .expect("deactivate");
    assert_eq!(
        request(&pool, "tim@example.org", start()).await,
        LinkRequest::Unknown
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn only_the_hash_of_the_token_is_stored(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = issue(&pool, "bas@example.org", start()).await;
    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token_hash FROM staff_login_link")
        .fetch_all(&pool)
        .await
        .expect("links");
    assert_eq!(
        stored,
        vec![Sha256::digest(link.token.as_str().as_bytes()).to_vec()]
    );
    assert!(!format!("{link:?}").contains(link.token.as_str()));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_staff_with_one_address_get_no_link(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("gedeeld@example.org"), Role::Baker).await;
    staff(
        &pool,
        "uuid-tim",
        Some("Gedeeld@example.org"),
        Role::Counter,
    )
    .await;
    assert_eq!(
        request(&pool, "gedeeld@example.org", start()).await,
        LinkRequest::Ambiguous
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_link_signs_in_once(pool: PgPool) {
    let bas = staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = issue(&pool, "bas@example.org", start()).await;
    let later = start() + SignedDuration::from_mins(5);
    assert!(valid(&pool, link.token.as_str(), later).await);
    assert!(
        valid(&pool, link.token.as_str(), later).await,
        "looking does not use it"
    );
    let signed_in = redeem(&pool, link.token.as_str(), later)
        .await
        .expect("signs in");
    assert_eq!(signed_in.id, bas.id);
    assert_eq!(signed_in.role, Role::Baker);
    assert!(!valid(&pool, link.token.as_str(), later).await);
    assert_eq!(redeem(&pool, link.token.as_str(), later).await, None);
    assert_eq!(
        sign_ins(&pool).await,
        vec![(
            bas.id.get(),
            format!("staff:{}", bas.id.get()),
            "email-link".to_owned(),
            later
        )],
        "one audited sign-in, with the method and no address"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_link_expires(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = issue(&pool, "bas@example.org", start()).await;
    let expiry = start() + LINK_VALID;
    assert!(
        valid(
            &pool,
            link.token.as_str(),
            expiry - SignedDuration::from_secs(1)
        )
        .await
    );
    assert!(!valid(&pool, link.token.as_str(), expiry).await);
    assert_eq!(redeem(&pool, link.token.as_str(), expiry).await, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn deactivated_staff_cannot_use_an_outstanding_link(pool: PgPool) {
    staff(&pool, "uuid-owner", None, Role::Owner).await;
    let bas = staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = issue(&pool, "bas@example.org", start()).await;
    auth::staff::deactivate(&pool, bas.id)
        .await
        .expect("deactivate");
    assert!(!valid(&pool, link.token.as_str(), start()).await);
    assert_eq!(redeem(&pool, link.token.as_str(), start()).await, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_changed_email_voids_links_to_the_old_one(pool: PgPool) {
    let bas = staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = issue(&pool, "bas@example.org", start()).await;
    auth::staff::set_email(&pool, bas.id, Some("nieuw@example.org"))
        .await
        .expect("set email");
    assert!(!valid(&pool, link.token.as_str(), start()).await);
    assert_eq!(redeem(&pool, link.token.as_str(), start()).await, None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn junk_and_unknown_tokens_sign_nobody_in(pool: PgPool) {
    for token in ["", "nope", &"a".repeat(43)] {
        assert!(!valid(&pool, token, start()).await);
        assert_eq!(redeem(&pool, token, start()).await, None);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_address_gets_a_limited_number_of_links(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    for _ in 0..LINKS_PER_WINDOW {
        issue(&pool, "bas@example.org", start()).await;
    }
    assert_eq!(
        request(&pool, "bas@example.org", start()).await,
        LinkRequest::Throttled
    );
    let window_later = start() + staff_link::LINK_WINDOW + SignedDuration::from_secs(1);
    issue(&pool, "bas@example.org", window_later).await;
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_bootstrap_email_becomes_owner_while_there_is_none(pool: PgPool) {
    let setting = bootstrap("Eigenaar@example.org");
    let LinkRequest::Issued(link) =
        request_with(&pool, "eigenaar@example.org", &setting, start()).await
    else {
        panic!("expected a bootstrap link");
    };
    assert_eq!(link.staff, None);
    assert_eq!(
        request(&pool, "eigenaar@example.org", start()).await,
        LinkRequest::Unknown,
        "without the setting there is no bootstrap"
    );
    assert_eq!(
        redeem(&pool, link.token.as_str(), start()).await,
        None,
        "the setting must still be there when the link is used"
    );

    let LinkRequest::Issued(link) =
        request_with(&pool, "eigenaar@example.org", &setting, start()).await
    else {
        panic!("expected a bootstrap link");
    };
    let owner = redeem_with(&pool, link.token.as_str(), &setting, start())
        .await
        .expect("becomes owner");
    assert_eq!(owner.role, Role::Owner);
    assert_eq!(owner.email.as_deref(), Some("eigenaar@example.org"));
    assert!(owner.active);
    assert!(auth::identity::canonical_uuid(&owner.oidc_sub).is_some());

    let LinkRequest::Issued(again) =
        request_with(&pool, "eigenaar@example.org", &setting, start()).await
    else {
        panic!("the owner gets an ordinary link now");
    };
    assert_eq!(again.staff, Some(owner.id));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn no_bootstrap_once_there_is_an_owner(pool: PgPool) {
    let setting = bootstrap("eigenaar@example.org");
    let LinkRequest::Issued(early) =
        request_with(&pool, "eigenaar@example.org", &setting, start()).await
    else {
        panic!("expected a bootstrap link");
    };
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        staff_link::link_is_valid(&mut conn, early.token.as_str(), &setting, start())
            .await
            .expect("peek")
    );
    staff(&pool, "uuid-owner", Some("baas@example.org"), Role::Owner).await;
    assert!(
        !staff_link::link_is_valid(&mut conn, early.token.as_str(), &setting, start())
            .await
            .expect("peek"),
        "the page does not offer a bootstrap that can no longer happen"
    );
    drop(conn);
    assert_eq!(
        request_with(&pool, "eigenaar@example.org", &setting, start()).await,
        LinkRequest::Unknown
    );
    assert_eq!(
        redeem_with(&pool, early.token.as_str(), &setting, start()).await,
        None,
        "a link from before the owner existed makes no second owner"
    );
    let owners: i64 = sqlx::query_scalar("SELECT count(*) FROM staff_user WHERE role = 'owner'")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(owners, 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn bootstrap_ignores_an_address_that_a_staff_member_has(pool: PgPool) {
    let setting = bootstrap("bas@example.org");
    let bas = staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = match request_with(&pool, "bas@example.org", &setting, start()).await {
        LinkRequest::Issued(link) => link,
        other => panic!("expected a link, got {other:?}"),
    };
    assert_eq!(link.staff, Some(bas.id));
    let signed_in = redeem_with(&pool, link.token.as_str(), &setting, start())
        .await
        .expect("signs in");
    assert_eq!(signed_in.role, Role::Baker);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn expired_links_are_deleted(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    issue(&pool, "bas@example.org", start()).await;
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        staff_link::delete_expired(&mut conn, start())
            .await
            .expect("delete"),
        0
    );
    assert_eq!(
        staff_link::delete_expired(&mut conn, start() + LINK_VALID)
            .await
            .expect("delete"),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_redeems_at_once_sign_in_once(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let link = issue(&pool, "bas@example.org", start()).await;
    let (a, b) = tokio::join!(
        redeem(&pool, link.token.as_str(), start()),
        redeem(&pool, link.token.as_str(), start())
    );
    assert_eq!(u8::from(a.is_some()) + u8::from(b.is_some()), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn requests_at_once_stay_within_the_limit(pool: PgPool) {
    staff(&pool, "uuid-bas", Some("bas@example.org"), Role::Baker).await;
    let ask = || async {
        let mut conn = pool.acquire().await.expect("conn");
        let mut tx = sqlx::Acquire::begin(&mut *conn).await.expect("tx");
        let result = staff_link::request_link(&mut tx, "bas@example.org", &no_bootstrap(), start())
            .await
            .expect("request");
        tx.commit().await.expect("commit");
        result
    };
    let results = futures_join(ask).await;
    let issued = results
        .iter()
        .filter(|r| matches!(r, LinkRequest::Issued(_)))
        .count();
    assert_eq!(issued, usize::try_from(LINKS_PER_WINDOW).expect("small"));
}

async fn futures_join<F, Fut>(ask: F) -> Vec<LinkRequest>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = LinkRequest>,
{
    let (a, b, c, d, e) = tokio::join!(ask(), ask(), ask(), ask(), ask());
    vec![a, b, c, d, e]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn two_bootstrap_links_at_once_make_one_owner(pool: PgPool) {
    let setting = bootstrap("eigenaar@example.org");
    let mut tokens = Vec::new();
    for _ in 0..2 {
        match request_with(&pool, "eigenaar@example.org", &setting, start()).await {
            LinkRequest::Issued(link) => tokens.push(link.token),
            other => panic!("expected a bootstrap link, got {other:?}"),
        }
    }
    let (a, b) = tokio::join!(
        redeem_with(&pool, tokens[0].as_str(), &setting, start()),
        redeem_with(&pool, tokens[1].as_str(), &setting, start())
    );
    assert_eq!(u8::from(a.is_some()) + u8::from(b.is_some()), 1);
    let owners: i64 = sqlx::query_scalar("SELECT count(*) FROM staff_user WHERE role = 'owner'")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(owners, 1);
}
