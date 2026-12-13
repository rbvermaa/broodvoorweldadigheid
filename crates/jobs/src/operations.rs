use db::audit::{self, Actor, Entry};
use db::time::{from_micros, to_micros};
use domain::{Clock, OrderId};
use jiff::{SignedDuration, Timestamp};
use sqlx::{Acquire, PgConnection};

use crate::{Error, OrderEmails, order_emails};

#[derive(Debug, Default)]
pub struct Overview {
    pub missing: Vec<OrderId>,
    pub failed: Vec<OrderId>,
    pub delayed: Vec<OrderId>,
    pub other_failures: i64,
    pub unresolved: Vec<OrderId>,
    pub stalled: Vec<OrderId>,
    pub backup: Option<Timestamp>,
}

impl Overview {
    #[must_use]
    pub fn issues(&self) -> usize {
        self.missing.len()
            + self.failed.len()
            + self.delayed.len()
            + self.payment_issues()
            + usize::try_from(self.other_failures).unwrap_or_default()
    }

    fn payment_issues(&self) -> usize {
        self.unresolved.len() + self.stalled.len()
    }

    #[must_use]
    pub fn stale(&self, now: Timestamp) -> bool {
        self.backup
            .is_none_or(|last| now.duration_since(last) > SignedDuration::from_hours(26))
    }
}

/// # Errors
/// A database error or invalid timestamp.
pub async fn overview(conn: &mut PgConnection, clock: &dyn Clock) -> Result<Overview, Error> {
    let now = to_micros(clock.now());
    let meta = sqlx::query!(
        r#"SELECT (extract(epoch FROM last_backup_at) * 1000000)::bigint AS backup,
           (SELECT count(*) FROM email_outbox
            WHERE kind <> 'order_confirmation' AND
              ((status='failed' AND last_error IS DISTINCT FROM 'expired before it was sent') OR (status='pending' AND created_at <=
                timestamptz 'epoch' + $1::bigint * interval '1 microsecond' - interval '15 minutes'))) AS "other!"
           FROM company"#, now
    ).fetch_one(&mut *conn).await?;
    let mut result = Overview {
        backup: meta
            .backup
            .map(from_micros)
            .transpose()
            .map_err(orders::Error::from)?,
        other_failures: meta.other,
        unresolved: orders::unresolved_payments(conn, clock).await?,
        stalled: orders::stalled_checkouts(conn, clock).await?,
        ..Overview::default()
    };
    let rows = sqlx::query!(
        r#"WITH t AS (SELECT timestamptz 'epoch' + $1::bigint * interval '1 microsecond' AS at)
        SELECT id AS "id!", mail_status FROM outstanding_confirmation, t
        WHERE ends_at > t.at AND created_at >= t.at - interval '30 days'
        AND (mail_status IS DISTINCT FROM 'pending' OR queued_at <= t.at - interval '15 minutes')
        ORDER BY ends_at, id"#,
        now
    )
    .fetch_all(conn)
    .await?;
    for row in rows {
        let target = match row.mail_status.as_deref() {
            Some("failed") => &mut result.failed,
            Some("pending") => &mut result.delayed,
            _ => &mut result.missing,
        };
        target.push(OrderId::new(row.id));
    }
    Ok(result)
}

/// # Errors
/// A database or email composition error rolls back the entire replacement.
pub async fn retry(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    emails: &OrderEmails,
    order: OrderId,
    actor: Actor,
) -> Result<bool, order_emails::EmailError> {
    let mut tx = conn.begin().await.map_err(orders::Error::from)?;
    let day = sqlx::query_scalar!(
        r#"SELECT d.status FROM bake_day d JOIN "order" o ON o.bake_day_id = d.id
        WHERE o.id = $1 FOR SHARE OF d"#,
        order.get(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(orders::Error::from)?;
    if day.is_none_or(|status| status == "cancelled") {
        return Ok(false);
    }
    sqlx::query_scalar!(
        r#"SELECT id FROM "order" WHERE id=$1 FOR UPDATE"#,
        order.get()
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(orders::Error::from)?;
    let now = clock.now();
    let mode = sqlx::query_scalar!(
        r#"WITH t AS (SELECT timestamptz 'epoch' + $2::bigint * interval '1 microsecond' AS at)
        SELECT payment_mode AS "mode!" FROM outstanding_confirmation, t
        WHERE id=$1 AND ends_at > t.at AND created_at >= t.at - interval '30 days'
        AND (mail_status IS NULL OR mail_status = 'failed')"#,
        order.get(),
        to_micros(now)
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(orders::Error::from)?;
    let Some(mode) = mode else { return Ok(false) };
    sqlx::query!(
        "DELETE FROM email_outbox WHERE dedupe_key=$1 AND status='failed'",
        order_emails::confirmation_key(order)
    )
    .execute(&mut *tx)
    .await
    .map_err(orders::Error::from)?;
    let queued = if mode == "on_account" {
        order_emails::enqueue_on_account_confirmation(&mut tx, clock, emails, order).await?
    } else {
        let saved = orders::donations::renew_unsent_choice(&mut tx, order, now).await?;
        order_emails::enqueue_confirmation(&mut tx, clock, emails, order, saved.as_ref()).await?
    };
    if queued.is_none() {
        return Ok(false);
    }
    audit::record(
        &mut tx,
        &Entry {
            entity: "order",
            entity_id: order.get(),
            action: "confirmation_requeued",
            before: None,
            after: None,
            actor,
            at: now,
        },
    )
    .await
    .map_err(orders::Error::from)?;
    tx.commit().await.map_err(orders::Error::from)?;
    Ok(true)
}

/// Queue one summary for each active owner during the 06:00 hour in Amsterdam.
///
/// # Errors
/// A database or email composition error.
pub async fn morning(
    conn: &mut PgConnection,
    clock: &dyn Clock,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let local = clock.now_in_bakery();
    if local.hour() != 6 {
        return Ok(());
    }
    let owners = sqlx::query!(
        "SELECT id, email FROM staff_user WHERE role='owner' AND active AND email IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM email_outbox WHERE dedupe_key = $1 || staff_user.id::text)",
        format!("daily:{}:", local.date())
    )
    .fetch_all(&mut *conn)
    .await?;
    if owners.is_empty() {
        return Ok(());
    }
    let report = overview(conn, clock).await?;
    let english = i18n::Translator::english()?;
    let company = notify::Company::load(conn).await?;
    let composer = notify::Composer::new(&english, &company);
    let counts = sqlx::query!(
        r#"WITH t AS (SELECT timestamptz 'epoch' + $1::bigint * interval '1 microsecond' AS at)
        SELECT (SELECT count(*) FROM "order", t WHERE status='pending_payment' AND hold_expires_at>t.at) AS "unpaid!",
               (SELECT count(*) FROM bake_day, t WHERE status='draft' AND online_ordering AND opens_at<=t.at AND cutoff_at>t.at) AS "missed!""#,
        to_micros(clock.now())
    ).fetch_one(&mut *conn).await?;
    let failed = orders::failed_webhooks_yesterday(conn, clock).await?;
    let mut args = i18n::FluentArgs::new();
    args.set("unpaid", counts.unpaid.to_string());
    args.set("missed", counts.missed.to_string());
    args.set("failed", failed.to_string());
    args.set("payments", report.payment_issues().to_string());
    args.set(
        "mail",
        (report.issues() - report.payment_issues()).to_string(),
    );
    let backup = match report.backup {
        Some(t) => domain::in_bakery_time(t).datetime().to_string(),
        None => english.t("ops-backup-unknown", None)?,
    };
    args.set("backup", backup);
    let text = english.t("ops-summary", Some(&args))?;
    for owner in owners {
        let Some(address) = owner.email else { continue };
        let email = composer.staff_daily(&address, &text)?;
        let key = format!("daily:{}:{}", local.date(), owner.id);
        notify::enqueue(conn, clock, &email, Some(&key)).await?;
    }
    Ok(())
}
