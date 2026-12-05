use db::PgPool;
use domain::StaffUserId;

use crate::role::{Role, UnknownRole};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaffUser {
    pub id: StaffUserId,
    pub oidc_sub: String,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewStaff {
    pub oidc_sub: String,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
}

/// Who may sign in while nobody is owner yet: `BVW_BOOTSTRAP_OWNER_EMAIL`, through an
/// email link (ADR 0062).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BootstrapOwner {
    pub email: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a staff user with this oidc_sub already exists")]
    DuplicateSub,
    #[error("the last active owner cannot be removed, demoted or deactivated")]
    LastOwner,
    #[error("a name is 1 to 80 characters and not an email address")]
    InvalidName,
    #[error(transparent)]
    Role(#[from] UnknownRole),
    #[error("database error: {0}")]
    Db(sqlx::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        let last_owner = error
            .as_database_error()
            .and_then(|db| db.constraint())
            .is_some_and(|constraint| constraint == "staff_user_last_owner");
        if last_owner {
            Self::LastOwner
        } else {
            Self::Db(error)
        }
    }
}

/// Serializes bootstrap sign-ins, so two people matching the bootstrap setting cannot both
/// become owner. The `keep_last_owner` trigger takes the same lock.
pub(crate) const BOOTSTRAP_LOCK: i64 = 0x6276_775f_6f77_6e72;

pub(crate) struct Row {
    pub id: i64,
    pub oidc_sub: String,
    pub name: String,
    pub email: Option<String>,
    pub role: String,
    pub active: bool,
}

impl TryFrom<Row> for StaffUser {
    type Error = Error;

    fn try_from(row: Row) -> Result<Self, Error> {
        Ok(Self {
            id: StaffUserId::new(row.id),
            oidc_sub: row.oidc_sub,
            name: row.name,
            email: row.email,
            role: row.role.parse()?,
            active: row.active,
        })
    }
}

/// # Errors
/// `DuplicateSub` when the subject is taken, or a database error.
pub async fn add(pool: &PgPool, staff: &NewStaff) -> Result<StaffUser, Error> {
    let row = sqlx::query_as!(
        Row,
        "INSERT INTO staff_user (oidc_sub, name, email, role) VALUES ($1, $2, $3, $4)
         ON CONFLICT (oidc_sub) DO NOTHING
         RETURNING id, oidc_sub, name, email, role, active",
        staff.oidc_sub,
        staff.name,
        staff.email,
        staff.role.as_str(),
    )
    .fetch_optional(pool)
    .await?;
    row.ok_or(Error::DuplicateSub)?.try_into()
}

/// # Errors
/// A database error, or a role the code does not know.
pub async fn find(pool: &PgPool, id: StaffUserId) -> Result<Option<StaffUser>, Error> {
    sqlx::query_as!(
        Row,
        "SELECT id, oidc_sub, name, email, role, active FROM staff_user WHERE id = $1",
        id.get(),
    )
    .fetch_optional(pool)
    .await?
    .map(StaffUser::try_from)
    .transpose()
}

/// Every staff member, oldest first.
///
/// # Errors
/// A database error, or a role the code does not know.
pub async fn list(pool: &PgPool) -> Result<Vec<StaffUser>, Error> {
    sqlx::query_as!(
        Row,
        "SELECT id, oidc_sub, name, email, role, active FROM staff_user ORDER BY id",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(StaffUser::try_from)
    .collect()
}

/// Sets the address that sign-in links go to (ADR 0062); blank clears it. Links already
/// sent to the old address stop working. `false` when there is no such staff member.
///
/// # Errors
/// A database error.
pub async fn set_email(pool: &PgPool, id: StaffUserId, email: Option<&str>) -> Result<bool, Error> {
    let email = email.map(str::trim).filter(|email| !email.is_empty());
    let updated = sqlx::query!(
        "UPDATE staff_user SET email = $2 WHERE id = $1",
        id.get(),
        email,
    )
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

/// The longest staff name, in characters.
pub const MAX_NAME: usize = 80;

/// Sets the name shown with a staff member's notes and sign-ins, trimmed. `false` when there
/// is no such staff member.
///
/// # Errors
/// `InvalidName` for an empty name, one over [`MAX_NAME`] or one that is an email address
/// (`domain::shown_staff_name` would hide it), or a database error.
pub async fn set_name(pool: &PgPool, id: StaffUserId, name: &str) -> Result<bool, Error> {
    let name = name.trim();
    if domain::shown_staff_name(name).is_empty() || name.chars().count() > MAX_NAME {
        return Err(Error::InvalidName);
    }
    let updated = sqlx::query!(
        "UPDATE staff_user SET name = $2 WHERE id = $1",
        id.get(),
        name,
    )
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated == 1)
}

/// Gives a staff member another role. Takes effect on their next request.
///
/// # Errors
/// `LastOwner` when this would leave no active owner, or a database error.
pub async fn set_role(pool: &PgPool, id: StaffUserId, role: Role) -> Result<(), Error> {
    sqlx::query!(
        "UPDATE staff_user SET role = $2 WHERE id = $1",
        id.get(),
        role.as_str(),
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Stops a staff member from signing in and ends every login they have.
///
/// # Errors
/// `LastOwner` when this would leave no active owner, or a database error.
pub async fn deactivate(pool: &PgPool, id: StaffUserId) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    sqlx::query!(
        "UPDATE staff_user SET active = false WHERE id = $1",
        id.get()
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM staff_login WHERE staff_id = $1", id.get())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
