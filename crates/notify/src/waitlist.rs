//! One notification for one sold-out product on one drop (F3, F9a, F12).

use std::collections::btree_map::{BTreeMap, Entry};

use db::time::{from_epoch_days, from_micros, to_micros};
use domain::{BakeDayId, Clock, ProductId};
use i18n::Translator;
use jiff::{SignedDuration, Timestamp, civil::Date};
use sqlx::{Acquire, PgConnection};

use crate::subscribers::{CONFIRM_VALID, Links, RESEND_AFTER, SubscriberError, parse_address};
use crate::token::{new_token, token_hash};
use crate::{Company, Composer, EmailKind, outbox};

const OFFER_WINDOW: SignedDuration = SignedDuration::from_mins(15);

pub struct Item {
    pub product: String,
    pub date: Date,
    cutoff: Timestamp,
}

fn invalid(error: db::time::OutOfRange) -> SubscriberError {
    SubscriberError::Corrupt(error.to_string())
}

// Keep the switch locked until the signup or notification has been stored.
async fn enabled(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!("SELECT waitlist_enabled FROM company WHERE id = 1 FOR SHARE")
        .fetch_one(conn)
        .await
}

/// # Errors
/// If the drop cannot be read.
pub async fn sold_out(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    day: BakeDayId,
    product: ProductId,
) -> Result<Option<Item>, SubscriberError> {
    sqlx::query!(
        r#"SELECT p.name_nl, d.date - date 'epoch' AS "date!",
            (extract(epoch FROM d.cutoff_at) * 1000000)::bigint AS "cutoff!"
        FROM bake_day d CROSS JOIN product p
        WHERE d.id = $1 AND p.id = $2 AND waitlist_stock(d.id, p.id,
            timestamptz 'epoch' + $3::bigint * interval '1 microsecond') = 0"#,
        day.get(),
        product.get(),
        to_micros(clock.now()),
    )
    .fetch_optional(conn)
    .await?
    .map(|r| {
        Ok(Item {
            product: r.name_nl,
            date: from_epoch_days(r.date).map_err(invalid)?,
            cutoff: from_micros(r.cutoff).map_err(invalid)?,
        })
    })
    .transpose()
}

/// # Errors
/// Invalid address, database error or failure to compose the email.
pub async fn subscribe(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    composer: &Composer<'_>,
    links: &Links,
    day: BakeDayId,
    product: ProductId,
    raw: &str,
) -> Result<(), SubscriberError> {
    let email = parse_address(raw)?;
    let mut tx = conn.begin().await?;
    if !enabled(&mut tx).await? {
        tx.commit().await?;
        return Ok(());
    }
    let Some(item) = sold_out(&mut tx, clock, day, product).await? else {
        tx.rollback().await?;
        return Ok(());
    };
    if !outbox::confirmation_fits(&mut tx, clock).await? {
        tx.rollback().await?;
        return Ok(());
    }
    let now = clock.now();
    let (confirm, confirm_hash) = new_token();
    let (leave, leave_hash) = new_token();
    let Some(id) = sqlx::query_scalar!(
        "INSERT INTO waitlist (bake_day_id, product_id, email, created_at, confirm_hash, leave_hash)
        VALUES ($1, $2, $3, timestamptz 'epoch' + $4::bigint * interval '1 microsecond', $5, $6)
        ON CONFLICT (bake_day_id, product_id, lower(email)) DO UPDATE
        SET created_at = excluded.created_at, confirm_hash = excluded.confirm_hash,
            leave_hash = excluded.leave_hash
        WHERE waitlist.confirmed_at IS NULL AND waitlist.created_at <=
            timestamptz 'epoch' + $7::bigint * interval '1 microsecond'
        RETURNING id",
        day.get(), product.get(), email, to_micros(now), confirm_hash, leave_hash,
        to_micros(now.checked_sub(RESEND_AFTER).unwrap_or(now)),
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        tx.rollback().await?;
        return Ok(());
    };
    let mail = composer.waitlist_confirmation(
        &email,
        &item.product,
        item.date,
        &links.waitlist_confirm(&confirm),
        &links.waitlist_leave(&leave),
    )?;
    let expires = now
        .checked_add(CONFIRM_VALID)
        .unwrap_or(now)
        .min(item.cutoff);
    let queued = outbox::enqueue_expiring(&mut tx, clock, &mail, None, expires).await?;
    sqlx::query!(
        "UPDATE waitlist SET confirmation_id = $2 WHERE id = $1",
        id,
        queued.map(crate::OutboxId::get)
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// # Errors
/// If the confirmation cannot be saved.
pub async fn confirm(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    token: &str,
) -> Result<bool, SubscriberError> {
    let Some(hash) = token_hash(token) else {
        return Ok(false);
    };
    let now = clock.now();
    Ok(sqlx::query!(
        "UPDATE waitlist SET confirm_hash = NULL,
            confirmed_at = timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        WHERE confirm_hash = $1 AND created_at > timestamptz 'epoch' + $3::bigint * interval '1 microsecond'
            AND EXISTS (SELECT FROM email_outbox e WHERE e.id = waitlist.confirmation_id
                AND e.expires_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond')
            AND waitlist_stock(bake_day_id, product_id,
                timestamptz 'epoch' + $2::bigint * interval '1 microsecond') IS NOT NULL",
        hash, to_micros(now), to_micros(now.checked_sub(CONFIRM_VALID).unwrap_or(now)),
    ).execute(conn).await?.rows_affected() == 1)
}

/// # Errors
/// If the signup cannot be removed.
pub async fn unsubscribe(conn: &mut PgConnection, token: &str) -> Result<bool, SubscriberError> {
    let Some(hash) = token_hash(token) else {
        return Ok(false);
    };
    Ok(
        sqlx::query!("DELETE FROM waitlist WHERE leave_hash = $1", hash)
            .execute(conn)
            .await?
            .rows_affected()
            == 1,
    )
}

async fn cleanup(conn: &mut PgConnection, now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "DELETE FROM waitlist_dispatch d USING email_outbox e
        WHERE e.id = d.notice_id AND (e.status = 'failed'
            OR e.sent_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond')",
        since(now),
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM waitlist w USING bake_day d, company c WHERE w.bake_day_id = d.id AND (
            NOT c.waitlist_enabled OR d.status <> 'open' OR
            d.cutoff_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond' OR
            (w.confirmed_at IS NULL AND w.created_at <=
                timestamptz 'epoch' + $2::bigint * interval '1 microsecond'))",
        to_micros(now),
        to_micros(now.checked_sub(CONFIRM_VALID).unwrap_or(now)),
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM email_outbox e WHERE e.status = 'pending' AND
            ((e.kind = 'waitlist_confirmation' AND NOT EXISTS (
                SELECT FROM waitlist WHERE confirmation_id = e.id))
            OR (e.kind = 'waitlist_notice' AND NOT EXISTS (
                SELECT FROM waitlist WHERE notice_id = e.id)))"
    )
    .execute(conn)
    .await?;
    Ok(())
}

fn since(now: Timestamp) -> i64 {
    to_micros(now.checked_sub(OFFER_WINDOW).unwrap_or(now))
}

async fn free_pickups(
    conn: &mut PgConnection,
    day: i64,
    now: Timestamp,
    before: Option<i64>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT coalesce(sum(greatest(0, coalesce(s.max_orders, 2147483647)
            - (SELECT count(*) FROM "order" o WHERE o.pickup_slot_id = s.id
                AND (o.status IN ('paid', 'confirmed', 'picked_up')
                    OR (o.status = 'pending_payment' AND o.hold_expires_at >
                        timestamptz 'epoch' + $2::bigint * interval '1 microsecond'))))), 0)::bigint
            - (SELECT count(*) FROM waitlist_dispatch w JOIN email_outbox e ON w.notice_id = e.id
                WHERE w.bake_day_id = $1 AND (
                    (e.status = 'pending' AND ($3::bigint IS NULL OR w.notice_id < $3))
                    OR e.sent_at > timestamptz 'epoch' + $4::bigint * interval '1 microsecond'))
                AS "free!"
        FROM pickup_slot s WHERE s.bake_day_id = $1"#,
        day,
        to_micros(now),
        before,
        since(now),
    )
    .fetch_one(conn)
    .await
}

/// # Errors
/// If a signup cannot be read or an email cannot be prepared.
pub async fn tick(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    dutch: &Translator,
    links: &Links,
) -> Result<usize, SubscriberError> {
    let now = clock.now();
    cleanup(conn, now).await?;
    let mut tx = conn.begin().await?;
    if !enabled(&mut tx).await? {
        tx.commit().await?;
        return Ok(0);
    }
    let waiting = sqlx::query!(
        "SELECT id FROM waitlist WHERE confirmed_at IS NOT NULL AND notice_id IS NULL
            ORDER BY id FOR UPDATE"
    )
    .fetch_all(&mut *tx)
    .await?;
    if waiting.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }
    let rows = sqlx::query!(
        r#"WITH fifo AS (
            SELECT w.*, row_number() OVER (PARTITION BY bake_day_id, product_id
                ORDER BY confirmed_at, w.id) AS position
            FROM waitlist w WHERE w.confirmed_at IS NOT NULL AND w.notice_id IS NULL
        )
        SELECT w.id AS "id!", w.email AS "email!", d.id AS day_id, p.id AS product_id,
            p.name_nl, d.date - date 'epoch' AS "date!",
            (extract(epoch FROM d.cutoff_at) * 1000000)::bigint AS "cutoff!"
        FROM fifo w JOIN bake_day d ON d.id = w.bake_day_id JOIN product p ON p.id = w.product_id
        WHERE w.position <= waitlist_stock(d.id, p.id,
            timestamptz 'epoch' + $1::bigint * interval '1 microsecond') - (
                SELECT count(*) FROM waitlist_dispatch sent JOIN email_outbox e ON sent.notice_id = e.id
                WHERE sent.bake_day_id = d.id AND sent.product_id = p.id AND (e.status = 'pending'
                    OR e.sent_at > timestamptz 'epoch' + $2::bigint * interval '1 microsecond'))
        ORDER BY w.confirmed_at, w.id"#,
        to_micros(now),
        since(now),
    )
    .fetch_all(&mut *tx)
    .await?;
    let company = Company::load(&mut tx).await?;
    let composer = Composer::new(dutch, &company);
    let mut slots = BTreeMap::new();
    let mut count = 0;
    for row in &rows {
        let left = match slots.entry(row.day_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                entry.insert(free_pickups(&mut tx, row.day_id, now, None).await?)
            }
        };
        if *left <= 0 {
            continue;
        }
        *left -= 1;
        count += 1;
        let drop = links.drop_page(BakeDayId::new(row.day_id));
        let url = format!("{drop}#product-{}", row.product_id);
        let mail = composer.waitlist_notice(
            &row.email,
            &row.name_nl,
            from_epoch_days(row.date).map_err(invalid)?,
            &url,
        )?;
        let cutoff = from_micros(row.cutoff).map_err(invalid)?;
        let queued = outbox::enqueue_expiring(&mut tx, clock, &mail, None, cutoff).await?;
        sqlx::query!(
            "WITH assigned AS (
                UPDATE waitlist SET notice_id = $2 WHERE id = $1
                RETURNING notice_id, bake_day_id, product_id
            )
            INSERT INTO waitlist_dispatch (notice_id, bake_day_id, product_id)
            SELECT notice_id, bake_day_id, product_id FROM assigned WHERE notice_id IS NOT NULL",
            row.id,
            queued.map(crate::OutboxId::get)
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(count)
}

pub(crate) async fn still_due(
    conn: &mut PgConnection,
    id: i64,
    kind: &str,
    now: Timestamp,
) -> Result<bool, sqlx::Error> {
    if kind == EmailKind::WaitlistConfirmation.as_str() {
        return sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT FROM waitlist w WHERE w.confirmation_id = $1
                AND w.confirmed_at IS NULL AND waitlist_stock(w.bake_day_id, w.product_id,
                    timestamptz 'epoch' + $2::bigint * interval '1 microsecond') IS NOT NULL) AS "due!""#,
            id, to_micros(now),
        ).fetch_one(conn).await;
    }
    if kind != EmailKind::WaitlistNotice.as_str() {
        return Ok(true);
    }
    let day = sqlx::query_scalar!(
        r#"SELECT w.bake_day_id FROM waitlist w WHERE w.notice_id = $1
            AND waitlist_stock(w.bake_day_id, w.product_id,
                timestamptz 'epoch' + $2::bigint * interval '1 microsecond') > (
                SELECT count(*) FROM waitlist_dispatch other JOIN email_outbox e ON e.id = other.notice_id
                WHERE other.bake_day_id = w.bake_day_id AND other.product_id = w.product_id
                AND ((e.status = 'pending' AND other.notice_id < w.notice_id)
                    OR e.sent_at > timestamptz 'epoch' + $3::bigint * interval '1 microsecond')
            )"#,
        id,
        to_micros(now),
        since(now),
    )
    .fetch_optional(&mut *conn)
    .await?;
    let due = match day {
        Some(day) => free_pickups(conn, day, now, Some(id)).await? > 0,
        None => false,
    };
    if !due {
        sqlx::query!(
            "UPDATE waitlist SET notice_id = NULL WHERE notice_id = $1",
            id
        )
        .execute(conn)
        .await?;
    }
    Ok(due)
}
