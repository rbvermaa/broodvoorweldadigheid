//! Deleting what is no longer needed (F12, ADR 0031): expired customer login links and
//! logins (ADR 0029), expired staff sign-in links (ADR 0062), account-deleted emails once they went out, every other email once its
//! retention ([`notify::outbox::RETENTION`]) is over, bread votes nobody confirmed, and the
//! address and wish of votes in polls closed longer than [`notify::polls::KEEP_ADDRESS`] ago
//! (ADR 0039).

use domain::Clock;
use notify::EmailKind;
use sqlx::PgConnection;

use crate::Error;

/// What one cleanup removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub login_links: u64,
    pub logins: u64,
    pub staff_login_links: u64,
    pub emails: u64,
    pub old_emails: u64,
    /// Unconfirmed bread votes whose link ran out (F9b).
    pub votes: u64,
    /// Confirmed votes whose address and wish were blanked (F9b, F12).
    pub old_votes: u64,
}

/// # Errors
/// [`Error::Db`], [`Error::Outbox`] or [`Error::Polls`].
pub async fn tick(conn: &mut PgConnection, clock: &dyn Clock) -> Result<CleanupReport, Error> {
    let expired = auth::customer::delete_expired(conn, clock.now()).await?;
    let staff_login_links = auth::staff_link::delete_expired(conn, clock.now()).await?;
    let emails = notify::outbox::delete_finished(conn, EmailKind::AccountDeleted).await?;
    let old_emails = notify::outbox::delete_retired(conn, clock).await?;
    let votes = notify::polls::delete_expired(conn, clock).await?;
    let old_votes = notify::polls::blank_old(conn, clock).await?;
    Ok(CleanupReport {
        login_links: expired.links,
        logins: expired.logins,
        staff_login_links,
        emails,
        old_emails,
        votes,
        old_votes,
    })
}
