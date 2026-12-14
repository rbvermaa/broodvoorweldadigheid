use std::collections::BTreeMap;

use db::audit::{self, Actor, Entry};
use db::time::{from_epoch_days, to_epoch_days, to_micros};
use domain::{CharityId, Clock, DonationAllocationId, Money};
use jiff::{Timestamp, civil::Date};
use sqlx::{Acquire, PgConnection};

use super::{Settlement, settlements, total};
use crate::{Error, facts};

pub struct Attention {
    pub transfers: u32,
    pub total: Money,
    pub overdue: u32,
}

/// # Errors
/// Returns an error if balances cannot be read or added.
pub async fn attention(conn: &mut PgConnection, now: Timestamp) -> Result<Attention, Error> {
    let today = crate::period::local_date(now);
    let rows = facts::donations(conn, None, Some(today)).await?;
    let overdue = sqlx::query_scalar!(
        r#"SELECT id FROM donation_allocation
        WHERE status = 'saved' AND choose_by <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'"#,
        to_micros(now)
    ).fetch_all(conn).await?.into_iter().collect::<std::collections::BTreeSet<_>>();
    let mut due = BTreeMap::new();
    let mut tasks = Attention {
        transfers: 0,
        total: Money::ZERO,
        overdue: 0,
    };
    for row in rows {
        if let Some(charity) = row.charity {
            let amount = due.entry(charity).or_insert(Money::ZERO);
            *amount = amount.checked_add(row.net()?.checked_sub(row.settled()?)?)?;
        } else if overdue.contains(&row.id.get()) && row.net()? > Money::ZERO {
            tasks.overdue += 1;
        }
    }
    for amount in due.values().filter(|&&m| m > Money::ZERO) {
        tasks.total = tasks.total.checked_add(*amount)?;
        tasks.transfers += 1;
    }
    Ok(tasks)
}

pub struct Prepared {
    pub id: i64,
    pub up_to: Date,
    pub amount: Money,
    pub changed: bool,
    pub(super) items: Vec<Settlement>,
}

pub(super) async fn lock(conn: &mut PgConnection, charity: CharityId) -> Result<(), Error> {
    sqlx::query_scalar!(
        "SELECT id FROM charity WHERE id = $1 FOR NO KEY UPDATE",
        charity.get()
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    sqlx::query_scalar!(
        "SELECT id FROM donation_allocation WHERE charity_id = $1 ORDER BY id FOR UPDATE",
        charity.get()
    )
    .fetch_all(conn)
    .await?;
    Ok(())
}

pub(super) async fn current(
    conn: &mut PgConnection,
    charity: CharityId,
    up_to: Date,
) -> Result<Vec<Settlement>, Error> {
    let facts = facts::donations(conn, None, Some(up_to)).await?;
    settlements(&facts, charity, up_to)
}

/// # Errors
/// Returns an error if the saved transfer or current balance cannot be read.
pub async fn prepared(
    conn: &mut PgConnection,
    charity: CharityId,
) -> Result<Option<Prepared>, Error> {
    let rows = sqlx::query!(
        r#"SELECT p.id, (p.up_to - date 'epoch') AS "day!", p.amount_cents,
            a.allocation_id, a.paid_cents, a.refunded_cents
        FROM prepared_transfer p JOIN prepared_transfer_allocation a ON a.prepared_id = p.id
        WHERE p.charity_id = $1 ORDER BY a.allocation_id"#,
        charity.get()
    )
    .fetch_all(&mut *conn)
    .await?;
    let Some(head) = rows.first() else {
        return Ok(None);
    };
    let up_to = from_epoch_days(head.day)?;
    let items: Vec<_> = rows
        .iter()
        .map(|r| Settlement {
            allocation: DonationAllocationId::new(r.allocation_id),
            paid: Money::from_cents(r.paid_cents),
            refunded: Money::from_cents(r.refunded_cents),
        })
        .collect();
    let amount = Money::from_cents(head.amount_cents);
    if total(&items)? != amount {
        return Err(Error::Corrupt("prepared transfer amount".to_owned()));
    }
    Ok(Some(Prepared {
        id: head.id,
        up_to,
        amount,
        changed: items != current(conn, charity, up_to).await?,
        items,
    }))
}

/// # Errors
/// Rejects a second preparation, nonpositive balances or an amount that changed.
pub async fn prepare(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    actor: Actor,
    charity: CharityId,
    up_to: Date,
    amount: Money,
) -> Result<i64, Error> {
    let mut tx = conn.begin().await?;
    lock(&mut tx, charity).await?;
    let items = current(&mut tx, charity, up_to).await?;
    let due = total(&items)?;
    if due <= Money::ZERO {
        return Err(Error::NothingToTransfer { due });
    }
    if due != amount {
        return Err(Error::AmountMismatch { due });
    }
    let now = clock.now();
    let id =
        sqlx::query_scalar!(
        "INSERT INTO prepared_transfer (charity_id, up_to, amount_cents, prepared_at, prepared_by)
        VALUES ($1, date 'epoch' + $2::integer, $3,
            timestamptz 'epoch' + $4::bigint * interval '1 microsecond', $5)
        ON CONFLICT (charity_id) DO NOTHING RETURNING id",
        charity.get(), to_epoch_days(up_to), amount.cents(), to_micros(now), actor.to_db()
    )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::InUse)?;
    let allocations: Vec<i64> = items.iter().map(|s| s.allocation.get()).collect();
    let paid: Vec<i64> = items.iter().map(|s| s.paid.cents()).collect();
    let refunded: Vec<i64> = items.iter().map(|s| s.refunded.cents()).collect();
    sqlx::query!(
        "INSERT INTO prepared_transfer_allocation (prepared_id, allocation_id, paid_cents, refunded_cents)
        SELECT $1, * FROM unnest($2::bigint[], $3::bigint[], $4::bigint[])",
        id, &allocations, &paid, &refunded
    ).execute(&mut *tx).await?;
    audit::record(
        &mut tx,
        &Entry {
            entity: "prepared_transfer",
            entity_id: id,
            action: "prepared",
            before: None,
            after: Some(
                serde_json::json!({"charity_id": charity.get(), "amount_cents": amount.cents(),
            "up_to": up_to.to_string(), "allocations": allocations}),
            ),
            actor,
            at: now,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub(super) async fn remove(
    conn: &mut PgConnection,
    charity: CharityId,
    id: i64,
) -> Result<(), Error> {
    let result = sqlx::query!(
        "DELETE FROM prepared_transfer WHERE id = $1 AND charity_id = $2",
        id,
        charity.get()
    )
    .execute(conn)
    .await?;
    if result.rows_affected() != 1 {
        return Err(Error::InUse);
    }
    Ok(())
}

/// # Errors
/// Rejects a missing or superseded preparation.
pub async fn discard(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    actor: Actor,
    charity: CharityId,
    id: i64,
) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    lock(&mut tx, charity).await?;
    remove(&mut tx, charity, id).await?;
    audit::record(
        &mut tx,
        &Entry {
            entity: "prepared_transfer",
            entity_id: id,
            action: "discarded",
            before: Some(serde_json::json!({"charity_id": charity.get()})),
            after: None,
            actor,
            at: clock.now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(())
}
