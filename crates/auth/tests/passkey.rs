#![forbid(unsafe_code)]

use auth::passkey::{self, Error};
use auth::webauthn::{self, Assertion, RelyingParty, User};
use auth::{NewStaff, Role, StaffUser};
use db::PgPool;
use jiff::{SignedDuration, Timestamp};
use serde_json::json;
use testkit::FakeAuthenticator;
use testkit::webauthn::{Alg, Tamper};

const ORIGIN: &str = "https://bakery.test";

fn rp() -> RelyingParty {
    RelyingParty::from_public_url(ORIGIN, "Bakery").expect("rp")
}

async fn sign_ins(pool: &PgPool) -> Vec<(i64, String, serde_json::Value)> {
    sqlx::query_as(
        "SELECT entity_id, actor, after FROM audit_log
         WHERE entity = 'staff_user' AND action = 'signed_in' ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .expect("audit")
}

fn now() -> Timestamp {
    "2026-12-01T09:00:00Z".parse().expect("timestamp")
}

async fn staff(pool: &PgPool, name: &str, email: Option<&str>) -> StaffUser {
    auth::staff::add(
        pool,
        &NewStaff {
            oidc_sub: auth::identity::random_sub(),
            name: name.to_string(),
            email: email.map(str::to_string),
            role: Role::Baker,
        },
    )
    .await
    .expect("add staff")
}

async fn register(
    pool: &PgPool,
    fake: &mut FakeAuthenticator,
    staff: &StaffUser,
    name: &str,
) -> Result<i64, Error> {
    let mut conn = pool.acquire().await.expect("conn");
    let handle = passkey::user_handle(&mut conn, staff.id)
        .await
        .expect("handle");
    let exclude = passkey::credential_ids(&mut conn, staff.id)
        .await
        .expect("ids");
    let user = User {
        handle: &handle,
        name: &staff.name,
        display_name: &staff.name,
    };
    let (options, pending) =
        webauthn::start_registration(&rp(), &user, &exclude, now()).expect("options");
    let response = fake.create(&options, Alg::Es256);
    let new = webauthn::finish_registration(&rp(), pending, &response.to_string(), now())?;
    passkey::add(&mut conn, staff.id, &new, name, now()).await
}

async fn sign_in(
    pool: &PgPool,
    fake: &mut FakeAuthenticator,
    tamper: &Tamper,
    at: Timestamp,
) -> Result<StaffUser, Error> {
    let (options, pending) = webauthn::start_sign_in(&rp(), at).expect("options");
    let response = fake.get_with(&options, tamper);
    let assertion = Assertion::from_json(&response.to_string())?;
    passkey::sign_in(pool, &rp(), pending, &assertion, at)
        .await
        .map(|(staff, _)| staff)
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_user_handle_is_made_once_and_stays(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let mut conn = pool.acquire().await.expect("conn");
    let first = passkey::user_handle(&mut conn, bas.id)
        .await
        .expect("handle");
    assert_eq!(first.len(), 32);
    assert_eq!(
        passkey::user_handle(&mut conn, bas.id)
            .await
            .expect("again"),
        first
    );
    let eva = staff(&pool, "Eva", None).await;
    assert_ne!(
        passkey::user_handle(&mut conn, eva.id).await.expect("eva"),
        first
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_registered_passkey_signs_its_owner_in_and_is_listed(pool: PgPool) {
    let bas = staff(&pool, "Bas", Some("bas@bakery.test")).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut fake, &bas, "  Phone  ")
        .await
        .expect("added");
    let later = now() + SignedDuration::from_hours(1);
    let signed_in = sign_in(&pool, &mut fake, &Tamper::default(), later)
        .await
        .expect("signed in");
    assert_eq!(signed_in.id, bas.id);
    let mut conn = pool.acquire().await.expect("conn");
    let list = passkey::list(&mut conn, bas.id).await.expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Phone");
    assert_eq!(list[0].created_at, now());
    assert_eq!(list[0].last_used_at, Some(later));
    assert!(!list[0].synced);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_counter_is_stored_and_a_replayed_count_fails(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut fake, &bas, "Key")
        .await
        .expect("added");
    sign_in(&pool, &mut fake, &Tamper::default(), now())
        .await
        .expect("count 1");
    let same = Tamper {
        sign_count: Some(1),
        ..Tamper::default()
    };
    assert!(matches!(
        sign_in(&pool, &mut fake, &same, now()).await,
        Err(Error::WebAuthn(webauthn::Error::SignCount))
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_credential_id_belongs_to_one_staff_member(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let eva = staff(&pool, "Eva", None).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut fake, &bas, "Key")
        .await
        .expect("added");
    let mut conn = pool.acquire().await.expect("conn");
    let handle = passkey::user_handle(&mut conn, eva.id)
        .await
        .expect("handle");
    let user = User {
        handle: &handle,
        name: "Eva",
        display_name: "Eva",
    };
    let (options, pending) =
        webauthn::start_registration(&rp(), &user, &[], now()).expect("options");
    let tamper = Tamper {
        attested_id: Some(fake.credential_id(0).to_vec()),
        response_id: Some(fake.credential_id(0).to_vec()),
        ..Tamper::default()
    };
    let response = fake.create_with(&options, Alg::Es256, &tamper);
    let new = webauthn::finish_registration(&rp(), pending, &response.to_string(), now())
        .expect("verified");
    assert!(matches!(
        passkey::add(&mut conn, eva.id, &new, "Stolen", now()).await,
        Err(Error::DuplicateCredential)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_passkey_offered_for_someone_else_is_not_stored(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let eva = staff(&pool, "Eva", None).await;
    let mut conn = pool.acquire().await.expect("conn");
    let bas_handle = passkey::user_handle(&mut conn, bas.id)
        .await
        .expect("handle");
    passkey::user_handle(&mut conn, eva.id)
        .await
        .expect("handle");
    let user = User {
        handle: &bas_handle,
        name: "Bas",
        display_name: "Bas",
    };
    let (options, pending) =
        webauthn::start_registration(&rp(), &user, &[], now()).expect("options");
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    let response = fake.create(&options, Alg::Es256);
    let new = webauthn::finish_registration(&rp(), pending, &response.to_string(), now())
        .expect("verified");
    assert!(matches!(
        passkey::add(&mut conn, eva.id, &new, "Key", now()).await,
        Err(Error::UnknownCredential)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_inactive_staff_member_cannot_sign_in_or_add_a_passkey(pool: PgPool) {
    let owner = auth::staff::add(
        &pool,
        &NewStaff {
            oidc_sub: auth::identity::random_sub(),
            name: "Owner".into(),
            email: None,
            role: Role::Owner,
        },
    )
    .await
    .expect("owner");
    let bas = staff(&pool, "Bas", None).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut fake, &bas, "Key")
        .await
        .expect("added");
    auth::staff::deactivate(&pool, bas.id)
        .await
        .expect("deactivated");
    assert!(matches!(
        sign_in(&pool, &mut fake, &Tamper::default(), now()).await,
        Err(Error::UnknownCredential)
    ));
    assert!(sign_ins(&pool).await.is_empty());
    assert!(matches!(
        register(&pool, &mut fake, &bas, "Another").await,
        Err(Error::UnknownCredential)
    ));
    assert_ne!(owner.id, bas.id);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_unknown_credential_does_not_sign_in(pool: PgPool) {
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    let (options, _) = webauthn::start_registration(
        &rp(),
        &User {
            handle: &[7; 32],
            name: "x",
            display_name: "x",
        },
        &[],
        now(),
    )
    .expect("options");
    fake.create(&options, Alg::Es256);
    assert!(matches!(
        sign_in(&pool, &mut fake, &Tamper::default(), now()).await,
        Err(Error::UnknownCredential)
    ));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn renaming_and_removing_only_touch_your_own_passkeys(pool: PgPool) {
    let bas = staff(&pool, "Bas", Some("bas@bakery.test")).await;
    let eva = staff(&pool, "Eva", Some("eva@bakery.test")).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    let key = register(&pool, &mut fake, &bas, "Key")
        .await
        .expect("added");
    let mut conn = pool.acquire().await.expect("conn");
    assert!(
        !passkey::rename(&mut conn, eva.id, key, "Mine")
            .await
            .expect("rename")
    );
    assert!(
        passkey::rename(&mut conn, bas.id, key, "Laptop")
            .await
            .expect("rename")
    );
    assert!(
        passkey::rename(&mut conn, bas.id, key, "   ")
            .await
            .expect("rename")
    );
    assert_eq!(
        passkey::list(&mut conn, bas.id).await.expect("list")[0].name,
        "Passkey"
    );
    assert_eq!(
        passkey::remove(&mut conn, eva.id, key)
            .await
            .expect("remove"),
        None
    );
    assert_eq!(
        passkey::remove(&mut conn, bas.id, key)
            .await
            .expect("remove")
            .as_deref(),
        Some("Passkey")
    );
    assert!(
        passkey::list(&mut conn, bas.id)
            .await
            .expect("list")
            .is_empty()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_an_email_address_the_last_passkey_stays(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    let first = register(&pool, &mut fake, &bas, "One")
        .await
        .expect("added");
    let second = register(&pool, &mut fake, &bas, "Two")
        .await
        .expect("added");
    let mut conn = pool.acquire().await.expect("conn");
    passkey::remove(&mut conn, bas.id, first)
        .await
        .expect("one of two");
    assert!(matches!(
        passkey::remove(&mut conn, bas.id, second).await,
        Err(Error::LastSignInMethod)
    ));
    assert_eq!(
        passkey::list(&mut conn, bas.id).await.expect("list").len(),
        1
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn remove_all_clears_one_staff_member(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let eva = staff(&pool, "Eva", None).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut fake, &bas, "One")
        .await
        .expect("added");
    register(&pool, &mut fake, &bas, "Two")
        .await
        .expect("added");
    let mut other = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut other, &eva, "Eva's")
        .await
        .expect("added");
    let mut conn = pool.acquire().await.expect("conn");
    assert_eq!(
        passkey::remove_all(&mut conn, bas.id).await.expect("reset"),
        2
    );
    assert_eq!(
        passkey::list(&mut conn, eva.id).await.expect("list").len(),
        1
    );
}

#[test]
fn names_are_trimmed_and_capped() {
    assert_eq!(passkey::clean_name("  a  "), "a");
    assert_eq!(passkey::clean_name(""), "Passkey");
    assert_eq!(passkey::clean_name(&"é".repeat(150)).chars().count(), 100);
}

#[test]
fn names_lose_control_and_bidi_characters() {
    assert_eq!(passkey::clean_name("Work\nphone\u{202e}"), "Workphone");
    assert_eq!(passkey::clean_name("\u{2066}\t"), "Passkey");
    assert_eq!(
        passkey::clean_name("\u{200f}Pixel\u{200e} 8\u{61c}"),
        "Pixel 8"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_passkey_sign_in_starts_the_login(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    register(&pool, &mut fake, &bas, "Key")
        .await
        .expect("added");
    let (options, pending) = webauthn::start_sign_in(&rp(), now()).expect("options");
    let assertion = Assertion::from_json(&fake.get(&options).to_string()).expect("parsed");
    let (signed_in, login) = passkey::sign_in(&pool, &rp(), pending, &assertion, now())
        .await
        .expect("signed in");
    assert_eq!(signed_in.id, bas.id);
    let current = auth::login::current(&pool, &login, now())
        .await
        .expect("current");
    assert_eq!(current.map(|s| s.id), Some(bas.id));
    assert_eq!(
        sign_ins(&pool).await,
        vec![(
            bas.id.get(),
            format!("staff:{}", bas.id.get()),
            json!({"method": "passkey"})
        )]
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_reset_voids_registrations_started_before_it(pool: PgPool) {
    let bas = staff(&pool, "Bas", None).await;
    let mut conn = pool.acquire().await.expect("conn");
    let handle = passkey::user_handle(&mut conn, bas.id)
        .await
        .expect("handle");
    let user = User {
        handle: &handle,
        name: "Bas",
        display_name: "Bas",
    };
    let (options, pending) =
        webauthn::start_registration(&rp(), &user, &[], now()).expect("options");
    passkey::remove_all(&mut conn, bas.id).await.expect("reset");
    let mut fake = FakeAuthenticator::new("bakery.test", ORIGIN);
    let response = fake.create(&options, Alg::Es256);
    let new = webauthn::finish_registration(&rp(), pending, &response.to_string(), now())
        .expect("verified");
    assert!(matches!(
        passkey::add(&mut conn, bas.id, &new, "Late", now()).await,
        Err(Error::UnknownCredential)
    ));
    let fresh = passkey::user_handle(&mut conn, bas.id)
        .await
        .expect("handle");
    assert_ne!(fresh, handle);
}
