//! The bake journal (F26, ADR 0058): staff notes per day in Europe/Amsterdam, merged with
//! lines built from that day's activity. Nothing here reads customers or orders.

use std::collections::{BTreeMap, HashMap};

use db::time::{from_epoch_days, from_micros, to_epoch_days, to_micros};
use domain::{
    BakeDayId, BatchId, Clock, IngredientId, JournalEntryId, Money, ProductId, RecipeId,
    RecipeVersionId, StaffUserId, bakery_time_zone, in_bakery_time,
};
use jiff::civil::Date;
use jiff::{Timestamp, ToSpan};
use recipes::cost::UnitPrice;
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::batches::BatchCode;
use crate::record::Rating;

pub const MAX_NOTE_CHARS: usize = 2000;
/// 50.0 °C, in tenths of a degree.
pub const MAX_KITCHEN_TEMP_TENTHS_C: i32 = 500;
pub const MAX_HUMIDITY_PCT: u8 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInput {
    /// A date in Europe/Amsterdam, not after today.
    pub day: Date,
    /// Trimmed; may be empty when a measurement is given.
    pub note: String,
    /// Tenths of a degree Celsius, 0 to [`MAX_KITCHEN_TEMP_TENTHS_C`].
    pub kitchen_temp_tenths_c: Option<i32>,
    pub humidity_pct: Option<u8>,
}

/// Who wrote an entry. A deactivated or deleted staff user shows as removed; a name that
/// is an email address is left empty (`domain::shown_staff_name`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Author {
    Staff { id: StaffUserId, name: String },
    Removed,
}

impl Author {
    fn staff(id: StaffUserId, name: &str) -> Self {
        Self::Staff {
            id,
            name: domain::shown_staff_name(name).to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: JournalEntryId,
    pub day: Date,
    pub note: String,
    /// Tenths of a degree Celsius.
    pub kitchen_temp_tenths_c: Option<i32>,
    pub humidity_pct: Option<u8>,
    pub author: Author,
    pub created_at: Timestamp,
    pub updated_at: Option<Timestamp>,
}

impl Entry {
    #[must_use]
    pub fn written_by(&self, staff: StaffUserId) -> bool {
        matches!(self.author, Author::Staff { id, .. } if id == staff)
    }
}

/// What happened, for an activity line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    DropOpened,
    DropClosed,
    DropCancelled,
    DropDone,
    BatchStarted,
    BatchMixed,
    BatchBaked,
    BatchRecorded,
    BatchLabelApproved,
    RecipeVersionFrozen,
    RecipeVersionFromBatch,
    RecipeVersionInUse,
    RecipeImported,
    RecipeLineSwapped,
    IngredientPriceAdded,
    ProductApproved,
    KitchenMayContainApproved,
    StaffSignedIn,
}

impl Kind {
    /// Stable code for Fluent keys and CSS hooks.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::DropOpened => "drop-opened",
            Self::DropClosed => "drop-closed",
            Self::DropCancelled => "drop-cancelled",
            Self::DropDone => "drop-done",
            Self::BatchStarted => "batch-started",
            Self::BatchMixed => "batch-mixed",
            Self::BatchBaked => "batch-baked",
            Self::BatchRecorded => "batch-recorded",
            Self::BatchLabelApproved => "batch-label-approved",
            Self::RecipeVersionFrozen => "recipe-version-frozen",
            Self::RecipeVersionFromBatch => "recipe-version-from-batch",
            Self::RecipeVersionInUse => "recipe-version-in-use",
            Self::RecipeImported => "recipe-imported",
            Self::RecipeLineSwapped => "recipe-line-swapped",
            Self::IngredientPriceAdded => "ingredient-price-added",
            Self::ProductApproved => "product-approved",
            Self::KitchenMayContainApproved => "kitchen-may-contain-approved",
            Self::StaffSignedIn => "staff-signed-in",
        }
    }
}

/// Pieces of one product in a batch: planned, and after baking the actual and wasted ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pieces {
    pub product_id: ProductId,
    pub product: String,
    pub planned: u32,
    pub actual: Option<u32>,
    pub waste: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    Drop {
        bake_day_id: BakeDayId,
        date: Date,
        /// A job made the change (a `system:` actor), not a person.
        automatic: bool,
    },
    Batch {
        batch_id: BatchId,
        bake_day_id: BakeDayId,
        code: BatchCode,
        recipe: String,
        pieces: Vec<Pieces>,
    },
    /// A bake record got a result or a "Next time" note (ADR 0072): the last of each that
    /// day, as recorded then.
    BatchRecord {
        batch_id: BatchId,
        bake_day_id: BakeDayId,
        code: BatchCode,
        recipe: String,
        rating: Option<Rating>,
        next_time: String,
    },
    RecipeVersion {
        recipe_id: RecipeId,
        version_id: RecipeVersionId,
        recipe: String,
        version: i32,
        /// The batch it was made from, for [`Kind::RecipeVersionFromBatch`].
        from_batch: Option<BatchCode>,
    },
    IngredientPrice {
        ingredient_id: IngredientId,
        ingredient: String,
        price: UnitPrice,
        valid_from: Date,
    },
    Product {
        product_id: ProductId,
        product: String,
    },
    KitchenMayContain,
    /// A line of a draft swapped for another ingredient or sub-recipe, with the names as
    /// they were then.
    LineSwap {
        recipe_id: RecipeId,
        version_id: RecipeVersionId,
        recipe: String,
        version: i32,
        from: SwappedPart,
        to: SwappedPart,
    },
    SignIn {
        staff: Author,
        method: SignInMethod,
    },
}

/// The ingredient, or the sub-recipe and its version, on a swapped line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwappedPart {
    pub name: String,
    /// The sub-recipe's version; `None` for an ingredient.
    pub version: Option<i32>,
}

/// How a staff member signed in (ADR 0062, ADR 0063).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInMethod {
    EmailLink,
    Passkey,
}

impl SignInMethod {
    fn from_db(code: Option<&str>) -> Result<Self, Error> {
        match code {
            Some("email-link") => Ok(Self::EmailLink),
            Some("passkey") => Ok(Self::Passkey),
            _ => Err(Error::Corrupt("audit_log sign-in method".to_owned())),
        }
    }
}

/// A line built from recorded activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub at: Timestamp,
    pub kind: Kind,
    pub subject: Subject,
    /// The staff page to link to; empty when there is none (a sign-in).
    pub link: String,
    /// `at` is the planned time (opening time or bestel-deadline), not a recorded moment:
    /// the drop changed before its changes were recorded (ADR 0058).
    pub scheduled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    Event(Event),
    Entry(Entry),
}

impl Line {
    #[must_use]
    pub const fn at(&self) -> Timestamp {
        match self {
            Self::Event(event) => event.at,
            Self::Entry(entry) => entry.created_at,
        }
    }
}

/// One day of the journal: its activity and its entries, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Day {
    pub day: Date,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaySummary {
    pub day: Date,
    pub entries: u32,
    pub events: u32,
}

/// The days of one month with activity, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Month {
    /// The first day of the month.
    pub month: Date,
    pub days: Vec<DaySummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthPage {
    /// Newest first.
    pub months: Vec<Month>,
    /// Pass as `before` for the next page; `None` when nothing older has activity.
    pub older: Option<Date>,
}

fn validate(input: &EntryInput, clock: &dyn Clock) -> Result<String, Error> {
    let note = input.note.trim();
    if note.chars().count() > MAX_NOTE_CHARS || note.contains('\0') {
        return Err(Error::Invalid("note"));
    }
    if note.is_empty() && input.kitchen_temp_tenths_c.is_none() && input.humidity_pct.is_none() {
        return Err(Error::Invalid("note"));
    }
    if input
        .kitchen_temp_tenths_c
        .is_some_and(|t| !(0..=MAX_KITCHEN_TEMP_TENTHS_C).contains(&t))
    {
        return Err(Error::Invalid("kitchen_temp"));
    }
    if input.humidity_pct.is_some_and(|h| h > MAX_HUMIDITY_PCT) {
        return Err(Error::Invalid("humidity"));
    }
    if input.day > clock.now_in_bakery().date() {
        return Err(Error::Invalid("day"));
    }
    Ok(note.to_owned())
}

/// Adds an entry by `by`.
///
/// # Errors
/// [`Error::Invalid`] with `note`, `kitchen_temp`, `humidity` or `day` (a day after today).
pub async fn add(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    by: StaffUserId,
    input: &EntryInput,
) -> Result<Entry, Error> {
    let note = validate(input, clock)?;
    let mut tx = conn.begin().await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO journal_entry
            (day, note, kitchen_temp_tenths_c, humidity_pct, staff_user_id, created_at)
        VALUES (date 'epoch' + $1::integer, $2, $3, $4, $5,
            timestamptz 'epoch' + $6::bigint * interval '1 microsecond')
        RETURNING id",
        to_epoch_days(input.day),
        note,
        input.kitchen_temp_tenths_c,
        input.humidity_pct.map(i32::from),
        by.get(),
        to_micros(clock.now()),
    )
    .fetch_one(&mut *tx)
    .await?;
    let entry = get(&mut tx, JournalEntryId::new(id)).await?;
    tx.commit().await?;
    Ok(entry)
}

/// Changes an entry; only its author may.
///
/// # Errors
/// [`Error::NotFound`], [`Error::NotYours`] for someone else's entry or one whose author
/// was removed, or [`Error::Invalid`] as for [`add`].
pub async fn edit(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    by: StaffUserId,
    id: JournalEntryId,
    input: &EntryInput,
) -> Result<Entry, Error> {
    let mut tx = conn.begin().await?;
    sqlx::query_scalar!(
        "SELECT staff_user_id FROM journal_entry WHERE id = $1 FOR UPDATE",
        id.get()
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::NotFound)?;
    if !get(&mut tx, id).await?.written_by(by) {
        return Err(Error::NotYours);
    }
    let note = validate(input, clock)?;
    sqlx::query!(
        "UPDATE journal_entry SET day = date 'epoch' + $2::integer, note = $3,
            kitchen_temp_tenths_c = $4, humidity_pct = $5,
            updated_at = timestamptz 'epoch' + $6::bigint * interval '1 microsecond'
        WHERE id = $1",
        id.get(),
        to_epoch_days(input.day),
        note,
        input.kitchen_temp_tenths_c,
        input.humidity_pct.map(i32::from),
        to_micros(clock.now()),
    )
    .execute(&mut *tx)
    .await?;
    let entry = get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(entry)
}

struct EntryRow {
    id: i64,
    day_days: i32,
    note: String,
    kitchen_temp_tenths_c: Option<i32>,
    humidity_pct: Option<i32>,
    staff_id: Option<i64>,
    staff_name: Option<String>,
    staff_active: Option<bool>,
    created_us: i64,
    updated_us: Option<i64>,
}

impl TryFrom<EntryRow> for Entry {
    type Error = Error;

    fn try_from(row: EntryRow) -> Result<Self, Error> {
        let author = match (row.staff_id, row.staff_name, row.staff_active) {
            (Some(id), Some(name), Some(true)) => Author::staff(StaffUserId::new(id), &name),
            _ => Author::Removed,
        };
        Ok(Self {
            id: JournalEntryId::new(row.id),
            day: from_epoch_days(row.day_days)?,
            note: row.note,
            kitchen_temp_tenths_c: row.kitchen_temp_tenths_c,
            humidity_pct: row
                .humidity_pct
                .map(u8::try_from)
                .transpose()
                .map_err(|_| Error::Corrupt("journal_entry.humidity_pct".to_owned()))?,
            author,
            created_at: from_micros(row.created_us)?,
            updated_at: row.updated_us.map(from_micros).transpose()?,
        })
    }
}

/// # Errors
/// [`Error::NotFound`], [`Error::Db`] or [`Error::Corrupt`].
pub async fn get(conn: &mut PgConnection, id: JournalEntryId) -> Result<Entry, Error> {
    sqlx::query_as!(
        EntryRow,
        r#"SELECT e.id, (e.day - date 'epoch') AS "day_days!", e.note,
            e.kitchen_temp_tenths_c, e.humidity_pct,
            s.id AS "staff_id?", s.name AS "staff_name?", s.active AS "staff_active?",
            (extract(epoch FROM e.created_at) * 1000000)::bigint AS "created_us!",
            (extract(epoch FROM e.updated_at) * 1000000)::bigint AS updated_us
        FROM journal_entry e LEFT JOIN staff_user s ON s.id = e.staff_user_id
        WHERE e.id = $1"#,
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// The entries of `from` up to `to` (exclusive), by day, then oldest first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn entries_between(
    conn: &mut PgConnection,
    from: Date,
    to: Date,
) -> Result<Vec<Entry>, Error> {
    sqlx::query_as!(
        EntryRow,
        r#"SELECT e.id, (e.day - date 'epoch') AS "day_days!", e.note,
            e.kitchen_temp_tenths_c, e.humidity_pct,
            s.id AS "staff_id?", s.name AS "staff_name?", s.active AS "staff_active?",
            (extract(epoch FROM e.created_at) * 1000000)::bigint AS "created_us!",
            (extract(epoch FROM e.updated_at) * 1000000)::bigint AS updated_us
        FROM journal_entry e LEFT JOIN staff_user s ON s.id = e.staff_user_id
        WHERE e.day >= date 'epoch' + $1::integer AND e.day < date 'epoch' + $2::integer
        ORDER BY e.day, e.created_at, e.id"#,
        to_epoch_days(from),
        to_epoch_days(to),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(Entry::try_from)
    .collect()
}

/// The entries of one day, oldest first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn entries(conn: &mut PgConnection, day: Date) -> Result<Vec<Entry>, Error> {
    entries_between(conn, day, next_day(day)?).await
}

fn next_day(day: Date) -> Result<Date, Error> {
    day.tomorrow().map_err(|_| Error::Invalid("day"))
}

/// The first moment of `day` in Europe/Amsterdam.
fn start_of(day: Date) -> Result<Timestamp, Error> {
    Ok(day
        .to_zoned(bakery_time_zone())
        .map_err(|_| Error::Invalid("day"))?
        .timestamp())
}

/// One day: its activity and entries merged, oldest first. Activity after `clock`'s now
/// is left out.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn day(conn: &mut PgConnection, clock: &dyn Clock, day: Date) -> Result<Day, Error> {
    let mut tx = crate::snapshot(conn).await?;
    let next = next_day(day)?;
    let events = events_between(&mut tx, start_of(day)?, start_of(next)?, clock.now()).await?;
    let entries = entries_between(&mut tx, day, next).await?;
    tx.commit().await?;
    let mut lines: Vec<Line> = events
        .into_iter()
        .map(Line::Event)
        .chain(entries.into_iter().map(Line::Entry))
        .collect();
    lines.sort_by_key(Line::at);
    Ok(Day { day, lines })
}

/// Days with activity or entries, grouped by month, newest first: at most `limit` months
/// before `before` (exclusive; `None` for everything up to now).
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn months(
    conn: &mut PgConnection,
    clock: &dyn Clock,
    before: Option<Date>,
    limit: usize,
) -> Result<MonthPage, Error> {
    if limit == 0 {
        return Ok(MonthPage {
            months: Vec::new(),
            older: None,
        });
    }
    let now = clock.now();
    let mut tx = crate::snapshot(conn).await?;
    let mut bound = before;
    let mut months = Vec::new();
    while months.len() < limit {
        let Some(latest) = latest_day_before(&mut tx, now, bound).await? else {
            break;
        };
        let month = latest.first_of_month();
        let month_end = month
            .checked_add(1.month())
            .map_err(|_| Error::Invalid("day"))?;
        let end = bound.map_or(month_end, |b| b.min(month_end));
        let mut days: BTreeMap<Date, DaySummary> = BTreeMap::new();
        let summary = |day| DaySummary {
            day,
            entries: 0,
            events: 0,
        };
        for event in events_between(&mut tx, start_of(month)?, start_of(end)?, now).await? {
            let day = in_bakery_time(event.at).date();
            days.entry(day).or_insert_with(|| summary(day)).events += 1;
        }
        for entry in entries_between(&mut tx, month, end).await? {
            days.entry(entry.day)
                .or_insert_with(|| summary(entry.day))
                .entries += 1;
        }
        if !days.is_empty() {
            months.push(Month {
                month,
                days: days.into_values().rev().collect(),
            });
        }
        bound = Some(month);
    }
    let older = if months.len() == limit && latest_day_before(&mut tx, now, bound).await?.is_some()
    {
        bound
    } else {
        None
    };
    tx.commit().await?;
    Ok(MonthPage { months, older })
}

/// The latest day before `before` with an entry or activity up to `now`.
async fn latest_day_before(
    conn: &mut PgConnection,
    now: Timestamp,
    before: Option<Date>,
) -> Result<Option<Date>, Error> {
    let bound = before.map(start_of).transpose()?;
    let entry_day = sqlx::query_scalar!(
        r#"SELECT (max(day) - date 'epoch') AS days FROM journal_entry
        WHERE $1::integer IS NULL OR day < date 'epoch' + $1::integer"#,
        before.map(to_epoch_days),
    )
    .fetch_one(&mut *conn)
    .await?
    .map(from_epoch_days)
    .transpose()?;
    let event_at = sqlx::query_scalar!(
        r#"WITH t (at) AS (
            SELECT opens_at FROM bake_day d
            WHERE online_ordering AND status IN ('open', 'closed', 'done')
                AND NOT EXISTS (SELECT 1 FROM audit_log a WHERE a.entity = 'bake_day'
                    AND a.entity_id = d.id AND a.action = 'opened')
            UNION ALL
            SELECT cutoff_at FROM bake_day d
            WHERE online_ordering AND status IN ('closed', 'done')
                AND NOT EXISTS (SELECT 1 FROM audit_log a WHERE a.entity = 'bake_day'
                    AND a.entity_id = d.id AND a.action = 'closed')
            UNION ALL SELECT created_at FROM batch
            UNION ALL SELECT mixed_at FROM batch
            UNION ALL SELECT baked_at FROM batch
            UNION ALL SELECT allergens_approved_at FROM batch
            UNION ALL SELECT frozen_at FROM recipe_version
            UNION ALL SELECT at FROM audit_log
            WHERE (entity, action) IN (('batch', 'promote'), ('recipe', 'taken_into_use'),
                    ('recipe', 'imported'), ('recipe', 'line_swapped'),
                    ('product', 'allergens_approved'), ('company', 'may_contain_approved'),
                    ('staff_user', 'signed_in'))
                OR entity = 'bake_day'
                OR (entity = 'batch' AND action = 'record'
                    AND after ->> 'field' IN ('result', 'next_time')
                    AND COALESCE(after ->> 'value', '') <> '')
            UNION ALL SELECT created_at FROM ingredient_price
            UNION ALL SELECT allergens_approved_at FROM product
            UNION ALL SELECT may_contain_approved_at FROM company
        )
        SELECT (extract(epoch FROM max(at)) * 1000000)::bigint AS at_us FROM t
        WHERE at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND ($2::bigint IS NULL
                OR at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond')"#,
        to_micros(now),
        bound.map(to_micros),
    )
    .fetch_one(&mut *conn)
    .await?
    .map(from_micros)
    .transpose()?
    .map(|at| in_bakery_time(at).date());
    Ok(entry_day.max(event_at))
}

fn batch_code(code_days: i32, mix_no: i32) -> Result<BatchCode, Error> {
    Ok(BatchCode {
        date: from_epoch_days(code_days)?,
        mix_no: u32::try_from(mix_no).map_err(|_| Error::Corrupt("batch.mix_no".to_owned()))?,
    })
}

fn count(value: i32, what: &str) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::Corrupt(what.to_owned()))
}

/// A half-open range of microseconds since the epoch.
#[derive(Debug, Clone, Copy)]
struct Range {
    from_us: i64,
    to_us: i64,
}

impl Range {
    fn contains(self, at: Option<i64>) -> Option<i64> {
        at.filter(|at| (self.from_us..self.to_us).contains(at))
    }
}

/// Activity at or after `from`, before `to` and not after `now`, oldest first.
async fn events_between(
    conn: &mut PgConnection,
    from: Timestamp,
    to: Timestamp,
    now: Timestamp,
) -> Result<Vec<Event>, Error> {
    let range = Range {
        from_us: to_micros(from),
        to_us: to_micros(to).min(to_micros(now).saturating_add(1)),
    };
    let mut events = Vec::new();
    if range.from_us < range.to_us {
        drop_events(conn, range, &mut events).await?;
        batch_events(conn, range, &mut events).await?;
        record_events(conn, range, &mut events).await?;
        recipe_events(conn, range, &mut events).await?;
        price_events(conn, range, &mut events).await?;
        product_events(conn, range, &mut events).await?;
        sign_in_events(conn, range, &mut events).await?;
    }
    events.sort_by_key(|e| (e.at, e.kind));
    Ok(events)
}

/// Status changes recorded in `audit_log`. A drop that opened or closed before they were
/// recorded gets a line at its scheduled time instead (ADR 0058).
async fn drop_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    for row in sqlx::query!(
        r#"SELECT d.id, (d.date - date 'epoch') AS "days!", a.action,
            a.actor LIKE 'system:%' AS "automatic!",
            (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!"
        FROM audit_log a JOIN bake_day d ON d.id = a.entity_id
        WHERE a.entity = 'bake_day'
            AND a.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND a.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY a.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let kind = match row.action.as_str() {
            "opened" => Kind::DropOpened,
            "closed" => Kind::DropClosed,
            "cancelled" => Kind::DropCancelled,
            "done" => Kind::DropDone,
            other => return Err(Error::Corrupt(format!("bake_day audit action {other}"))),
        };
        events.push(Event {
            at: from_micros(row.at_us)?,
            kind,
            subject: Subject::Drop {
                bake_day_id: BakeDayId::new(row.id),
                date: from_epoch_days(row.days)?,
                automatic: row.automatic,
            },
            link: format!("/staff/bake-days/{}", row.id),
            scheduled: false,
        });
    }
    let rows = sqlx::query!(
        r#"SELECT id, (date - date 'epoch') AS "days!", status,
            (extract(epoch FROM opens_at) * 1000000)::bigint AS opens_us,
            (extract(epoch FROM cutoff_at) * 1000000)::bigint AS cutoff_us,
            EXISTS (SELECT 1 FROM audit_log a WHERE a.entity = 'bake_day'
                AND a.entity_id = d.id AND a.action = 'opened') AS "open_recorded!",
            EXISTS (SELECT 1 FROM audit_log a WHERE a.entity = 'bake_day'
                AND a.entity_id = d.id AND a.action = 'closed') AS "close_recorded!"
        FROM bake_day d
        WHERE online_ordering AND (
            (status IN ('open', 'closed', 'done')
                AND opens_at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
                AND opens_at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond')
            OR (status IN ('closed', 'done')
                AND cutoff_at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
                AND cutoff_at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'))
        ORDER BY id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(conn)
    .await?;
    for row in rows {
        let subject = Subject::Drop {
            bake_day_id: BakeDayId::new(row.id),
            date: from_epoch_days(row.days)?,
            automatic: false,
        };
        let opened = matches!(row.status.as_str(), "open" | "closed" | "done");
        let closed = matches!(row.status.as_str(), "closed" | "done");
        for (kind, at, happened) in [
            (Kind::DropOpened, row.opens_us, opened && !row.open_recorded),
            (
                Kind::DropClosed,
                row.cutoff_us,
                closed && !row.close_recorded,
            ),
        ] {
            if let Some(at) = range.contains(at).filter(|_| happened) {
                events.push(Event {
                    at: from_micros(at)?,
                    kind,
                    subject: subject.clone(),
                    link: format!("/staff/bake-days/{}", row.id),
                    scheduled: true,
                });
            }
        }
    }
    Ok(())
}

async fn batch_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    let batches = sqlx::query!(
        r#"SELECT b.id, b.bake_day_id, (b.code_date - date 'epoch') AS "code_days!", b.mix_no,
            r.name AS recipe,
            (extract(epoch FROM b.created_at) * 1000000)::bigint AS "created_us!",
            (extract(epoch FROM b.mixed_at) * 1000000)::bigint AS mixed_us,
            (extract(epoch FROM b.baked_at) * 1000000)::bigint AS baked_us,
            (extract(epoch FROM b.allergens_approved_at) * 1000000)::bigint AS approved_us
        FROM batch b
        JOIN recipe_version v ON v.id = b.recipe_version_id
        JOIN recipe r ON r.id = v.recipe_id
        WHERE EXISTS (
            SELECT 1 FROM unnest(ARRAY[b.created_at, b.mixed_at, b.baked_at,
                b.allergens_approved_at]) AS t (at)
            WHERE t.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
                AND t.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond')
        ORDER BY b.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = batches.iter().map(|b| b.id).collect();
    let mut pieces = batch_pieces(conn, &ids).await?;
    for row in batches {
        let subject = Subject::Batch {
            batch_id: BatchId::new(row.id),
            bake_day_id: BakeDayId::new(row.bake_day_id),
            code: batch_code(row.code_days, row.mix_no)?,
            recipe: row.recipe,
            pieces: pieces.remove(&row.id).unwrap_or_default(),
        };
        for (kind, at) in [
            (Kind::BatchStarted, Some(row.created_us)),
            (Kind::BatchMixed, row.mixed_us),
            (Kind::BatchBaked, row.baked_us),
            (Kind::BatchLabelApproved, row.approved_us),
        ] {
            if let Some(at) = range.contains(at) {
                events.push(Event {
                    at: from_micros(at)?,
                    kind,
                    subject: subject.clone(),
                    link: format!("/staff/bake-days/{}/batches/{}", row.bake_day_id, row.id),
                    scheduled: false,
                });
            }
        }
    }
    Ok(())
}

async fn batch_pieces(
    conn: &mut PgConnection,
    ids: &[i64],
) -> Result<HashMap<i64, Vec<Pieces>>, Error> {
    let mut pieces: HashMap<i64, Vec<Pieces>> = HashMap::new();
    for row in sqlx::query!(
        r#"SELECT o.batch_id, o.product_id, p.name_nl, o.planned_pieces, o.actual_pieces,
            o.waste_pieces
        FROM batch_output o JOIN product p ON p.id = o.product_id
        WHERE o.batch_id = ANY($1) ORDER BY o.batch_id, p.name_nl, o.product_id"#,
        ids,
    )
    .fetch_all(conn)
    .await?
    {
        let optional = |n: Option<i32>, what| n.map(|n| count(n, what)).transpose();
        pieces.entry(row.batch_id).or_default().push(Pieces {
            product_id: ProductId::new(row.product_id),
            product: row.name_nl,
            planned: count(row.planned_pieces, "batch_output.planned_pieces")?,
            actual: optional(row.actual_pieces, "batch_output.actual_pieces")?,
            waste: optional(row.waste_pieces, "batch_output.waste_pieces")?,
        });
    }
    Ok(pieces)
}

/// A result or a "Next time" note given in a bake record (ADR 0072): one line per batch per
/// day in the bakery, at the last such change, with the last result and note of that day.
async fn record_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    let rows = sqlx::query!(
        r#"SELECT b.id, b.bake_day_id, (b.code_date - date 'epoch') AS "code_days!", b.mix_no,
            r.name AS recipe, a.after ->> 'field' AS "field!",
            COALESCE(a.after ->> 'value', '') AS "value!",
            (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!"
        FROM audit_log a
        JOIN batch b ON b.id = a.entity_id
        JOIN recipe_version v ON v.id = b.recipe_version_id
        JOIN recipe r ON r.id = v.recipe_id
        WHERE a.entity = 'batch' AND a.action = 'record'
            AND a.after ->> 'field' IN ('result', 'next_time')
            AND a.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND a.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY a.at, a.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(conn)
    .await?;
    let mut lines: BTreeMap<(i64, Date), Event> = BTreeMap::new();
    for row in rows {
        let at = from_micros(row.at_us)?;
        let code = batch_code(row.code_days, row.mix_no)?;
        let event = lines
            .entry((row.id, in_bakery_time(at).date()))
            .or_insert_with(|| Event {
                at,
                kind: Kind::BatchRecorded,
                subject: Subject::BatchRecord {
                    batch_id: BatchId::new(row.id),
                    bake_day_id: BakeDayId::new(row.bake_day_id),
                    code,
                    recipe: row.recipe.clone(),
                    rating: None,
                    next_time: String::new(),
                },
                link: format!("/staff/bake-days/{}/batches/{}", row.bake_day_id, row.id),
                scheduled: false,
            });
        if !row.value.is_empty() {
            event.at = at;
        }
        if let Subject::BatchRecord {
            rating, next_time, ..
        } = &mut event.subject
        {
            match row.field.as_str() {
                "result" if row.value.is_empty() => *rating = None,
                "result" => {
                    *rating = Some(Rating::from_code(&row.value).ok_or_else(|| {
                        Error::Corrupt(format!("audit_log bake result {}", row.value))
                    })?);
                }
                _ => *next_time = row.value,
            }
        }
    }
    events.extend(lines.into_values().filter(|event| {
        !matches!(
            &event.subject,
            Subject::BatchRecord { rating: None, next_time, .. } if next_time.is_empty()
        )
    }));
    Ok(())
}

async fn recipe_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    for row in sqlx::query!(
        r#"SELECT v.id, v.recipe_id, r.name, v.version,
            (extract(epoch FROM v.frozen_at) * 1000000)::bigint AS "frozen_us!"
        FROM recipe_version v JOIN recipe r ON r.id = v.recipe_id
        WHERE v.frozen_at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND v.frozen_at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY v.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        events.push(Event {
            at: from_micros(row.frozen_us)?,
            kind: Kind::RecipeVersionFrozen,
            link: format!("/staff/recipes/{}/versions/{}", row.recipe_id, row.id),
            subject: Subject::RecipeVersion {
                recipe_id: RecipeId::new(row.recipe_id),
                version_id: RecipeVersionId::new(row.id),
                recipe: row.name,
                version: row.version,
                from_batch: None,
            },
            scheduled: false,
        });
    }
    for row in sqlx::query!(
        r#"SELECT v.id, v.recipe_id, r.name, v.version,
            (b.code_date - date 'epoch') AS "code_days!", b.mix_no,
            (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!"
        FROM audit_log a
        JOIN batch b ON b.id = a.entity_id
        JOIN recipe_version v ON v.id = (a.after ->> 'recipe_version_id')::bigint
        JOIN recipe r ON r.id = v.recipe_id
        WHERE a.entity = 'batch' AND a.action = 'promote'
            AND a.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND a.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY a.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        events.push(Event {
            at: from_micros(row.at_us)?,
            kind: Kind::RecipeVersionFromBatch,
            link: format!("/staff/recipes/{}/versions/{}", row.recipe_id, row.id),
            subject: Subject::RecipeVersion {
                recipe_id: RecipeId::new(row.recipe_id),
                version_id: RecipeVersionId::new(row.id),
                recipe: row.name,
                version: row.version,
                from_batch: Some(batch_code(row.code_days, row.mix_no)?),
            },
            scheduled: false,
        });
    }
    for row in sqlx::query!(
        r#"SELECT v.id, v.recipe_id, r.name, v.version, a.action,
            (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!"
        FROM audit_log a
        JOIN recipe_version v ON v.id = (a.after ->> 'version_id')::bigint
        JOIN recipe r ON r.id = v.recipe_id
        WHERE a.entity = 'recipe' AND a.action IN ('taken_into_use', 'imported')
            AND a.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND a.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY a.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        let (kind, link) = if row.action == "imported" {
            (
                Kind::RecipeImported,
                format!("/staff/recipes/{}", row.recipe_id),
            )
        } else {
            (
                Kind::RecipeVersionInUse,
                format!("/staff/recipes/{}/versions/{}", row.recipe_id, row.id),
            )
        };
        events.push(Event {
            at: from_micros(row.at_us)?,
            kind,
            link,
            subject: Subject::RecipeVersion {
                recipe_id: RecipeId::new(row.recipe_id),
                version_id: RecipeVersionId::new(row.id),
                recipe: row.name,
                version: row.version,
                from_batch: None,
            },
            scheduled: false,
        });
    }
    for row in sqlx::query!(
        r#"SELECT a.entity_id AS recipe_id, r.name,
            (a.after ->> 'version_id')::bigint AS "version_id!",
            (a.after ->> 'version')::integer AS "version!",
            a.before -> 'part' ->> 'name' AS from_name,
            (a.before -> 'part' ->> 'version')::integer AS from_version,
            a.after -> 'part' ->> 'name' AS to_name,
            (a.after -> 'part' ->> 'version')::integer AS to_version,
            (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!"
        FROM audit_log a JOIN recipe r ON r.id = a.entity_id
        WHERE a.entity = 'recipe' AND a.action = 'line_swapped'
            AND a.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND a.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY a.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(conn)
    .await?
    {
        let part = |name: Option<String>, version| {
            Ok::<_, Error>(SwappedPart {
                name: name.ok_or_else(|| Error::Corrupt("audit_log swapped part".to_owned()))?,
                version,
            })
        };
        events.push(Event {
            at: from_micros(row.at_us)?,
            kind: Kind::RecipeLineSwapped,
            link: format!(
                "/staff/recipes/{}/versions/{}",
                row.recipe_id, row.version_id
            ),
            subject: Subject::LineSwap {
                recipe_id: RecipeId::new(row.recipe_id),
                version_id: RecipeVersionId::new(row.version_id),
                recipe: row.name,
                version: row.version,
                from: part(row.from_name, row.from_version)?,
                to: part(row.to_name, row.to_version)?,
            },
            scheduled: false,
        });
    }
    Ok(())
}

/// Staff sign-ins (ADR 0062, ADR 0063): the name and the method, nothing else. A
/// deactivated or deleted staff member shows as removed, as on entries.
async fn sign_in_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    for row in sqlx::query!(
        r#"SELECT a.entity_id, a.after ->> 'method' AS method,
            CASE WHEN s.active THEN s.name END AS name,
            (extract(epoch FROM a.at) * 1000000)::bigint AS "at_us!"
        FROM audit_log a LEFT JOIN staff_user s ON s.id = a.entity_id
        WHERE a.entity = 'staff_user' AND a.action = 'signed_in'
            AND a.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND a.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY a.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(conn)
    .await?
    {
        let id = StaffUserId::new(row.entity_id);
        let staff = row
            .name
            .map_or(Author::Removed, |name| Author::staff(id, &name));
        events.push(Event {
            at: from_micros(row.at_us)?,
            kind: Kind::StaffSignedIn,
            link: String::new(),
            subject: Subject::SignIn {
                staff,
                method: SignInMethod::from_db(row.method.as_deref())?,
            },
            scheduled: false,
        });
    }
    Ok(())
}

async fn price_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    for row in sqlx::query!(
        r#"SELECT p.ingredient_id, i.name, p.price_per_kg_cents, p.price_cents, p.weight_g,
            (p.valid_from - date 'epoch') AS "valid_days!",
            (extract(epoch FROM p.created_at) * 1000000)::bigint AS "created_us!"
        FROM ingredient_price p JOIN ingredient i ON i.id = p.ingredient_id
        WHERE p.created_at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND p.created_at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY p.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(conn)
    .await?
    {
        let price = match (row.price_cents, row.weight_g) {
            (Some(cents), Some(weight)) => u32::try_from(weight)
                .ok()
                .and_then(|weight| UnitPrice::new(Money::from_cents(cents), weight))
                .ok_or_else(|| Error::Corrupt("ingredient_price.weight_g".to_owned()))?,
            _ => UnitPrice::per_kg(Money::from_cents(row.price_per_kg_cents)),
        };
        events.push(Event {
            at: from_micros(row.created_us)?,
            kind: Kind::IngredientPriceAdded,
            link: format!("/staff/ingredients/{}", row.ingredient_id),
            subject: Subject::IngredientPrice {
                ingredient_id: IngredientId::new(row.ingredient_id),
                ingredient: row.name,
                price,
                valid_from: from_epoch_days(row.valid_days)?,
            },
            scheduled: false,
        });
    }
    Ok(())
}

/// Every approval recorded in `audit_log`, plus the current one when it is older than the
/// recording (ADR 0058); the union drops the copy of an approval that is in both.
async fn product_events(
    conn: &mut PgConnection,
    range: Range,
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    for row in sqlx::query!(
        r#"WITH t (id, at) AS (
            SELECT entity_id, at FROM audit_log
            WHERE entity = 'product' AND action = 'allergens_approved'
            UNION
            SELECT id, allergens_approved_at FROM product
            WHERE allergens_approved_at IS NOT NULL
        )
        SELECT p.id, p.name_nl, (extract(epoch FROM t.at) * 1000000)::bigint AS "approved_us!"
        FROM t JOIN product p ON p.id = t.id
        WHERE t.at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND t.at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY t.at, p.id"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(&mut *conn)
    .await?
    {
        events.push(Event {
            at: from_micros(row.approved_us)?,
            kind: Kind::ProductApproved,
            link: format!("/staff/products/{}", row.id),
            subject: Subject::Product {
                product_id: ProductId::new(row.id),
                product: row.name_nl,
            },
            scheduled: false,
        });
    }
    for approved_us in sqlx::query_scalar!(
        r#"WITH t (at) AS (
            SELECT at FROM audit_log
            WHERE entity = 'company' AND action = 'may_contain_approved'
            UNION
            SELECT may_contain_approved_at FROM company
            WHERE may_contain_approved_at IS NOT NULL
        )
        SELECT (extract(epoch FROM at) * 1000000)::bigint AS "approved_us!" FROM t
        WHERE at >= timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
            AND at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
        ORDER BY at"#,
        range.from_us,
        range.to_us,
    )
    .fetch_all(conn)
    .await?
    {
        events.push(Event {
            at: from_micros(approved_us)?,
            kind: Kind::KitchenMayContainApproved,
            link: "/staff/products/may-contain".to_owned(),
            subject: Subject::KitchenMayContain,
            scheduled: false,
        });
    }
    Ok(())
}
