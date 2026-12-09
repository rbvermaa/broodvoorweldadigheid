use db::audit::{self, Actor};
use db::time::{from_epoch_days, from_micros, to_epoch_days, to_micros};
use domain::{BakeDayId, CharityId, Clock, PickupLocationId, PickupSlotId};
use jiff::Timestamp;
use jiff::civil::Date;
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::orders::OrderSource;
use crate::pickup;
use crate::ready;
use crate::schedule::{self, LeadTimeWarning};
use crate::status::{self, BakeDayStatus, PublicStatus, StatusFacts, Transition};

const MAX_REPEAT_WEEKS: u8 = 52;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BakeDay {
    pub id: BakeDayId,
    pub date: Date,
    pub online_ordering: bool,
    pub charity_id: Option<CharityId>,
    pub menu_publish_at: Option<Timestamp>,
    pub opens_at: Option<Timestamp>,
    pub cutoff_at: Option<Timestamp>,
    pub bake_starts_at: Timestamp,
    pub status: BakeDayStatus,
    pub cancel_message: Option<String>,
}

impl BakeDay {
    #[must_use]
    pub const fn status_facts(&self) -> StatusFacts {
        StatusFacts {
            status: self.status,
            online_ordering: self.online_ordering,
            cutoff_at: self.cutoff_at,
            bake_starts_at: self.bake_starts_at,
        }
    }

    /// The status on the public drop calendar (F1a); `None` for production-only days.
    #[must_use]
    pub fn public_status(&self, now: Timestamp, sold_out: bool) -> Option<PublicStatus> {
        status::public_status(self.status_facts(), self.menu_publish_at, now, sold_out)
    }

    const fn ensure_editable(&self) -> Result<(), Error> {
        if self.status.is_final() {
            return Err(Error::Final);
        }
        Ok(())
    }
}

/// A new bake day at a pickup location. Pickup slots and the order deadline come from the
/// location's active windows for the date's weekday (F1, F4a). Baking starts at
/// [`schedule::BAKE_STARTS`] on the date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewBakeDay {
    pub date: Date,
    pub location_id: PickupLocationId,
    pub online_ordering: bool,
    pub charity_id: Option<CharityId>,
}

/// The times of a drop, changeable per drop (F1, F1a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub online_ordering: bool,
    pub menu_publish_at: Option<Timestamp>,
    pub opens_at: Option<Timestamp>,
    pub cutoff_at: Option<Timestamp>,
}

/// A copied bake day. `charity_dropped` is set when the source's charity was archived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedDay {
    pub day: BakeDay,
    pub charity_dropped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickupSlotInput {
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub max_orders: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickupSlot {
    pub id: PickupSlotId,
    pub bake_day_id: BakeDayId,
    pub location_id: PickupLocationId,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub max_orders: Option<i32>,
}

struct Row {
    id: i64,
    date_days: i32,
    online_ordering: bool,
    charity_id: Option<i64>,
    menu_publish_at_us: Option<i64>,
    opens_at_us: Option<i64>,
    cutoff_at_us: Option<i64>,
    bake_starts_at_us: i64,
    status: String,
    cancel_message: Option<String>,
}

impl TryFrom<Row> for BakeDay {
    type Error = Error;

    fn try_from(row: Row) -> Result<Self, Error> {
        let micros = |us: Option<i64>| us.map(from_micros).transpose();
        Ok(Self {
            id: BakeDayId::new(row.id),
            date: from_epoch_days(row.date_days)?,
            online_ordering: row.online_ordering,
            charity_id: row.charity_id.map(CharityId::new),
            menu_publish_at: micros(row.menu_publish_at_us)?,
            opens_at: micros(row.opens_at_us)?,
            cutoff_at: micros(row.cutoff_at_us)?,
            bake_starts_at: from_micros(row.bake_starts_at_us)?,
            status: row
                .status
                .parse()
                .map_err(|e: status::UnknownStatus| Error::Corrupt(e.to_string()))?,
            cancel_message: row.cancel_message,
        })
    }
}

struct SlotRow {
    id: i64,
    bake_day_id: i64,
    location_id: i64,
    starts_at_us: i64,
    ends_at_us: i64,
    max_orders: Option<i32>,
}

impl TryFrom<SlotRow> for PickupSlot {
    type Error = Error;

    fn try_from(row: SlotRow) -> Result<Self, Error> {
        Ok(Self {
            id: PickupSlotId::new(row.id),
            bake_day_id: BakeDayId::new(row.bake_day_id),
            location_id: PickupLocationId::new(row.location_id),
            starts_at: from_micros(row.starts_at_us)?,
            ends_at: from_micros(row.ends_at_us)?,
            max_orders: row.max_orders,
        })
    }
}

fn micros(timestamp: Option<Timestamp>) -> Option<i64> {
    timestamp.map(to_micros)
}

fn validate_schedule(schedule: &Schedule, bake_starts_at: Timestamp) -> Result<(), Error> {
    if schedule.online_ordering && schedule.cutoff_at.is_none() {
        return Err(Error::Invalid("deadline"));
    }
    if !schedule.online_ordering && schedule.opens_at.is_some() {
        return Err(Error::Invalid("opening time of a production-only day"));
    }
    if let (Some(opens), Some(cutoff)) = (schedule.opens_at, schedule.cutoff_at)
        && opens >= cutoff
    {
        return Err(Error::Invalid("opening time"));
    }
    if let (Some(menu), Some(cutoff)) = (schedule.menu_publish_at, schedule.cutoff_at)
        && menu > cutoff
    {
        return Err(Error::Invalid("menu publish time"));
    }
    if schedule
        .cutoff_at
        .is_some_and(|cutoff| cutoff > bake_starts_at)
    {
        return Err(Error::Invalid("deadline after bake start"));
    }
    Ok(())
}

fn validate_slot(input: &PickupSlotInput) -> Result<(), Error> {
    if input.starts_at >= input.ends_at {
        return Err(Error::Invalid("pickup slot"));
    }
    if input.max_orders.is_some_and(|max| max <= 0) {
        return Err(Error::Invalid("maximum orders"));
    }
    Ok(())
}

async fn ensure_charity_active(conn: &mut PgConnection, id: CharityId) -> Result<(), Error> {
    let active = sqlx::query_scalar!(
        r#"SELECT archived_at IS NULL AS "active!" FROM charity WHERE id = $1"#,
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::Invalid("charity"))?;
    if !active {
        return Err(Error::CharityArchived);
    }
    Ok(())
}

/// Serialises bake day writes per date and pickup location, then refuses the date when a
/// bake day that is not cancelled (other than `own_day`) already uses one of `locations`
/// on it. With no locations, the rule applies to days without pickup slots (ADR 0008).
async fn reserve_date(
    conn: &mut PgConnection,
    date: Date,
    locations: &[PickupLocationId],
    own_day: Option<BakeDayId>,
) -> Result<(), Error> {
    let mut keys: Vec<i64> = locations.iter().map(|l| l.get()).collect();
    keys.sort_unstable();
    keys.dedup();
    let days = to_epoch_days(date);
    for key in if keys.is_empty() {
        vec![0]
    } else {
        keys.clone()
    } {
        sqlx::query("SELECT pg_advisory_xact_lock($1, ($2::bigint % 2147483647)::integer)")
            .bind(days)
            .bind(key)
            .execute(&mut *conn)
            .await?;
    }
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (
            SELECT 1 FROM bake_day d
            WHERE d.date = date 'epoch' + $1::integer AND d.status <> 'cancelled'
            AND d.id IS DISTINCT FROM $2
            AND CASE WHEN cardinality($3::bigint[]) = 0
                THEN NOT EXISTS (SELECT 1 FROM pickup_slot s WHERE s.bake_day_id = d.id)
                ELSE EXISTS (SELECT 1 FROM pickup_slot s
                    WHERE s.bake_day_id = d.id AND s.location_id = ANY($3))
            END
        ) AS "taken!""#,
        days,
        own_day.map(BakeDayId::get),
        &keys,
    )
    .fetch_one(&mut *conn)
    .await?;
    if taken {
        return Err(Error::DateTaken(date));
    }
    Ok(())
}

/// Creates a draft bake day with one pickup slot per active window of the location on
/// the date's weekday. The deadline is the earliest of the windows' default deadlines.
/// A production-only day may have no window; it then gets no slots and no deadline.
///
/// # Errors
/// [`Error::NotFound`] when the location does not exist, [`Error::NoPickupWindow`],
/// [`Error::Invalid`], [`Error::CharityArchived`], or [`Error::DateTaken`] when another
/// bake day already uses the location on that date.
pub async fn create(conn: &mut PgConnection, input: &NewBakeDay) -> Result<BakeDay, Error> {
    let mut tx = conn.begin().await?;
    pickup::get_location(&mut tx, input.location_id).await?;
    if let Some(charity) = input.charity_id {
        ensure_charity_active(&mut tx, charity).await?;
    }
    let weekday = input.date.weekday();
    let windows: Vec<_> = pickup::list_windows(&mut tx, input.location_id)
        .await?
        .into_iter()
        .filter(|w| w.active && w.weekday == weekday)
        .collect();
    if windows.is_empty() && input.online_ordering {
        return Err(Error::NoPickupWindow(weekday));
    }
    let mut slots = Vec::with_capacity(windows.len());
    let mut cutoff: Option<Timestamp> = None;
    for window in &windows {
        slots.push(PickupSlotInput {
            starts_at: schedule::bakery_timestamp(input.date, window.starts)?,
            ends_at: schedule::bakery_timestamp(input.date, window.ends)?,
            max_orders: None,
        });
        let deadline = schedule::default_cutoff(
            input.date,
            window.default_deadline_days_before,
            window.default_deadline_time,
        )?;
        cutoff = Some(cutoff.map_or(deadline, |c| c.min(deadline)));
    }
    let locations: &[PickupLocationId] = if slots.is_empty() {
        &[]
    } else {
        &[input.location_id]
    };
    reserve_date(&mut tx, input.date, locations, None).await?;
    let id = insert_day(
        &mut tx,
        input.date,
        input.charity_id,
        &Schedule {
            online_ordering: input.online_ordering,
            menu_publish_at: None,
            opens_at: None,
            cutoff_at: cutoff,
        },
    )
    .await?;
    for slot in &slots {
        validate_slot(slot)?;
        insert_slot(&mut tx, id, input.location_id, slot).await?;
    }
    let day = get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(day)
}

async fn insert_day(
    conn: &mut PgConnection,
    date: Date,
    charity_id: Option<CharityId>,
    schedule: &Schedule,
) -> Result<BakeDayId, Error> {
    let bake_starts_at = schedule::bake_starts_at(date)?;
    validate_schedule(schedule, bake_starts_at)?;
    let id = sqlx::query_scalar!(
        r#"INSERT INTO bake_day (date, online_ordering, charity_id, menu_publish_at, opens_at,
            cutoff_at, bake_starts_at)
        VALUES (date 'epoch' + $1::integer, $2, $3,
            timestamptz 'epoch' + $4::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $5::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $6::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $7::bigint * interval '1 microsecond')
        RETURNING id"#,
        to_epoch_days(date),
        schedule.online_ordering,
        charity_id.map(CharityId::get),
        micros(schedule.menu_publish_at),
        micros(schedule.opens_at),
        micros(schedule.cutoff_at),
        to_micros(bake_starts_at),
    )
    .fetch_one(conn)
    .await?;
    Ok(BakeDayId::new(id))
}

async fn insert_slot(
    conn: &mut PgConnection,
    day: BakeDayId,
    location: PickupLocationId,
    input: &PickupSlotInput,
) -> Result<PickupSlotId, Error> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO pickup_slot (bake_day_id, location_id, starts_at, ends_at, max_orders)
        VALUES ($1, $2, timestamptz 'epoch' + $3::bigint * interval '1 microsecond',
            timestamptz 'epoch' + $4::bigint * interval '1 microsecond', $5)
        RETURNING id"#,
        day.get(),
        location.get(),
        to_micros(input.starts_at),
        to_micros(input.ends_at),
        input.max_orders,
    )
    .fetch_one(conn)
    .await?;
    Ok(PickupSlotId::new(id))
}

/// # Errors
/// [`Error::NotFound`] when there is no such bake day.
pub async fn get(conn: &mut PgConnection, id: BakeDayId) -> Result<BakeDay, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, date - date 'epoch' AS "date_days!", online_ordering, charity_id,
            (extract(epoch FROM menu_publish_at) * 1000000)::bigint AS menu_publish_at_us,
            (extract(epoch FROM opens_at) * 1000000)::bigint AS opens_at_us,
            (extract(epoch FROM cutoff_at) * 1000000)::bigint AS cutoff_at_us,
            (extract(epoch FROM bake_starts_at) * 1000000)::bigint AS "bake_starts_at_us!",
            status, cancel_message
        FROM bake_day WHERE id = $1"#,
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Locks the bake day row so its status cannot change until the transaction ends.
async fn get_for_update(conn: &mut PgConnection, id: BakeDayId) -> Result<BakeDay, Error> {
    sqlx::query_scalar!("SELECT id FROM bake_day WHERE id = $1 FOR UPDATE", id.get())
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(Error::NotFound)?;
    get(conn, id).await
}

/// Bake days with `from <= date <= to`, by date.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn list_between(
    conn: &mut PgConnection,
    from: Date,
    to: Date,
) -> Result<Vec<BakeDay>, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, date - date 'epoch' AS "date_days!", online_ordering, charity_id,
            (extract(epoch FROM menu_publish_at) * 1000000)::bigint AS menu_publish_at_us,
            (extract(epoch FROM opens_at) * 1000000)::bigint AS opens_at_us,
            (extract(epoch FROM cutoff_at) * 1000000)::bigint AS cutoff_at_us,
            (extract(epoch FROM bake_starts_at) * 1000000)::bigint AS "bake_starts_at_us!",
            status, cancel_message
        FROM bake_day
        WHERE date BETWEEN date 'epoch' + $1::integer AND date 'epoch' + $2::integer
        ORDER BY date, id"#,
        to_epoch_days(from),
        to_epoch_days(to),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(BakeDay::try_from)
    .collect()
}

/// The first bake day on or after `today` that is not cancelled: today's while it lasts.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn current_or_next(
    conn: &mut PgConnection,
    today: Date,
) -> Result<Option<BakeDay>, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, date - date 'epoch' AS "date_days!", online_ordering, charity_id,
            (extract(epoch FROM menu_publish_at) * 1000000)::bigint AS menu_publish_at_us,
            (extract(epoch FROM opens_at) * 1000000)::bigint AS opens_at_us,
            (extract(epoch FROM cutoff_at) * 1000000)::bigint AS cutoff_at_us,
            (extract(epoch FROM bake_starts_at) * 1000000)::bigint AS "bake_starts_at_us!",
            status, cancel_message
        FROM bake_day
        WHERE date >= date 'epoch' + $1::integer AND status <> 'cancelled'
        ORDER BY date, id
        LIMIT 1"#,
        to_epoch_days(today),
    )
    .fetch_optional(conn)
    .await?
    .map(BakeDay::try_from)
    .transpose()
}

/// The online bake day, draft or open, whose bestel-deadline comes first after `now`.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn next_deadline(
    conn: &mut PgConnection,
    now: Timestamp,
) -> Result<Option<BakeDay>, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, date - date 'epoch' AS "date_days!", online_ordering, charity_id,
            (extract(epoch FROM menu_publish_at) * 1000000)::bigint AS menu_publish_at_us,
            (extract(epoch FROM opens_at) * 1000000)::bigint AS opens_at_us,
            (extract(epoch FROM cutoff_at) * 1000000)::bigint AS cutoff_at_us,
            (extract(epoch FROM bake_starts_at) * 1000000)::bigint AS "bake_starts_at_us!",
            status, cancel_message
        FROM bake_day
        WHERE online_ordering AND status IN ('draft', 'open')
            AND cutoff_at > timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
        ORDER BY cutoff_at, id
        LIMIT 1"#,
        to_micros(now),
    )
    .fetch_optional(conn)
    .await?
    .map(BakeDay::try_from)
    .transpose()
}

/// Online drafts not past their deadline that are meant to open, or whose deadline falls,
/// by `until`; by deadline.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn planned_by(
    conn: &mut PgConnection,
    now: Timestamp,
    until: Timestamp,
) -> Result<Vec<BakeDay>, Error> {
    sqlx::query_as!(
        Row,
        r#"SELECT id, date - date 'epoch' AS "date_days!", online_ordering, charity_id,
            (extract(epoch FROM menu_publish_at) * 1000000)::bigint AS menu_publish_at_us,
            (extract(epoch FROM opens_at) * 1000000)::bigint AS opens_at_us,
            (extract(epoch FROM cutoff_at) * 1000000)::bigint AS cutoff_at_us,
            (extract(epoch FROM bake_starts_at) * 1000000)::bigint AS "bake_starts_at_us!",
            status, cancel_message
        FROM bake_day
        WHERE online_ordering AND status = 'draft'
            AND cutoff_at > timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND (cutoff_at <= timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
                OR opens_at <= timestamptz 'epoch' + $2::bigint * interval '1 microsecond')
        ORDER BY cutoff_at, id"#,
        to_micros(now),
        to_micros(until),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(BakeDay::try_from)
    .collect()
}

pub(crate) async fn has_slots(conn: &mut PgConnection, id: BakeDayId) -> Result<bool, Error> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM pickup_slot WHERE bake_day_id = $1) AS "exists!""#,
        id.get(),
    )
    .fetch_one(conn)
    .await?)
}

/// Changes the times of one drop and whether it sells online. Baking starts at
/// [`schedule::BAKE_STARTS`] on the bake date; the deadline may not be later.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Final`], [`Error::NoPickupSlot`] for an online day without
/// pickup slots, or [`Error::Invalid`]: an online day needs a deadline, opens before it,
/// and a production-only day has no opening time and cannot be open.
pub async fn update_schedule(
    conn: &mut PgConnection,
    id: BakeDayId,
    schedule: &Schedule,
) -> Result<BakeDay, Error> {
    let mut tx = conn.begin().await?;
    let day = get_for_update(&mut tx, id).await?;
    let bake_starts_at = schedule::bake_starts_at(day.date)?;
    validate_schedule(schedule, bake_starts_at)?;
    day.ensure_editable()?;
    if !schedule.online_ordering && day.status == BakeDayStatus::Open {
        return Err(Error::Invalid("production-only while open"));
    }
    if schedule.online_ordering && !has_slots(&mut tx, id).await? {
        return Err(Error::NoPickupSlot);
    }
    sqlx::query!(
        r#"UPDATE bake_day SET online_ordering = $2,
            menu_publish_at = timestamptz 'epoch' + $3::bigint * interval '1 microsecond',
            opens_at = timestamptz 'epoch' + $4::bigint * interval '1 microsecond',
            cutoff_at = timestamptz 'epoch' + $5::bigint * interval '1 microsecond',
            bake_starts_at = timestamptz 'epoch' + $6::bigint * interval '1 microsecond'
        WHERE id = $1"#,
        id.get(),
        schedule.online_ordering,
        micros(schedule.menu_publish_at),
        micros(schedule.opens_at),
        micros(schedule.cutoff_at),
        to_micros(bake_starts_at),
    )
    .execute(&mut *tx)
    .await?;
    let day = get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(day)
}

/// A drop's charity, or no charity, can change only until the first order (F4c).
///
/// # Errors
/// [`Error::OrdersExist`] when `orders_so_far > 0`.
pub const fn ensure_charity_changeable(orders_so_far: u64) -> Result<(), Error> {
    if orders_so_far > 0 {
        return Err(Error::OrdersExist);
    }
    Ok(())
}

/// Sets the drop's charity, or `None` for a normal sale. The order count is read from
/// `orders` after the bake day row is locked.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Final`], [`Error::OrdersExist`], [`Error::Invalid`]
/// for an unknown charity, or [`Error::CharityArchived`].
pub async fn set_charity(
    conn: &mut PgConnection,
    id: BakeDayId,
    charity_id: Option<CharityId>,
    orders: &impl OrderSource,
) -> Result<BakeDay, Error> {
    let mut tx = conn.begin().await?;
    get_for_update(&mut tx, id).await?.ensure_editable()?;
    ensure_charity_changeable(orders.count(&mut tx, id).await?)?;
    if let Some(charity) = charity_id {
        ensure_charity_active(&mut tx, charity).await?;
    }
    sqlx::query!(
        "UPDATE bake_day SET charity_id = $2 WHERE id = $1",
        id.get(),
        charity_id.map(CharityId::get),
    )
    .execute(&mut *tx)
    .await?;
    let day = get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(day)
}

/// The `audit_log` entity of bake day status changes; the actions are those of [`audit_action`].
pub const AUDIT_ENTITY: &str = "bake_day";

/// The `audit_log` action a transition records: `opened`, `closed`, `done` or `cancelled`.
#[must_use]
pub const fn audit_action(transition: Transition) -> &'static str {
    match transition {
        Transition::Open => "opened",
        Transition::Close => "closed",
        Transition::Finish => "done",
        Transition::Cancel => "cancelled",
    }
}

async fn transition(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
    transition: Transition,
    cancel_message: Option<&str>,
    by: Actor,
) -> Result<BakeDay, Error> {
    let mut tx = conn.begin().await?;
    let day = get_for_update(&mut tx, id).await?;
    let now = clock.now();
    let next = status::next_status(day.status_facts(), transition, now)?;
    if transition == Transition::Open {
        let readiness = ready::check(&ready::facts(&mut tx, &day).await?, now);
        if !readiness.ready() {
            return Err(Error::NotReady(readiness.must_fix));
        }
    }
    sqlx::query!(
        "UPDATE bake_day SET status = $2, cancel_message = $3 WHERE id = $1",
        id.get(),
        next.as_str(),
        cancel_message,
    )
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        &audit::Entry {
            entity: AUDIT_ENTITY,
            entity_id: id.get(),
            action: audit_action(transition),
            before: Some(serde_json::json!({ "status": day.status.as_str() })),
            after: Some(serde_json::json!({ "status": next.as_str() })),
            actor: by,
            at: now,
        },
    )
    .await?;
    let day = get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(day)
}

/// Opens ordering: draft to open, before the deadline, once nothing on the "Ready to open?"
/// checklist must be fixed ([`ready::check`]).
///
/// # Errors
/// [`Error::NotFound`], [`Error::Transition`], or [`Error::NotReady`] with every check
/// that fails.
pub async fn open(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
    by: Actor,
) -> Result<BakeDay, Error> {
    transition(conn, clock, id, Transition::Open, None, by).await
}

/// Closes ordering: open to closed, or draft to closed for a production-only day.
///
/// # Errors
/// [`Error::NotFound`] or [`Error::Transition`].
pub async fn close(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
    by: Actor,
) -> Result<BakeDay, Error> {
    transition(conn, clock, id, Transition::Close, None, by).await
}

/// Marks a closed day done, once baking has started.
///
/// # Errors
/// [`Error::NotFound`] or [`Error::Transition`].
pub async fn finish(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
    by: Actor,
) -> Result<BakeDay, Error> {
    transition(conn, clock, id, Transition::Finish, None, by).await
}

/// Cancels a day that is not done, keeping the baker's message for customers (F2).
///
/// # Errors
/// [`Error::Invalid`] for an empty message, [`Error::NotFound`] or [`Error::Transition`].
pub async fn cancel(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    id: BakeDayId,
    message: &str,
    by: Actor,
) -> Result<BakeDay, Error> {
    if message.trim().is_empty() {
        return Err(Error::Invalid("cancel message"));
    }
    transition(
        conn,
        clock,
        id,
        Transition::Cancel,
        Some(message.trim()),
        by,
    )
    .await
}

/// A bake day's pickup slots, by start time.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn list_slots(conn: &mut PgConnection, day: BakeDayId) -> Result<Vec<PickupSlot>, Error> {
    sqlx::query_as!(
        SlotRow,
        r#"SELECT id, bake_day_id, location_id,
            (extract(epoch FROM starts_at) * 1000000)::bigint AS "starts_at_us!",
            (extract(epoch FROM ends_at) * 1000000)::bigint AS "ends_at_us!",
            max_orders
        FROM pickup_slot WHERE bake_day_id = $1 ORDER BY starts_at, id"#,
        day.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(PickupSlot::try_from)
    .collect()
}

/// # Errors
/// [`Error::NotFound`], [`Error::Final`], [`Error::Invalid`], or [`Error::DateTaken`] when
/// another bake day already uses the location on that date.
pub async fn add_slot(
    conn: &mut PgConnection,
    day: BakeDayId,
    location: PickupLocationId,
    input: &PickupSlotInput,
) -> Result<PickupSlotId, Error> {
    validate_slot(input)?;
    let mut tx = conn.begin().await?;
    let bake_day = get_for_update(&mut tx, day).await?;
    bake_day.ensure_editable()?;
    ensure_after_bake_start(&bake_day, input)?;
    pickup::get_location(&mut tx, location).await?;
    reserve_date(&mut tx, bake_day.date, &[location], Some(day)).await?;
    let id = insert_slot(&mut tx, day, location, input).await?;
    tx.commit().await?;
    Ok(id)
}

/// Changes a pickup slot's times or order limit for this drop only, and returns the slot
/// as it was. The pickup may move to another date, but never starts before baking does.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Final`] or [`Error::Invalid`].
pub async fn update_slot(
    conn: &mut PgConnection,
    id: PickupSlotId,
    input: &PickupSlotInput,
) -> Result<PickupSlot, Error> {
    validate_slot(input)?;
    let mut tx = conn.begin().await?;
    let (bake_day, before) = lock_slot_day(&mut tx, id).await?;
    bake_day.ensure_editable()?;
    ensure_after_bake_start(&bake_day, input)?;
    sqlx::query!(
        r#"UPDATE pickup_slot SET
            starts_at = timestamptz 'epoch' + $2::bigint * interval '1 microsecond',
            ends_at = timestamptz 'epoch' + $3::bigint * interval '1 microsecond',
            max_orders = $4
        WHERE id = $1"#,
        id.get(),
        to_micros(input.starts_at),
        to_micros(input.ends_at),
        input.max_orders,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(before)
}

/// Removes a pickup slot that no order uses, cancelled ones included. A day with online
/// ordering keeps at least one slot; a production-only day without slots must have its
/// date to itself, as on [`create`].
///
/// # Errors
/// [`Error::NotFound`], [`Error::Final`], [`Error::NoPickupSlot`] for the last slot of a
/// day with online ordering, [`Error::DateTaken`], or [`Error::SlotHasOrders`].
pub async fn remove_slot(conn: &mut PgConnection, id: PickupSlotId) -> Result<(), Error> {
    let mut tx = conn.begin().await?;
    let (bake_day, _) = lock_slot_day(&mut tx, id).await?;
    bake_day.ensure_editable()?;
    if list_slots(&mut tx, bake_day.id).await?.len() <= 1 {
        if bake_day.online_ordering {
            return Err(Error::NoPickupSlot);
        }
        reserve_date(&mut tx, bake_day.date, &[], Some(bake_day.id)).await?;
    }
    let deleted = sqlx::query!("DELETE FROM pickup_slot WHERE id = $1", id.get())
        .execute(&mut *tx)
        .await;
    match deleted {
        Ok(_) => {}
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
            return Err(Error::SlotHasOrders);
        }
        Err(e) => return Err(e.into()),
    }
    tx.commit().await?;
    Ok(())
}

/// Locks the slot's bake day `FOR UPDATE` and returns it with the slot.
async fn lock_slot_day(
    conn: &mut PgConnection,
    id: PickupSlotId,
) -> Result<(BakeDay, PickupSlot), Error> {
    let day = sqlx::query_scalar!(
        "SELECT bake_day_id FROM pickup_slot WHERE id = $1",
        id.get()
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(Error::NotFound)?;
    let bake_day = get_for_update(conn, BakeDayId::new(day)).await?;
    let slot = list_slots(conn, bake_day.id)
        .await?
        .into_iter()
        .find(|slot| slot.id == id)
        .ok_or(Error::NotFound)?;
    Ok((bake_day, slot))
}

fn ensure_after_bake_start(day: &BakeDay, input: &PickupSlotInput) -> Result<(), Error> {
    if input.starts_at < day.bake_starts_at {
        return Err(Error::Invalid("pickup before bake start"));
    }
    Ok(())
}

/// Copies a bake day to another date as a new draft: its times move by the same number of
/// days at the same local time, and its pickup slots and products come along.
/// Extra production, status and cancel message do not. An archived charity is dropped,
/// and the result says so.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Invalid`], or [`Error::DateTaken`] when a bake day that
/// is not cancelled already uses one of the source's pickup locations on that date (or,
/// for a day without slots, another day without slots exists on that date).
pub async fn copy_to(
    conn: &mut PgConnection,
    id: BakeDayId,
    date: Date,
) -> Result<CopiedDay, Error> {
    let mut tx = conn.begin().await?;
    let source = get(&mut tx, id).await?;
    let locations: Vec<PickupLocationId> = list_slots(&mut tx, id)
        .await?
        .into_iter()
        .map(|slot| slot.location_id)
        .collect();
    reserve_date(&mut tx, date, &locations, None).await?;
    let days = to_epoch_days(date) - to_epoch_days(source.date);
    let shift = |t: Timestamp| schedule::shift_days(t, days);
    let shift_opt = |t: Option<Timestamp>| t.map(shift).transpose();
    let charity_id = match source.charity_id {
        Some(charity) => sqlx::query_scalar!(
            "SELECT id FROM charity WHERE id = $1 AND archived_at IS NULL",
            charity.get(),
        )
        .fetch_optional(&mut *tx)
        .await?
        .map(CharityId::new),
        None => None,
    };
    let new_id = insert_day(
        &mut tx,
        date,
        charity_id,
        &Schedule {
            online_ordering: source.online_ordering,
            menu_publish_at: shift_opt(source.menu_publish_at)?,
            opens_at: shift_opt(source.opens_at)?,
            cutoff_at: shift_opt(source.cutoff_at)?,
        },
    )
    .await?;
    for slot in list_slots(&mut tx, id).await? {
        let input = PickupSlotInput {
            starts_at: shift(slot.starts_at)?,
            ends_at: shift(slot.ends_at)?,
            max_orders: slot.max_orders,
        };
        insert_slot(&mut tx, new_id, slot.location_id, &input).await?;
    }
    sqlx::query!(
        "INSERT INTO bake_day_product (bake_day_id, product_id, max_qty)
        SELECT $2, product_id, max_qty FROM bake_day_product WHERE bake_day_id = $1",
        id.get(),
        new_id.get(),
    )
    .execute(&mut *tx)
    .await?;
    let day = get(&mut tx, new_id).await?;
    tx.commit().await?;
    Ok(CopiedDay {
        day,
        charity_dropped: source.charity_id.is_some() && charity_id.is_none(),
    })
}

/// Copies a bake day to the same weekday for each of the next `weeks` weeks.
///
/// # Errors
/// [`Error::Invalid`] unless `1 <= weeks <= 52`, or any error of [`copy_to`].
pub async fn repeat_weekly(
    conn: &mut PgConnection,
    id: BakeDayId,
    weeks: u8,
) -> Result<Vec<CopiedDay>, Error> {
    if !(1..=MAX_REPEAT_WEEKS).contains(&weeks) {
        return Err(Error::Invalid("number of weeks"));
    }
    let mut tx = conn.begin().await?;
    let source = get(&mut tx, id).await?;
    let mut copies = Vec::with_capacity(usize::from(weeks));
    for week in 1..=i32::from(weeks) {
        let date = from_epoch_days(to_epoch_days(source.date) + 7 * week)?;
        copies.push(copy_to(&mut tx, id, date).await?);
    }
    tx.commit().await?;
    Ok(copies)
}

/// Warns when the deadline is later than the bakery's sourdough deadline for the bake
/// date (F1). Production-only days take no orders, so they never warn.
///
/// # Errors
/// [`Error::NotFound`], [`Error::Invalid`], [`Error::Catalog`] or [`Error::Db`].
pub async fn lead_time_warning(
    conn: &mut PgConnection,
    id: BakeDayId,
) -> Result<Option<LeadTimeWarning>, Error> {
    let day = get(conn, id).await?;
    if !day.online_ordering {
        return Ok(None);
    }
    let sourdough = catalog::company::sourdough_deadline(conn).await?;
    schedule::lead_time_warning(day.cutoff_at, day.date, sourdough)
}
