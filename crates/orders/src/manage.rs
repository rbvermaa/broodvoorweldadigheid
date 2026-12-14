//! Back-office order management (F6): the order list of a bake day, moving the
//! ophaalmoment, marking picked up and cancelling. Every change writes an audit entry
//! with the staff member or customer as actor, in the same transaction.

use db::time::{from_micros, to_micros};
use domain::{
    BakeDayId, Clock, CustomerId, Money, OrderId, PickupLocationId, PickupSlotId, StaffUserId,
};
use jiff::Timestamp;
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::audit::{self, Actor, Entry};
use crate::checkout::{ensure_slot_room, lock_day, lock_slot};
use crate::holds;
use crate::order::{self, CancelReason, Order, OrderStatus};
use crate::payment::{Payment, PaymentRow, payment_from_row};

/// # Errors
/// A database error while looking up an exact order number or permitted address.
pub async fn lookup(
    conn: &mut PgConnection,
    query: &str,
    allow_email: bool,
) -> Result<Vec<(OrderId, order::OrderNumber)>, Error> {
    let number = query
        .split_once('-')
        .and_then(|(y, s)| Some((y.parse::<i16>().ok()?, s.parse::<i32>().ok()?)));
    let email = (allow_email && query.contains('@')).then(|| query.to_lowercase());
    if number.is_none() && email.is_none() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query!(
        r#"SELECT o.id, o.number_year, o.number_seq FROM "order" o
        JOIN customer c ON o.customer_id=c.id
        WHERE (o.number_year=$1 AND o.number_seq=$2)
           OR (c.erased_at IS NULL AND c.email=$3)
        ORDER BY o.number_year DESC, o.number_seq DESC LIMIT 8"#,
        number.map(|n| n.0),
        number.map(|n| n.1),
        email
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                OrderId::new(r.id),
                order::OrderNumber {
                    year: r.number_year,
                    seq: r.number_seq,
                },
            )
        })
        .collect())
}

/// Which orders of a bake day to list; `None` means any.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrderFilter {
    pub status: Option<OrderStatus>,
    pub location: Option<PickupLocationId>,
}

/// One row of the order list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayOrder {
    pub id: OrderId,
    pub number: order::OrderNumber,
    pub customer_name: String,
    /// The customer was erased (F12); `customer_name` is then a placeholder.
    pub customer_erased: bool,
    pub email: String,
    pub status: OrderStatus,
    pub cancel_reason: Option<CancelReason>,
    pub total: Money,
    pub pieces: u32,
    pub pickup_slot_id: PickupSlotId,
    pub pickup_starts: Timestamp,
    pub pickup_ends: Timestamp,
    pub location: String,
}

/// The orders of a bake day that match `filter`, by ophaalmoment, then order number.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn day_orders(
    conn: &mut PgConnection,
    day: BakeDayId,
    filter: &OrderFilter,
) -> Result<Vec<DayOrder>, Error> {
    let rows = sqlx::query!(
        r#"SELECT o.id, o.number_year, o.number_seq, o.customer_name,
            c.erased_at IS NOT NULL AS "customer_erased!", c.email, o.status,
            o.cancel_reason, o.total_cents, o.pickup_slot_id,
            (SELECT coalesce(sum(qty), 0) FROM order_line WHERE order_id = o.id)::bigint
                AS "pieces!",
            (extract(epoch FROM s.starts_at) * 1000000)::bigint AS "starts_us!",
            (extract(epoch FROM s.ends_at) * 1000000)::bigint AS "ends_us!",
            l.name AS location
        FROM "order" o
        JOIN customer c ON c.id = o.customer_id
        JOIN pickup_slot s ON s.id = o.pickup_slot_id
        JOIN pickup_location l ON l.id = s.location_id
        WHERE o.bake_day_id = $1
            AND ($2::text IS NULL OR o.status = $2)
            AND ($3::bigint IS NULL OR s.location_id = $3)
        ORDER BY s.starts_at, o.number_year, o.number_seq"#,
        day.get(),
        filter.status.map(OrderStatus::as_str),
        filter.location.map(PickupLocationId::get),
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(DayOrder {
                id: OrderId::new(row.id),
                number: order::OrderNumber {
                    year: row.number_year,
                    seq: row.number_seq,
                },
                customer_name: row.customer_name,
                customer_erased: row.customer_erased,
                email: row.email,
                status: OrderStatus::parse(&row.status)?,
                cancel_reason: row
                    .cancel_reason
                    .as_deref()
                    .map(CancelReason::parse)
                    .transpose()?,
                total: Money::from_cents(row.total_cents),
                pieces: u32::try_from(row.pieces)
                    .map_err(|_| Error::Corrupt(format!("pieces {}", row.pieces)))?,
                pickup_slot_id: PickupSlotId::new(row.pickup_slot_id),
                pickup_starts: from_micros(row.starts_us)?,
                pickup_ends: from_micros(row.ends_us)?,
                location: row.location,
            })
        })
        .collect()
}

/// Every payment recorded for an order, oldest first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn payments(conn: &mut PgConnection, id: OrderId) -> Result<Vec<Payment>, Error> {
    sqlx::query_as!(
        PaymentRow,
        r#"SELECT id, order_id, provider_payment_id, amount_cents, refunded_cents, refund_reason,
            (extract(epoch FROM received_at) * 1000000)::bigint AS "received_at_us!"
        FROM payment WHERE order_id = $1 AND status = 'paid' ORDER BY received_at, id"#,
        id.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(payment_from_row)
    .collect()
}

/// Whether the order is linked to a manual invoice; then only picking up may change it
/// (F11a).
///
/// # Errors
/// [`Error::NotFound`] or [`Error::Db`].
pub async fn invoiced(conn: &mut PgConnection, id: OrderId) -> Result<bool, Error> {
    sqlx::query_scalar!(
        r#"SELECT manual_invoice_id IS NOT NULL AS "invoiced!" FROM "order" WHERE id = $1"#,
        id.get()
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)
}

/// The order's bake day, locked `FOR SHARE` before the order row (ADR 0012).
async fn day_of(conn: &mut PgConnection, id: OrderId) -> Result<BakeDayId, Error> {
    sqlx::query_scalar!(r#"SELECT bake_day_id FROM "order" WHERE id = $1"#, id.get())
        .fetch_optional(conn)
        .await?
        .map(BakeDayId::new)
        .ok_or(Error::NotFound)
}

async fn lock_order(conn: &mut PgConnection, id: OrderId) -> Result<Order, Error> {
    sqlx::query_scalar!(
        r#"SELECT id FROM "order" WHERE id = $1 FOR UPDATE"#,
        id.get()
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    order::get(conn, id).await
}

const fn awaits_pickup(status: OrderStatus) -> bool {
    matches!(status, OrderStatus::Paid | OrderStatus::Confirmed)
}

/// Moves a paid or confirmed order to another pickup slot of its bake day, if that slot
/// has room. Staff may do this after the deadline too: the slot changes no quantities.
/// Moving to the slot the order already has changes nothing and writes no entry.
///
/// Locks the bake day, both slots by id, then the order (ADR 0012).
///
/// # Errors
/// [`Error::NotFound`]; [`Error::DayFinal`] when the bake day is done or cancelled;
/// [`Error::WrongStatus`] when the order is not paid or confirmed;
/// [`Error::Invoiced`]; [`Error::SlotNotOnDay`]; [`Error::SlotFull`].
pub async fn move_pickup(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    slot: PickupSlotId,
    staff: StaffUserId,
) -> Result<Order, Error> {
    move_pickup_if_changed(conn, clock, id, slot, staff)
        .await
        .map(|(order, _)| order)
}

/// Returns the order and whether its slot changed while locked.
///
/// # Errors
/// See [`move_pickup`].
pub async fn move_pickup_if_changed(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    slot: PickupSlotId,
    staff: StaffUserId,
) -> Result<(Order, bool), Error> {
    relocate(conn, clock, id, slot, Actor::Staff(staff)).await
}

/// Returns whether the slot changed. Queue the new pickup time in the same transaction.
///
/// # Errors
/// An unavailable order, a closed deadline, a full or invalid slot, or a database error.
pub async fn change_own_pickup(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    slot: PickupSlotId,
    customer: CustomerId,
) -> Result<bool, Error> {
    relocate(conn, clock, id, slot, Actor::Customer(customer))
        .await
        .map(|(_, changed)| changed)
}

async fn relocate(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    slot: PickupSlotId,
    actor: Actor,
) -> Result<(Order, bool), Error> {
    let mut tx = conn.begin().await?;
    let result = relocate_locked(&mut tx, clock, id, slot, actor).await;
    if result.is_ok() {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    result
}

async fn relocate_locked(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    slot: PickupSlotId,
    actor: Actor,
) -> Result<(Order, bool), Error> {
    let day = day_of(conn, id).await?;
    let facts = lock_day(conn, day).await?;
    let current = order::get(conn, id).await?;
    if let Actor::Customer(customer) = actor
        && (current.customer_id != customer
            || current.customer_erased
            || current.payment_mode != crate::PaymentMode::Online
            || current.channel != crate::Channel::Web
            || !sqlx::query_scalar!("SELECT pickup_changes FROM company FOR SHARE")
                .fetch_one(&mut *conn)
                .await?)
    {
        return Err(Error::NotFound);
    }
    let mut slots = vec![current.pickup_slot_id, slot];
    slots.sort_unstable();
    slots.dedup();
    let mut max_orders = None;
    for s in slots {
        let max = lock_slot(conn, day, s).await?;
        if s == slot {
            max_orders = max;
        }
    }
    let before = lock_order(conn, id).await?;
    if facts.status.is_final() {
        return Err(Error::DayFinal);
    }
    if !awaits_pickup(before.status) {
        return Err(Error::WrongStatus(before.status));
    }
    if invoiced(conn, id).await? {
        return Err(Error::Invoiced);
    }
    let now = clock.now();
    if let Actor::Customer(customer) = actor {
        if before.customer_id != customer
            || before.customer_erased
            || before.pickup_slot_id != current.pickup_slot_id
        {
            return Err(Error::NotFound);
        }
        if facts.status != bakedays::BakeDayStatus::Open || !facts.online_ordering
            || facts.cutoff_at.is_none_or(|cutoff| now >= cutoff)
            || !sqlx::query_scalar!(r#"SELECT bool_and(starts_at > timestamptz 'epoch' + $3::bigint * interval '1 microsecond') AS "future!"
                FROM pickup_slot WHERE id IN ($1, $2)"#, slot.get(), before.pickup_slot_id.get(), to_micros(now)).fetch_one(&mut *conn).await? {
            return Err(Error::PastDeadline);
        }
    }
    if before.pickup_slot_id == slot {
        return Ok((before, false));
    }
    ensure_slot_room(conn, slot, max_orders, now, Some(id)).await?;
    sqlx::query!(
        r#"UPDATE "order" SET pickup_slot_id = $2 WHERE id = $1"#,
        id.get(),
        slot.get(),
    )
    .execute(&mut *conn)
    .await?;
    let after = order::get(conn, id).await?;
    audit::record(
        conn,
        &Entry {
            entity: "order",
            entity_id: id.get(),
            action: "pickup_moved",
            before: Some(serde_json::json!({ "pickup_slot_id": before.pickup_slot_id.get() })),
            after: Some(serde_json::json!({ "pickup_slot_id": after.pickup_slot_id.get() })),
            actor,
            at: now,
        },
    )
    .await?;
    Ok((after, true))
}

#[derive(Debug)]
pub struct PickupOption {
    pub order: OrderId,
    pub number: order::OrderNumber,
    pub slot: PickupSlotId,
    pub starts: Timestamp,
    pub ends: Timestamp,
    pub location: String,
    pub current: bool,
}

/// # Errors
/// A database error or invalid time.
pub async fn pickup_options(
    conn: &mut PgConnection,
    customer: CustomerId,
    now: Timestamp,
) -> Result<Vec<PickupOption>, Error> {
    let rows = sqlx::query!(
        r#"WITH t AS (SELECT timestamptz 'epoch' + $2::bigint * interval '1 microsecond' AS at)
        SELECT o.id, o.number_year, o.number_seq, s.id AS slot, l.name,
            (extract(epoch FROM s.starts_at) * 1000000)::bigint AS "starts!",
            (extract(epoch FROM s.ends_at) * 1000000)::bigint AS "ends!",
            o.pickup_slot_id=s.id AS "selected!"
        FROM "order" o
        JOIN bake_day d ON o.bake_day_id=d.id
        JOIN pickup_slot booked ON booked.id=o.pickup_slot_id
        JOIN pickup_slot s ON s.bake_day_id=d.id
        JOIN pickup_location l ON l.id=s.location_id
        CROSS JOIN t
        WHERE (SELECT pickup_changes FROM company) AND o.customer_id=$1
            AND d.status='open' AND d.online_ordering AND d.cutoff_at>t.at
            AND o.status IN ('paid','confirmed') AND o.manual_invoice_id IS NULL
            AND o.payment_mode='online' AND o.channel='web'
            AND booked.starts_at>t.at AND s.starts_at>t.at
            AND (o.pickup_slot_id=s.id OR s.max_orders IS NULL OR s.max_orders > (
                SELECT count(*) FROM "order" occupied WHERE occupied.pickup_slot_id=s.id
                AND (occupied.status IN ('paid','confirmed','picked_up')
                  OR (occupied.status='pending_payment' AND occupied.hold_expires_at>t.at))))
        ORDER BY o.id, s.starts_at, s.id"#,
        customer.get(),
        to_micros(now)
    )
    .fetch_all(conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(PickupOption {
                order: OrderId::new(row.id),
                number: order::OrderNumber {
                    year: row.number_year,
                    seq: row.number_seq,
                },
                slot: PickupSlotId::new(row.slot),
                starts: from_micros(row.starts)?,
                ends: from_micros(row.ends)?,
                location: row.name,
                current: row.selected,
            })
        })
        .collect()
}

/// Marks a paid or confirmed order picked up (F6, F8). Not on a cancelled bake day.
///
/// # Errors
/// [`Error::NotFound`]; [`Error::DayFinal`] when the bake day is cancelled;
/// [`Error::WrongStatus`] when the order is not paid or confirmed.
pub async fn mark_picked_up(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    staff: StaffUserId,
) -> Result<Order, Error> {
    let mut tx = conn.begin().await?;
    let day = day_of(&mut tx, id).await?;
    let facts = lock_day(&mut tx, day).await?;
    let before = lock_order(&mut tx, id).await?;
    if facts.status == bakedays::BakeDayStatus::Cancelled {
        return Err(Error::DayFinal);
    }
    if !awaits_pickup(before.status) {
        return Err(Error::WrongStatus(before.status));
    }
    sqlx::query!(
        r#"UPDATE "order" SET status = 'picked_up' WHERE id = $1"#,
        id.get()
    )
    .execute(&mut *tx)
    .await?;
    let after = order::get(&mut tx, id).await?;
    audit::record(
        &mut tx,
        &Entry {
            entity: "order",
            entity_id: id.get(),
            action: "picked_up",
            before: Some(order::snapshot(&before)),
            after: Some(order::snapshot(&after)),
            actor: Actor::Staff(staff),
            at: clock.now(),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(after)
}

/// Cancels an order that waits for payment, for staff (F6), like
/// [`crate::cancel_pending`] with the staff member as actor. Its pieces and slot place go
/// back at once. A paid order is refused: cancelling it needs a refund, and the donation
/// rules need that refund settled first (ADR 0025). Runs in a savepoint when `conn` is a
/// transaction, so the caller can queue the cancellation email in the same one.
///
/// # Errors
/// [`Error::NotFound`]; [`Error::WrongStatus`] for an order that is not pending, or
/// pending with a payment that is completing.
pub async fn cancel_by_staff(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: OrderId,
    staff: StaffUserId,
) -> Result<Order, Error> {
    let mut tx = conn.begin().await?;
    let day = day_of(&mut tx, id).await?;
    lock_day(&mut tx, day).await?;
    let before = lock_order(&mut tx, id).await?;
    if before.status != OrderStatus::PendingPayment
        || !holds::cancel_locked(
            &mut tx,
            id,
            CancelReason::Staff,
            Some(Actor::Staff(staff)),
            clock.now(),
        )
        .await?
    {
        return Err(Error::WrongStatus(before.status));
    }
    let order = order::get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(order)
}
