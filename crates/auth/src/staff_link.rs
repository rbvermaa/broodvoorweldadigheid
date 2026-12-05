//! Staff sign-in by emailed one-time link (F13, ADR 0062). Same token rules as the
//! customer links of ADR 0029, in a table of their own.

use db::PgPool;
use db::time::to_micros;
use domain::StaffUserId;
use jiff::{SignedDuration, Timestamp};
use sqlx::{Acquire, PgConnection};

use crate::staff::{BOOTSTRAP_LOCK, BootstrapOwner, Error, Row, StaffUser};
use crate::token::{new_token, token_hash};

pub use crate::token::LinkToken;

/// How long a link in the email works: long enough to open the mail on another device,
/// short because it opens the back office.
pub const LINK_VALID: SignedDuration = SignedDuration::from_mins(15);
/// At most [`LINKS_PER_WINDOW`] links per address within this long.
pub const LINK_WINDOW: SignedDuration = SignedDuration::from_mins(15);
pub const LINKS_PER_WINDOW: i64 = 3;
// Deleting expired links must never lift the per-address limit.
const _: () = assert!(LINK_WINDOW.as_secs() <= LINK_VALID.as_secs());

const MAX_EMAIL_LEN: usize = 254;
/// Serializes link requests, so two at once cannot both pass the per-address limit.
const REQUEST_LOCK: i64 = 0x6276_775f_6c69_6e6b;

/// A new link, to email to `email`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginLink {
    /// `None` for the bootstrap owner, who has no staff row yet.
    pub staff: Option<StaffUserId>,
    pub email: String,
    pub token: LinkToken,
    pub expires_at: Timestamp,
}

/// What a request for a link did. The visitor sees the same answer for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkRequest {
    Issued(LoginLink),
    /// No active staff member has this address, and it is not the bootstrap owner's.
    Unknown,
    /// More than one active staff member has this address; nobody gets a link.
    Ambiguous,
    /// The address already got [`LINKS_PER_WINDOW`] links within [`LINK_WINDOW`].
    Throttled,
}

fn since(now: Timestamp, span: SignedDuration) -> i64 {
    to_micros(now.checked_sub(span).unwrap_or(Timestamp::UNIX_EPOCH))
}

/// Issues a link for the active staff member with this email address, or for the bootstrap
/// owner while there is no owner and no staff member has the address. The lock is held
/// until the outermost transaction ends; call it inside the transaction that queues the
/// email.
///
/// # Errors
/// A database error.
pub async fn request_link(
    conn: &mut PgConnection,
    raw: &str,
    bootstrap: &BootstrapOwner,
    now: Timestamp,
) -> Result<LinkRequest, Error> {
    let email = raw.trim().to_lowercase();
    if email.is_empty() || email.len() > MAX_EMAIL_LEN {
        return Ok(LinkRequest::Unknown);
    }
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(REQUEST_LOCK)
        .execute(&mut *tx)
        .await?;
    let at = to_micros(now);
    sqlx::query!(
        "DELETE FROM staff_login_link
         WHERE expires_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
           AND created_at <= timestamptz 'epoch' + $2::bigint * interval '1 microsecond'",
        at,
        since(now, LINK_WINDOW),
    )
    .execute(&mut *tx)
    .await?;
    let matches = sqlx::query_scalar!(
        "SELECT id FROM staff_user WHERE lower(btrim(email)) = $1 AND active",
        email,
    )
    .fetch_all(&mut *tx)
    .await?;
    let staff = match matches.as_slice() {
        [id] => Some(*id),
        [] if bootstrap_open(&mut tx, &email, bootstrap).await? => None,
        [] => return Ok(LinkRequest::Unknown),
        _ => return Ok(LinkRequest::Ambiguous),
    };
    let recent = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM staff_login_link
         WHERE email = $1
           AND created_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond'"#,
        email,
        since(now, LINK_WINDOW),
    )
    .fetch_one(&mut *tx)
    .await?;
    if recent >= LINKS_PER_WINDOW {
        return Ok(LinkRequest::Throttled);
    }
    let (token, hash) = new_token();
    let expires = now.checked_add(LINK_VALID).unwrap_or(now);
    sqlx::query!(
        "INSERT INTO staff_login_link (token_hash, staff_id, email, created_at, expires_at)
         VALUES ($1, $2, $3, timestamptz 'epoch' + $4::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $5::bigint * interval '1 microsecond')",
        hash,
        staff,
        email,
        at,
        to_micros(expires),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(LinkRequest::Issued(LoginLink {
        staff: staff.map(StaffUserId::new),
        email,
        token,
        expires_at: expires,
    }))
}

/// The bootstrap rule of ADR 0010 for an email link: the address is
/// `BVW_BOOTSTRAP_OWNER_EMAIL`, there is no owner and no staff member has the address.
/// Receiving the mail verifies it.
async fn bootstrap_open(
    conn: &mut PgConnection,
    email: &str,
    bootstrap: &BootstrapOwner,
) -> Result<bool, Error> {
    let wanted = bootstrap
        .email
        .as_deref()
        .map(str::trim)
        .is_some_and(|want| !want.is_empty() && want.eq_ignore_ascii_case(email));
    if !wanted {
        return Ok(false);
    }
    Ok(sqlx::query_scalar!(
        r#"SELECT NOT EXISTS (SELECT 1 FROM staff_user
            WHERE role = 'owner' OR lower(btrim(email)) = $1) AS "open!""#,
        email,
    )
    .fetch_one(conn)
    .await?)
}

/// Whether `token` is an unused, unexpired link that still leads to someone, for the page
/// that asks to confirm. Looking does not use it up.
///
/// # Errors
/// A database error.
pub async fn link_is_valid(
    conn: &mut PgConnection,
    token: &str,
    bootstrap: &BootstrapOwner,
    now: Timestamp,
) -> Result<bool, Error> {
    let Some(hash) = token_hash(token) else {
        return Ok(false);
    };
    let Some(link) = sqlx::query!(
        r#"SELECT l.staff_id, l.email,
            COALESCE(s.active AND lower(btrim(s.email)) = l.email, false) AS "staff_ok!"
         FROM staff_login_link l
         LEFT JOIN staff_user s ON s.id = l.staff_id
         WHERE l.token_hash = $1 AND l.used_at IS NULL
           AND l.expires_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond'"#,
        hash,
        to_micros(now),
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(false);
    };
    match link.staff_id {
        Some(_) => Ok(link.staff_ok),
        None => bootstrap_open(conn, &link.email, bootstrap).await,
    }
}

/// Uses up the link and gives the staff member it signs in; `None` for an unknown, used or
/// expired link, a deactivated staff member, one whose address changed since, or a
/// bootstrap link once there is an owner or the setting no longer names the address. A
/// sign-in is recorded in `audit_log` ([`crate::login::SignInMethod::EmailLink`]).
///
/// # Errors
/// A database error, or a role the code does not know.
pub async fn redeem_link(
    pool: &PgPool,
    token: &str,
    bootstrap: &BootstrapOwner,
    now: Timestamp,
) -> Result<Option<StaffUser>, Error> {
    let Some(hash) = token_hash(token) else {
        return Ok(None);
    };
    let mut tx = pool.begin().await?;
    let Some(link) = sqlx::query!(
        "UPDATE staff_login_link
         SET used_at = timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
         WHERE token_hash = $1 AND used_at IS NULL
           AND expires_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
         RETURNING staff_id, email",
        hash,
        to_micros(now),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let row = match link.staff_id {
        Some(id) => {
            sqlx::query_as!(
                Row,
                "SELECT id, oidc_sub, name, email, role, active FROM staff_user
                 WHERE id = $1 AND active AND lower(btrim(email)) = $2",
                id,
                link.email,
            )
            .fetch_optional(&mut *tx)
            .await?
        }
        None => bootstrap_owner(&mut tx, &link.email, bootstrap).await?,
    };
    let staff = row.map(StaffUser::try_from).transpose()?;
    if let Some(staff) = &staff {
        crate::login::record_sign_in(
            &mut tx,
            staff.id,
            crate::login::SignInMethod::EmailLink,
            now,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(staff)
}

async fn bootstrap_owner(
    conn: &mut PgConnection,
    email: &str,
    bootstrap: &BootstrapOwner,
) -> Result<Option<Row>, Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(BOOTSTRAP_LOCK)
        .execute(&mut *conn)
        .await?;
    if !bootstrap_open(conn, email, bootstrap).await? {
        return Ok(None);
    }
    Ok(sqlx::query_as!(
        Row,
        r#"INSERT INTO staff_user (oidc_sub, name, email, role)
         VALUES (gen_random_uuid()::text, $1, $1, 'owner')
         RETURNING id, oidc_sub, name, email, role, active"#,
        email,
    )
    .fetch_optional(conn)
    .await?)
}

/// Deletes links past their expiry, used or not. Links count against
/// [`LINKS_PER_WINDOW`] only within [`LINK_WINDOW`], which is not longer than
/// [`LINK_VALID`], so this never lifts the limit.
///
/// # Errors
/// A database error.
pub async fn delete_expired(conn: &mut PgConnection, now: Timestamp) -> Result<u64, Error> {
    Ok(sqlx::query!(
        "DELETE FROM staff_login_link
         WHERE expires_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'",
        to_micros(now),
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// The loose check the sign-in form makes, for addresses typed into the cli.
#[must_use]
pub fn looks_like_email(email: &str) -> bool {
    email.len() <= MAX_EMAIL_LEN
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.contains('@')
        })
}
