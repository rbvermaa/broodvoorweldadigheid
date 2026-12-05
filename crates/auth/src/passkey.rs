//! Staff passkeys in the database (F13, ADR 0063). The checks themselves are in
//! [`crate::webauthn`].

use db::PgPool;
use db::time::{from_micros, to_micros};
use domain::StaffUserId;
use jiff::Timestamp;
use sqlx::PgConnection;

use crate::login::LoginId;
use crate::staff::{Error as StaffError, Row, StaffUser};
use crate::webauthn::{self, Assertion, NewPasskey, Pending, RelyingParty, StoredPasskey};

pub const MAX_NAME: usize = 100;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    WebAuthn(#[from] webauthn::Error),
    #[error("no passkey has this credential id, or its staff member is not active")]
    UnknownCredential,
    #[error("a passkey with this credential id is already registered")]
    DuplicateCredential,
    #[error("another sign-in changed the passkey's counter at the same time")]
    Raced,
    #[error("the last passkey of a staff member without an email address cannot be removed")]
    LastSignInMethod,
    #[error(transparent)]
    Staff(#[from] StaffError),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        Self::Staff(error.into())
    }
}

/// One passkey as the "My passkeys" page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passkey {
    pub id: i64,
    pub name: String,
    pub synced: bool,
    pub created_at: Timestamp,
    pub last_used_at: Option<Timestamp>,
}

/// The staff member's `user.id`, made on first use. 32 random bytes, so it tells nothing
/// about the person.
///
/// # Errors
/// A database error, or no random bytes.
pub async fn user_handle(conn: &mut PgConnection, staff: StaffUserId) -> Result<Vec<u8>, Error> {
    let existing = sqlx::query_scalar!(
        "SELECT webauthn_user_handle FROM staff_user WHERE id = $1",
        staff.get(),
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    if let Some(handle) = existing {
        return Ok(handle);
    }
    let fresh = webauthn::new_user_handle()?;
    let handle = sqlx::query_scalar!(
        "UPDATE staff_user SET webauthn_user_handle = COALESCE(webauthn_user_handle, $2)
         WHERE id = $1 RETURNING webauthn_user_handle",
        staff.get(),
        fresh,
    )
    .fetch_one(conn)
    .await?;
    handle.ok_or(Error::UnknownCredential)
}

/// The staff member's passkeys, oldest first.
///
/// # Errors
/// A database error.
pub async fn list(conn: &mut PgConnection, staff: StaffUserId) -> Result<Vec<Passkey>, Error> {
    let rows = sqlx::query!(
        r#"SELECT id, name, backup_state,
            (extract(epoch FROM created_at) * 1000000)::bigint AS "created!",
            (extract(epoch FROM last_used_at) * 1000000)::bigint AS last_used
         FROM staff_passkey WHERE staff_id = $1 ORDER BY id"#,
        staff.get(),
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let time = |micros| {
                from_micros(micros).map_err(|e| Error::from(sqlx::Error::Decode(Box::new(e))))
            };
            Ok(Passkey {
                id: row.id,
                name: row.name,
                synced: row.backup_state,
                created_at: time(row.created)?,
                last_used_at: row.last_used.map(time).transpose()?,
            })
        })
        .collect()
}

/// The credential ids of the staff member's passkeys, for `excludeCredentials`.
///
/// # Errors
/// A database error.
pub async fn credential_ids(
    conn: &mut PgConnection,
    staff: StaffUserId,
) -> Result<Vec<Vec<u8>>, Error> {
    Ok(sqlx::query_scalar!(
        "SELECT credential_id FROM staff_passkey WHERE staff_id = $1 ORDER BY id",
        staff.get(),
    )
    .fetch_all(conn)
    .await?)
}

/// Stores a verified passkey for an active staff member. Credential ids are unique across
/// all staff (§7.1 step 24). Call it in a transaction: it locks the staff row until the end.
///
/// # Errors
/// `DuplicateCredential`, `UnknownCredential` when the staff member is gone or inactive, or
/// a database error.
pub async fn add(
    conn: &mut PgConnection,
    staff: StaffUserId,
    passkey: &NewPasskey,
    name: &str,
    now: Timestamp,
) -> Result<i64, Error> {
    // Locks the staff row, so a passkey reset waits for this transaction or this waits for
    // the reset, which clears the user handle.
    let owner = sqlx::query_scalar!(
        r#"SELECT id FROM staff_user
         WHERE id = $1 AND active AND webauthn_user_handle = $2 FOR UPDATE"#,
        staff.get(),
        passkey.user_handle,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if owner.is_none() {
        return Err(Error::UnknownCredential);
    }
    let id = sqlx::query_scalar!(
        "INSERT INTO staff_passkey (staff_id, credential_id, public_key, alg, sign_count,
            backup_eligible, backup_state, transports, name, created_at)
         SELECT id, $2, $3, $4, $5, $6, $7, $8, $9,
            timestamptz 'epoch' + $10::bigint * interval '1 microsecond'
         FROM staff_user WHERE id = $1 AND active AND webauthn_user_handle = $11
         ON CONFLICT (credential_id) DO NOTHING
         RETURNING id",
        staff.get(),
        passkey.credential_id,
        passkey.public_key,
        i32::try_from(passkey.alg).map_err(|_| webauthn::Error::UnsupportedKey("algorithm"))?,
        i64::from(passkey.sign_count),
        passkey.backup_eligible,
        passkey.backup_state,
        &passkey.transports,
        clean_name(name),
        to_micros(now),
        passkey.user_handle,
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = id {
        return Ok(id);
    }
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM staff_passkey WHERE credential_id = $1) AS "taken!""#,
        passkey.credential_id,
    )
    .fetch_one(conn)
    .await?;
    Err(if taken {
        Error::DuplicateCredential
    } else {
        Error::UnknownCredential
    })
}

/// Trimmed, without control characters or bidi marks and overrides, at most [`MAX_NAME`]
/// characters, never empty. The name goes into the owners' notice, where it must read as
/// typed.
#[must_use]
pub fn clean_name(name: &str) -> String {
    let bidi = |c: char| {
        matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
    };
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !bidi(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_NAME)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Passkey".to_string()
    } else {
        name.to_string()
    }
}

/// Signs in with a passkey: finds it by the credential id the answer names, checks it
/// (§7.2), stores the new counter and starts the login, in one transaction: a passkey reset
/// that deletes the passkey either waits for it, and then ends the login, or makes it fail.
/// Only an active staff member's passkey counts.
///
/// # Errors
/// `UnknownCredential`, `WebAuthn` for a failed check, `Raced` when another sign-in with
/// the same passkey stored a counter first, or a database error. A successful sign-in is
/// recorded in `audit_log` ([`crate::login::SignInMethod::Passkey`]).
pub async fn sign_in(
    pool: &PgPool,
    rp: &RelyingParty,
    pending: Pending,
    assertion: &Assertion,
    now: Timestamp,
) -> Result<(StaffUser, LoginId), Error> {
    let found = sqlx::query!(
        r#"SELECT p.id, p.public_key, p.sign_count, p.backup_eligible,
            s.webauthn_user_handle AS "handle!"
         FROM staff_passkey p JOIN staff_user s ON s.id = p.staff_id
         WHERE p.credential_id = $1 AND s.active AND s.webauthn_user_handle IS NOT NULL"#,
        assertion.credential_id(),
    )
    .fetch_optional(pool)
    .await?
    .ok_or(Error::UnknownCredential)?;
    let stored = StoredPasskey {
        credential_id: assertion.credential_id().to_vec(),
        public_key: found.public_key,
        sign_count: u32::try_from(found.sign_count).map_err(|_| webauthn::Error::SignCount)?,
        backup_eligible: found.backup_eligible,
        user_handle: found.handle,
    };
    let signed = webauthn::finish_sign_in(rp, pending, assertion, &stored, now)?;
    let mut tx = pool.begin().await?;
    let row = sqlx::query_as!(
        Row,
        r#"WITH used AS (
            UPDATE staff_passkey SET sign_count = $3, backup_state = $4,
                last_used_at = timestamptz 'epoch' + $5::bigint * interval '1 microsecond'
            WHERE id = $1 AND sign_count = $2
                AND EXISTS (SELECT 1 FROM staff_user WHERE id = staff_id AND active)
            RETURNING staff_id)
         SELECT s.id, s.oidc_sub, s.name, s.email, s.role, s.active
         FROM staff_user s JOIN used ON used.staff_id = s.id
         WHERE s.active"#,
        found.id,
        found.sign_count,
        i64::from(signed.sign_count),
        signed.backup_state,
        to_micros(now),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::Raced)?;
    let staff = StaffUser::try_from(row)?;
    let login = crate::login::start_in(&mut tx, staff.id, now).await?;
    crate::login::record_sign_in(&mut tx, staff.id, crate::login::SignInMethod::Passkey, now)
        .await?;
    tx.commit().await?;
    Ok((staff, login))
}

/// `false` when the staff member has no passkey with this id.
///
/// # Errors
/// A database error.
pub async fn rename(
    conn: &mut PgConnection,
    staff: StaffUserId,
    passkey: i64,
    name: &str,
) -> Result<bool, Error> {
    let updated = sqlx::query!(
        "UPDATE staff_passkey SET name = $3 WHERE id = $2 AND staff_id = $1",
        staff.get(),
        passkey,
        clean_name(name),
    )
    .execute(conn)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

/// Removes one of the staff member's passkeys and gives its name; `None` when they have no
/// passkey with this id. Someone without an email address keeps their last passkey, or
/// they could not sign in at all.
///
/// # Errors
/// `LastSignInMethod`, or a database error.
pub async fn remove(
    conn: &mut PgConnection,
    staff: StaffUserId,
    passkey: i64,
) -> Result<Option<String>, Error> {
    let mut tx = sqlx::Acquire::begin(conn).await?;
    // Lock the staff row first; the count below then runs on a snapshot taken after the
    // lock, so two removals at once cannot both see the other passkey.
    let has_email = sqlx::query_scalar!(
        r#"SELECT COALESCE(btrim(email), '') <> '' AS "has_email!"
         FROM staff_user WHERE id = $1 FOR UPDATE"#,
        staff.get(),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(has_email) = has_email else {
        return Ok(None);
    };
    let Some(name) = sqlx::query_scalar!(
        "DELETE FROM staff_passkey WHERE id = $2 AND staff_id = $1 RETURNING name",
        staff.get(),
        passkey,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let left = sqlx::query_scalar!(
        r#"SELECT count(*) AS "left!" FROM staff_passkey WHERE staff_id = $1"#,
        staff.get(),
    )
    .fetch_one(&mut *tx)
    .await?;
    if left == 0 && !has_email {
        return Err(Error::LastSignInMethod);
    }
    tx.commit().await?;
    Ok(Some(name))
}

/// Removes all of a staff member's passkeys and ends every login they have, since the
/// device may be lost or stolen (`cli staff passkey-reset`); gives how many passkeys. A new
/// user handle is made on the next registration, so options handed out before do not work.
///
/// # Errors
/// A database error.
pub async fn remove_all(conn: &mut PgConnection, staff: StaffUserId) -> Result<u64, Error> {
    sqlx::query!(
        "UPDATE staff_user SET webauthn_user_handle = NULL WHERE id = $1",
        staff.get()
    )
    .execute(&mut *conn)
    .await?;
    let removed = sqlx::query!("DELETE FROM staff_passkey WHERE staff_id = $1", staff.get())
        .execute(&mut *conn)
        .await?
        .rows_affected();
    sqlx::query!("DELETE FROM staff_login WHERE staff_id = $1", staff.get())
        .execute(conn)
        .await?;
    Ok(removed)
}

/// The addresses of the active owners, for notices about passkey changes.
///
/// # Errors
/// A database error.
pub async fn owner_addresses(conn: &mut PgConnection) -> Result<Vec<String>, Error> {
    Ok(sqlx::query_scalar!(
        r#"SELECT btrim(email) AS "email!" FROM staff_user
         WHERE role = 'owner' AND active AND COALESCE(btrim(email), '') <> ''
         ORDER BY id"#,
    )
    .fetch_all(conn)
    .await?)
}
