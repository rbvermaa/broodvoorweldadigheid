//! The email outbox (ADR 0014): business code queues an email in its own transaction, and
//! [`send_pending`] hands due emails to the relay, retrying with backoff.

use domain::Clock;
use jiff::{SignedDuration, Timestamp};
use sqlx::{Acquire, PgConnection};

use crate::email::{Email, EmailKind, EmailSender, OutgoingEmail, SendError};

/// Waits before attempts 2, 3, …; after the last one an email is marked failed.
pub const BACKOFF: [SignedDuration; 7] = [
    SignedDuration::from_mins(1),
    SignedDuration::from_mins(5),
    SignedDuration::from_mins(15),
    SignedDuration::from_hours(1),
    SignedDuration::from_hours(3),
    SignedDuration::from_hours(6),
    SignedDuration::from_hours(12),
];
pub const MAX_ATTEMPTS: i32 = 8;

/// How long an email stays in the outbox after it was sent or failed for good (F12).
pub const RETENTION: SignedDuration = domain::retention::SENT_EMAIL;

const MAX_ERROR_LEN: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OutboxId(i64);

impl OutboxId {
    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OutboxError {
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("corrupt outbox row {id}: {what}")]
    Corrupt { id: i64, what: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SendReport {
    pub sent: u32,
    pub retrying: u32,
    pub failed: u32,
}

/// How many confirmation emails the shop queues per [`CONFIRMATION_WINDOW`], drop-alert
/// sign-ups, waitlists and bread votes together. These go to whatever address a visitor types, so
/// the cap bounds what one visitor can make the shop send to strangers.
pub const CONFIRMATIONS_PER_WINDOW: i64 = 100;
pub const CONFIRMATION_WINDOW: SignedDuration = SignedDuration::from_hours(1);
/// Unique among the advisory lock keys the crates use.
const CONFIRMATION_LOCK: i64 = 0x6276_775f_636f_6e66;

/// Whether one more confirmation email fits under [`CONFIRMATIONS_PER_WINDOW`] now. Call it
/// in the transaction that queues the email: it takes a lock that lasts until that
/// transaction ends, so sign-ups at the same moment count each other.
///
/// # Errors
/// When the database cannot be read.
pub(crate) async fn confirmation_fits(
    tx: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<bool, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(CONFIRMATION_LOCK)
        .execute(&mut *tx)
        .await?;
    let now = clock.now();
    let since = now.checked_sub(CONFIRMATION_WINDOW).unwrap_or(now);
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox
        WHERE kind IN ($1, $2, $3)
            AND created_at > timestamptz 'epoch' + $4::bigint * interval '1 microsecond'",
    )
    .bind(EmailKind::SubscriptionConfirmation.as_str())
    .bind(EmailKind::VoteConfirmation.as_str())
    .bind(EmailKind::WaitlistConfirmation.as_str())
    .bind(db::time::to_micros(since))
    .fetch_one(&mut *tx)
    .await?;
    Ok(queued < CONFIRMATIONS_PER_WINDOW)
}

/// Queues an email. Call it inside the transaction of the change the email reports, so
/// both commit or neither does. With a `dedupe_key` that is already queued, nothing is
/// added and the result is `None`.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn enqueue(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    email: &Email,
    dedupe_key: Option<&str>,
) -> Result<Option<OutboxId>, OutboxError> {
    insert(conn, clock, email, dedupe_key, None).await
}

/// Queues an email that carries a secret, such as a login link: it is not sent after
/// `expires_at`, and its bodies are blanked once it is sent or failed. A `dedupe_key`
/// works as in [`enqueue`].
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn enqueue_expiring(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    email: &Email,
    dedupe_key: Option<&str>,
    expires_at: Timestamp,
) -> Result<Option<OutboxId>, OutboxError> {
    insert(conn, clock, email, dedupe_key, Some(expires_at)).await
}

async fn insert(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    email: &Email,
    dedupe_key: Option<&str>,
    expires_at: Option<Timestamp>,
) -> Result<Option<OutboxId>, OutboxError> {
    let now = db::time::to_micros(clock.now());
    let id = sqlx::query_scalar!(
        r#"INSERT INTO email_outbox (dedupe_key, kind, to_address, subject, text_body, html_body,
            list_unsubscribe, reply_to, cc_address, next_attempt_at, created_at, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $11,
            timestamptz 'epoch' + $9::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $9::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $10::bigint * interval '1 microsecond')
        ON CONFLICT (dedupe_key) DO NOTHING
        RETURNING id"#,
        dedupe_key,
        email.kind.as_str(),
        email.to,
        email.subject,
        email.text,
        email.html,
        email.list_unsubscribe,
        email.reply_to,
        now,
        expires_at.map(db::time::to_micros),
        email.cc,
    )
    .fetch_optional(conn)
    .await?;
    Ok(id.map(OutboxId))
}

/// Which of `keys` are already used as a dedupe key, sent or not.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn queued_keys(
    conn: &mut PgConnection,
    keys: &[String],
) -> Result<Vec<String>, OutboxError> {
    let found = sqlx::query_scalar!(
        r#"SELECT dedupe_key AS "key!" FROM email_outbox WHERE dedupe_key = ANY($1)"#,
        keys,
    )
    .fetch_all(conn)
    .await?;
    Ok(found)
}

/// Deletes the email queued with `dedupe_key` if it has not been sent, so the key can be
/// queued again with new content. Returns whether one was deleted. An email being sent
/// right now is waited for and then kept.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn withdraw_unsent(
    conn: &mut PgConnection,
    dedupe_key: &str,
) -> Result<bool, OutboxError> {
    let deleted = sqlx::query!(
        "DELETE FROM email_outbox WHERE dedupe_key = $1 AND status <> 'sent'",
        dedupe_key,
    )
    .execute(conn)
    .await?
    .rows_affected();
    Ok(deleted > 0)
}

/// [`withdraw_unsent`] for every email whose dedupe key starts with `prefix`. Returns how
/// many were deleted.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn withdraw_unsent_prefixed(
    conn: &mut PgConnection,
    prefix: &str,
) -> Result<u64, OutboxError> {
    Ok(sqlx::query!(
        "DELETE FROM email_outbox WHERE starts_with(dedupe_key, $1) AND status <> 'sent'",
        prefix,
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// Deletes every email to `email`, copied to it or with replies going to it, sent or not
/// (F12). An email being sent right now is waited for and then deleted.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn forget_address(conn: &mut PgConnection, email: &str) -> Result<u64, OutboxError> {
    Ok(sqlx::query!(
        "DELETE FROM email_outbox WHERE lower(to_address) = lower($1) OR lower(reply_to) = lower($1)
            OR lower(cc_address) = lower($1)",
        email,
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// Deletes the emails of `kind` that were sent or failed for good.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn delete_finished(conn: &mut PgConnection, kind: EmailKind) -> Result<u64, OutboxError> {
    Ok(sqlx::query!(
        "DELETE FROM email_outbox WHERE kind = $1 AND status IN ('sent', 'failed')",
        kind.as_str(),
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// Deletes the emails sent or failed for good at least [`RETENTION`] ago, bodies and
/// addresses with them. Pending emails stay, however old.
///
/// # Errors
/// [`OutboxError::Db`].
pub async fn delete_retired(
    conn: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<u64, OutboxError> {
    let cutoff = clock.now().checked_sub(RETENTION).unwrap_or(Timestamp::MIN);
    Ok(sqlx::query!(
        "DELETE FROM email_outbox WHERE status <> 'pending'
            AND coalesce(sent_at, failed_at, next_attempt_at)
                <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'",
        db::time::to_micros(cutoff),
    )
    .execute(conn)
    .await?
    .rows_affected())
}

struct Due {
    id: i64,
    message_id: String,
    kind: String,
    to_address: String,
    subject: String,
    text_body: String,
    html_body: String,
    list_unsubscribe: Option<String>,
    reply_to: Option<String>,
    cc_address: Option<String>,
    attempts: i32,
    expired: bool,
}

enum Outcome {
    Sent,
    Retry(Timestamp, String),
    Failed(String),
    /// A secret link that ran out before the email went: expected, not an error.
    Expired,
}

/// Sends up to `batch` due emails, oldest first. Each email is locked with
/// `FOR UPDATE SKIP LOCKED` in its own transaction while it is sent, so several workers
/// never send the same email, and a crash re-sends at most the one email in flight, with
/// the same Message-ID. Pass a connection outside any transaction: inside one, the row
/// locks last until the outer commit.
///
/// # Errors
/// [`OutboxError`] when the database fails; send failures are recorded on the row instead.
pub async fn send_pending(
    conn: &mut PgConnection,
    sender: &dyn EmailSender,
    clock: &dyn Clock,
    batch: u32,
) -> Result<SendReport, OutboxError> {
    let mut report = SendReport::default();
    for _ in 0..batch {
        let now = clock.now();
        let mut tx = conn.begin().await?;
        sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
            .execute(&mut *tx)
            .await?;
        let Some(due) = sqlx::query_as!(
            Due,
            r#"SELECT id, message_id::text AS "message_id!", kind, to_address, subject,
                text_body, html_body, list_unsubscribe, reply_to, cc_address, attempts,
                coalesce(expires_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond',
                    false) AS "expired!"
            FROM email_outbox
            WHERE status = 'pending'
                AND next_attempt_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
                AND (kind <> 'order_confirmation' OR dedupe_key IS NULL
                    OR dedupe_key !~ '^order-confirmation:[0-9]+$'
                    OR EXISTS (
                        SELECT 1 FROM "order" o
                        WHERE o.id = substring(email_outbox.dedupe_key from '^order-confirmation:([0-9]+)$')::bigint
                        FOR KEY SHARE OF o SKIP LOCKED
                    ))
            ORDER BY next_attempt_at, id
            LIMIT 1
            FOR UPDATE SKIP LOCKED"#,
            db::time::to_micros(now),
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            break;
        };
        let id = due.id;
        let attempts = due.attempts.saturating_add(1);
        // A stock notice follows the drop's current deadline. Secret links keep their original expiry.
        let expired = (due.expired && due.kind != EmailKind::WaitlistNotice.as_str())
            || !crate::waitlist::still_due(&mut tx, id, &due.kind, now).await?;
        let outcome = match outgoing(due, now) {
            Ok(_) if expired => Outcome::Expired,
            Ok(email) => match sender.send(&email).await {
                Ok(()) => Outcome::Sent,
                Err(SendError::Transient(error)) => match retry_at(now, attempts) {
                    Some(at) => Outcome::Retry(at, error),
                    None => Outcome::Failed(error),
                },
                Err(SendError::Permanent(error)) => Outcome::Failed(error),
            },
            Err(error) => Outcome::Failed(error.to_string()),
        };
        match outcome {
            Outcome::Sent => {
                sqlx::query!(
                    r#"UPDATE email_outbox SET status = 'sent', attempts = $2, last_error = NULL,
                        text_body = CASE WHEN expires_at IS NULL THEN text_body ELSE '' END,
                        html_body = CASE WHEN expires_at IS NULL THEN html_body ELSE '' END,
                        sent_at = timestamptz 'epoch' + $3::bigint * interval '1 microsecond'
                    WHERE id = $1"#,
                    id,
                    attempts,
                    db::time::to_micros(now),
                )
                .execute(&mut *tx)
                .await?;
                report.sent += 1;
            }
            Outcome::Retry(at, error) => {
                tracing::warn!(outbox_id = id, attempts, "email not sent, will retry");
                sqlx::query!(
                    r#"UPDATE email_outbox SET attempts = $2, last_error = $3,
                        next_attempt_at = timestamptz 'epoch' + $4::bigint * interval '1 microsecond'
                    WHERE id = $1"#,
                    id,
                    attempts,
                    truncate(&error),
                    db::time::to_micros(at),
                )
                .execute(&mut *tx)
                .await?;
                report.retrying += 1;
            }
            outcome @ (Outcome::Failed(_) | Outcome::Expired) => {
                let error = if let Outcome::Failed(error) = outcome {
                    tracing::error!(outbox_id = id, attempts, "email failed for good");
                    error
                } else {
                    tracing::info!(outbox_id = id, "email expired before it was sent");
                    "expired before it was sent".to_owned()
                };
                sqlx::query!(
                    r#"UPDATE email_outbox SET status = 'failed', attempts = $2, last_error = $3,
                        text_body = CASE WHEN expires_at IS NULL THEN text_body ELSE '' END,
                        html_body = CASE WHEN expires_at IS NULL THEN html_body ELSE '' END,
                        failed_at = timestamptz 'epoch' + $4::bigint * interval '1 microsecond'
                    WHERE id = $1"#,
                    id,
                    attempts,
                    truncate(&error),
                    db::time::to_micros(now),
                )
                .execute(&mut *tx)
                .await?;
                report.failed += 1;
            }
        }
        tx.commit().await?;
    }
    Ok(report)
}

/// When to try again after `attempts` failed tries, or `None` when that was the last.
#[must_use]
pub fn retry_at(now: Timestamp, attempts: i32) -> Option<Timestamp> {
    if attempts >= MAX_ATTEMPTS {
        return None;
    }
    let index = usize::try_from(attempts.saturating_sub(1)).ok()?;
    let wait = BACKOFF.get(index).copied()?;
    now.checked_add(wait).ok()
}

fn outgoing(due: Due, now: Timestamp) -> Result<OutgoingEmail, OutboxError> {
    let kind = EmailKind::parse(&due.kind).ok_or_else(|| OutboxError::Corrupt {
        id: due.id,
        what: format!("unknown kind {}", due.kind),
    })?;
    Ok(OutgoingEmail {
        id: due.message_id,
        date: now,
        email: Email {
            kind,
            to: due.to_address,
            subject: due.subject,
            text: due.text_body,
            html: due.html_body,
            list_unsubscribe: due.list_unsubscribe,
            reply_to: due.reply_to,
            cc: due.cc_address,
        },
    })
}

fn truncate(error: &str) -> String {
    error
        .chars()
        .filter(|c| *c != '\0')
        .take(MAX_ERROR_LEN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_stops_after_the_last_attempt() {
        let now: Timestamp = "2026-12-05T10:00:00Z".parse().unwrap();
        let waits: Vec<i64> = (1..MAX_ATTEMPTS)
            .map(|attempts| {
                retry_at(now, attempts)
                    .expect("retry")
                    .duration_since(now)
                    .as_mins()
            })
            .collect();
        assert_eq!(waits, [1, 5, 15, 60, 180, 360, 720]);
        assert_eq!(retry_at(now, MAX_ATTEMPTS), None);
        assert_eq!(retry_at(now, 0), None);
        assert_eq!(usize::try_from(MAX_ATTEMPTS - 1).ok(), Some(BACKOFF.len()));
    }

    #[test]
    fn long_errors_are_cut() {
        assert_eq!(truncate(&"é".repeat(5000)).chars().count(), MAX_ERROR_LEN);
        assert_eq!(truncate("kort"), "kort");
        assert_eq!(truncate("a\0b"), "ab");
    }
}
