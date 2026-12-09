//! Deleting what is no longer needed (F12, ADR 0031): expired customer login links and
//! logins (ADR 0029), expired staff sign-in links (ADR 0062), account-deleted emails once they went out, every other email once its
//! retention ([`notify::outbox::RETENTION`]) is over, bread votes and drop-alert sign-ups
//! nobody confirmed, the address and wish of votes in polls closed longer than
//! [`notify::polls::KEEP_ADDRESS`] ago (ADR 0039), and the name and phone number of online
//! orders never paid, [`domain::retention::UNPAID_ORDER`] after their hold ran out. A
//! customer who has nothing but such orders is erased.

use domain::Clock;
use domain::retention::UNPAID_ORDER;
use notify::EmailKind;
use sqlx::PgConnection;

use crate::Error;

/// Customers erased per tick at most; each is its own transaction.
pub const CUSTOMERS_PER_TICK: i64 = 50;
/// Unpaid orders blanked per tick at most.
pub const ORDERS_PER_TICK: i64 = 200;
/// Unconfirmed drop-alert sign-ups deleted per tick at most.
pub const SIGN_UPS_PER_TICK: i64 = 500;

/// What one cleanup removed. Counts only: never an address or a name.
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
    /// Drop-alert sign-ups whose confirmation link ran out unused (F9a).
    pub subscribers: u64,
    /// Customers erased because they only had unpaid orders.
    pub unpaid_customers: u64,
    /// Unpaid orders of other customers whose name and phone number were blanked.
    pub unpaid_orders: u64,
}

/// # Errors
/// [`Error::Db`], [`Error::Outbox`], [`Error::Polls`], [`Error::Subscribers`] or
/// [`Error::Orders`].
pub async fn tick(conn: &mut PgConnection, clock: &dyn Clock) -> Result<CleanupReport, Error> {
    let now = clock.now();
    let expired = auth::customer::delete_expired(conn, now).await?;
    let staff_login_links = auth::staff_link::delete_expired(conn, now).await?;
    let emails = notify::outbox::delete_finished(conn, EmailKind::AccountDeleted).await?;
    let old_emails = notify::outbox::delete_retired(conn, clock).await?;
    let votes = notify::polls::delete_expired(conn, clock).await?;
    let old_votes = notify::polls::blank_old(conn, clock).await?;
    let subscribers =
        notify::subscribers::delete_unconfirmed(conn, clock, SIGN_UPS_PER_TICK).await?;
    let cutoff = now
        .checked_sub(UNPAID_ORDER)
        .unwrap_or(jiff::Timestamp::MIN);
    let mut unpaid_customers = 0;
    for customer in
        orders::retention::unpaid_only_customers(conn, cutoff, now, CUSTOMERS_PER_TICK).await?
    {
        if orders::retention::erase_unpaid_only(conn, customer, cutoff, now).await? {
            unpaid_customers += 1;
        }
    }
    let unpaid_orders =
        orders::retention::blank_unpaid_orders(conn, cutoff, now, ORDERS_PER_TICK).await?;
    Ok(CleanupReport {
        login_links: expired.links,
        logins: expired.logins,
        staff_login_links,
        emails,
        old_emails,
        votes,
        old_votes,
        subscribers,
        unpaid_customers,
        unpaid_orders,
    })
}
