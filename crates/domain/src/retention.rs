//! How long personal data is kept (F12, ADR 0031). The privacy page states these numbers,
//! so the page and the cleanup cannot drift apart.

use jiff::SignedDuration;

const HOURS_PER_DAY: i64 = 24;

/// An online order that was never paid keeps its customer's name, phone number and note this
/// long after its hold ran out.
pub const UNPAID_ORDER: SignedDuration = SignedDuration::from_hours(30 * HOURS_PER_DAY);
/// A drop-alert sign-up or bread vote nobody confirmed is deleted when its confirmation
/// link runs out, this long after it was sent.
pub const UNCONFIRMED: SignedDuration = SignedDuration::from_hours(7 * HOURS_PER_DAY);
/// A copy of an email in the outbox, from when it was sent or failed for good.
pub const SENT_EMAIL: SignedDuration = SignedDuration::from_hours(90 * HOURS_PER_DAY);
/// A confirmed vote keeps its address and wish this long after its poll closed.
pub const VOTE_ADDRESS: SignedDuration = SignedDuration::from_hours(30 * HOURS_PER_DAY);
/// Orders and payments, in the database and in backups (spec, Compliance). Nothing
/// deletes them earlier.
pub const BUSINESS_RECORDS_YEARS: i64 = 7;

/// Whole days in `period`.
#[must_use]
pub const fn days(period: SignedDuration) -> i64 {
    period.as_secs() / (HOURS_PER_DAY * 3600)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_in_days() {
        assert_eq!(days(UNPAID_ORDER), 30);
        assert_eq!(days(UNCONFIRMED), 7);
        assert_eq!(days(SENT_EMAIL), 90);
        assert_eq!(days(VOTE_ADDRESS), 30);
    }
}
