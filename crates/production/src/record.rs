//! The bake record of a batch (F14a, ADR 0072): temperatures, bulk time, the oven, how the
//! bread turned out and what to change next time. It stays editable after mixing: the lock
//! of ADR 0042 guards the formula and the pieces, and nothing here writes those.

use db::time::from_epoch_days;
use domain::{BakeDayId, BatchId, Clock, RecipeId};
use orders::audit::{self, Actor, Entry};
use serde_json::{Value, json};
use sqlx::{Acquire, PgConnection};

use crate::Error;
use crate::batches::{self, BatchCode};

/// −5.0 °C, in tenths of a degree.
pub const MIN_TEMP_TENTHS_C: i32 = -50;
/// 60.0 °C, in tenths of a degree.
pub const MAX_TEMP_TENTHS_C: i32 = 600;
/// A dough above 40.0 °C is almost certainly a typo: it is kept, with a warning.
pub const DOUGH_WARNING_TENTHS_C: i32 = 400;
/// 72 hours.
pub const MAX_BULK_MINUTES: u32 = 72 * 60;
pub const MAX_OVEN_CHARS: usize = 200;
pub const MAX_NEXT_TIME_CHARS: usize = 1000;
pub const MAX_NOTES_CHARS: usize = 2000;
const AUDIT_ACTION: &str = "record";

/// How the bread turned out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rating {
    Good,
    Okay,
    Poor,
}

impl Rating {
    pub const ALL: [Self; 3] = [Self::Good, Self::Okay, Self::Poor];

    /// Stored in the database and the audit log; never change.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Okay => "okay",
            Self::Poor => "poor",
        }
    }

    #[must_use]
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.code() == code)
    }
}

/// Every field may stay empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// Tenths of a degree Celsius, after mixing.
    pub dough_temp: Option<i32>,
    /// Tenths of a degree Celsius.
    pub water_temp: Option<i32>,
    /// Tenths of a degree Celsius.
    pub room_temp: Option<i32>,
    pub bulk_minutes: Option<u32>,
    pub oven: String,
    pub rating: Option<Rating>,
    pub next_time: String,
    pub notes: String,
}

impl Record {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One field of the record with its new value; `None` or an empty text clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    DoughTemp(Option<i32>),
    WaterTemp(Option<i32>),
    RoomTemp(Option<i32>),
    Bulk(Option<u32>),
    Oven(String),
    Rating(Option<Rating>),
    NextTime(String),
    Notes(String),
}

impl Change {
    /// The field's name in the audit log and in [`Error::Invalid`].
    #[must_use]
    pub const fn field(&self) -> &'static str {
        match self {
            Self::DoughTemp(_) => "dough_temp",
            Self::WaterTemp(_) => "water_temp",
            Self::RoomTemp(_) => "room_temp",
            Self::Bulk(_) => "bulk",
            Self::Oven(_) => "oven",
            Self::Rating(_) => "result",
            Self::NextTime(_) => "next_time",
            Self::Notes(_) => "notes",
        }
    }

    /// The change as stored: texts trimmed, every value in range.
    ///
    /// # Errors
    /// [`Error::Invalid`] with [`Change::field`].
    pub fn checked(self) -> Result<Self, Error> {
        let field = self.field();
        let temp = |t: Option<i32>| match t {
            Some(t) if !(MIN_TEMP_TENTHS_C..=MAX_TEMP_TENTHS_C).contains(&t) => {
                Err(Error::Invalid(field))
            }
            t => Ok(t),
        };
        let text = |s: String, max: usize| {
            let s = s.trim();
            if s.chars().count() > max || s.contains('\0') {
                Err(Error::Invalid(field))
            } else {
                Ok(s.to_owned())
            }
        };
        Ok(match self {
            Self::DoughTemp(t) => Self::DoughTemp(temp(t)?),
            Self::WaterTemp(t) => Self::WaterTemp(temp(t)?),
            Self::RoomTemp(t) => Self::RoomTemp(temp(t)?),
            Self::Bulk(Some(m)) if m > MAX_BULK_MINUTES => return Err(Error::Invalid(field)),
            Self::Bulk(m) => Self::Bulk(m),
            Self::Oven(s) => Self::Oven(text(s, MAX_OVEN_CHARS)?),
            Self::Rating(r) => Self::Rating(r),
            Self::NextTime(s) => Self::NextTime(text(s, MAX_NEXT_TIME_CHARS)?),
            Self::Notes(s) => Self::Notes(text(s, MAX_NOTES_CHARS)?),
        })
    }

    fn json(&self) -> Value {
        match self {
            Self::DoughTemp(t) | Self::WaterTemp(t) | Self::RoomTemp(t) => json!(t),
            Self::Bulk(m) => json!(m),
            Self::Oven(s) | Self::NextTime(s) | Self::Notes(s) => json!(s),
            Self::Rating(r) => json!(r.map(Rating::code)),
        }
    }

    /// The same field as it is in `record`.
    fn current(&self, record: &Record) -> Self {
        match self {
            Self::DoughTemp(_) => Self::DoughTemp(record.dough_temp),
            Self::WaterTemp(_) => Self::WaterTemp(record.water_temp),
            Self::RoomTemp(_) => Self::RoomTemp(record.room_temp),
            Self::Bulk(_) => Self::Bulk(record.bulk_minutes),
            Self::Oven(_) => Self::Oven(record.oven.clone()),
            Self::Rating(_) => Self::Rating(record.rating),
            Self::NextTime(_) => Self::NextTime(record.next_time.clone()),
            Self::Notes(_) => Self::Notes(record.notes.clone()),
        }
    }
}

/// A temperature as typed, in tenths of a degree: one decimal with a comma or a dot, a
/// minus sign allowed, and `°C` or `°` after it ignored. `None` when it does not read.
#[must_use]
pub fn parse_temp(input: &str) -> Option<i32> {
    let input = input.trim();
    let input = input
        .strip_suffix("°C")
        .or_else(|| input.strip_suffix('°'))
        .unwrap_or(input)
        .trim_end();
    let (negative, input) = match input.strip_prefix(['-', '−']) {
        Some(rest) => (true, rest),
        None => (false, input),
    };
    let digits = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    let (whole, tenths) = match input.split_once([',', '.']) {
        None => (input, 0),
        Some((whole, fraction)) if fraction.len() == 1 && digits(fraction) => {
            (whole, fraction.parse::<i32>().ok()?)
        }
        Some(_) => return None,
    };
    if !digits(whole) {
        return None;
    }
    let value = whole.parse::<i32>().ok()? * 10 + tenths;
    Some(if negative { -value } else { value })
}

/// The bulk time from its hours and minutes as typed: both empty is no time, an empty part
/// is 0. `None` when a part does not read or the minutes are 60 or more.
#[must_use]
pub fn parse_bulk(hours: &str, minutes: &str) -> Option<Option<u32>> {
    let part = |s: &str| -> Option<u32> {
        let s = s.trim();
        if s.is_empty() {
            Some(0)
        } else if s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit()) {
            s.parse().ok()
        } else {
            None
        }
    };
    if hours.trim().is_empty() && minutes.trim().is_empty() {
        return Some(None);
    }
    let (h, m) = (part(hours)?, part(minutes)?);
    (m < 60).then_some(Some(h * 60 + m))
}

/// A dough temperature that is in range but almost certainly a typo.
#[must_use]
pub const fn dough_needs_a_look(tenths: i32) -> bool {
    tenths > DOUGH_WARNING_TENTHS_C
}

struct Row {
    dough_temp_tenths_c: Option<i32>,
    water_temp_tenths_c: Option<i32>,
    room_temp_tenths_c: Option<i32>,
    bulk_minutes: Option<i32>,
    oven_note: String,
    bake_result: Option<String>,
    next_time: String,
    notes: String,
}

impl TryFrom<Row> for Record {
    type Error = Error;

    fn try_from(row: Row) -> Result<Self, Error> {
        Ok(Self {
            dough_temp: row.dough_temp_tenths_c,
            water_temp: row.water_temp_tenths_c,
            room_temp: row.room_temp_tenths_c,
            bulk_minutes: row
                .bulk_minutes
                .map(|m| u32::try_from(m).map_err(|_| Error::Corrupt("batch.bulk_minutes".into())))
                .transpose()?,
            oven: row.oven_note,
            rating: row
                .bake_result
                .map(|r| {
                    Rating::from_code(&r).ok_or_else(|| Error::Corrupt(format!("bake_result {r}")))
                })
                .transpose()?,
            next_time: row.next_time,
            notes: row.notes,
        })
    }
}

/// The batch's record.
///
/// # Errors
/// [`Error::NotFound`] when the batch does not exist.
pub async fn get(conn: &mut PgConnection, id: BatchId) -> Result<Record, Error> {
    sqlx::query_as!(
        Row,
        "SELECT dough_temp_tenths_c, water_temp_tenths_c, room_temp_tenths_c, bulk_minutes,
            oven_note, bake_result, next_time, notes
        FROM batch WHERE id = $1",
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound)?
    .try_into()
}

/// Saves one field of the record, at any status of the batch and on any day, and returns
/// the record as stored. Only that field's column is written; a change goes into the audit
/// log with the value before and after. The same value again changes nothing.
///
/// # Errors
/// [`Error::NotFound`]; [`Error::Invalid`] with [`Change::field`] for a value out of range.
pub async fn save(
    conn: &mut PgConnection,
    id: BatchId,
    change: Change,
    actor: Actor,
    clock: &dyn Clock,
) -> Result<Record, Error> {
    let change = change.checked()?;
    let mut tx = conn.begin().await?;
    batches::lock(&mut tx, id).await?;
    let before = get(&mut tx, id).await?;
    let old = change.current(&before);
    if old == change {
        tx.commit().await?;
        return Ok(before);
    }
    let batch = id.get();
    let query = match &change {
        Change::DoughTemp(t) => sqlx::query!(
            "UPDATE batch SET dough_temp_tenths_c = $2 WHERE id = $1",
            batch,
            *t
        ),
        Change::WaterTemp(t) => sqlx::query!(
            "UPDATE batch SET water_temp_tenths_c = $2 WHERE id = $1",
            batch,
            *t
        ),
        Change::RoomTemp(t) => sqlx::query!(
            "UPDATE batch SET room_temp_tenths_c = $2 WHERE id = $1",
            batch,
            *t
        ),
        Change::Bulk(m) => sqlx::query!(
            "UPDATE batch SET bulk_minutes = $2 WHERE id = $1",
            batch,
            m.map(|m| i32::try_from(m).unwrap_or(i32::MAX))
        ),
        Change::Oven(s) => sqlx::query!(
            "UPDATE batch SET oven_note = $2 WHERE id = $1",
            batch,
            s.as_str()
        ),
        Change::Rating(r) => sqlx::query!(
            "UPDATE batch SET bake_result = $2 WHERE id = $1",
            batch,
            r.map(Rating::code)
        ),
        Change::NextTime(s) => sqlx::query!(
            "UPDATE batch SET next_time = $2 WHERE id = $1",
            batch,
            s.as_str()
        ),
        Change::Notes(s) => sqlx::query!(
            "UPDATE batch SET notes = $2 WHERE id = $1",
            batch,
            s.as_str()
        ),
    };
    query.execute(&mut *tx).await?;
    audit::record(
        &mut tx,
        &Entry {
            entity: "batch",
            entity_id: batch,
            action: AUDIT_ACTION,
            before: Some(json!({ "field": old.field(), "value": old.json() })),
            after: Some(json!({ "field": change.field(), "value": change.json() })),
            actor,
            at: clock.now(),
        },
    )
    .await?;
    let after = get(&mut tx, id).await?;
    tx.commit().await?;
    Ok(after)
}

/// An earlier batch's record, for "Last time".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Earlier {
    pub batch_id: BatchId,
    pub bake_day_id: BakeDayId,
    pub code: BatchCode,
    pub record: Record,
}

struct EarlierRow {
    id: i64,
    bake_day_id: i64,
    code_days: i32,
    mix_no: i32,
    dough_temp_tenths_c: Option<i32>,
    water_temp_tenths_c: Option<i32>,
    room_temp_tenths_c: Option<i32>,
    bulk_minutes: Option<i32>,
    oven_note: String,
    bake_result: Option<String>,
    next_time: String,
    notes: String,
}

impl TryFrom<EarlierRow> for Earlier {
    type Error = Error;

    fn try_from(row: EarlierRow) -> Result<Self, Error> {
        Ok(Self {
            batch_id: BatchId::new(row.id),
            bake_day_id: BakeDayId::new(row.bake_day_id),
            code: BatchCode {
                date: from_epoch_days(row.code_days)?,
                mix_no: u32::try_from(row.mix_no)
                    .map_err(|_| Error::Corrupt("batch.mix_no".to_owned()))?,
            },
            record: Row {
                dough_temp_tenths_c: row.dough_temp_tenths_c,
                water_temp_tenths_c: row.water_temp_tenths_c,
                room_temp_tenths_c: row.room_temp_tenths_c,
                bulk_minutes: row.bulk_minutes,
                oven_note: row.oven_note,
                bake_result: row.bake_result,
                next_time: row.next_time,
                notes: row.notes,
            }
            .try_into()?,
        })
    }
}

/// "Last time": the most recent batch of the same recipe, any version, before this one (by
/// code: bake date, then number) whose record has anything in it.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn last_time(conn: &mut PgConnection, id: BatchId) -> Result<Option<Earlier>, Error> {
    sqlx::query_as!(
        EarlierRow,
        r#"SELECT p.id, p.bake_day_id, (p.code_date - date 'epoch') AS "code_days!", p.mix_no,
            p.dough_temp_tenths_c, p.water_temp_tenths_c, p.room_temp_tenths_c, p.bulk_minutes,
            p.oven_note, p.bake_result, p.next_time, p.notes
        FROM batch b
        JOIN recipe_version bv ON bv.id = b.recipe_version_id
        JOIN recipe_version pv ON pv.recipe_id = bv.recipe_id
        JOIN batch p ON p.recipe_version_id = pv.id
        WHERE b.id = $1 AND (p.code_date, p.mix_no) < (b.code_date, b.mix_no)
            AND (p.dough_temp_tenths_c IS NOT NULL OR p.water_temp_tenths_c IS NOT NULL
                OR p.room_temp_tenths_c IS NOT NULL OR p.bulk_minutes IS NOT NULL
                OR p.oven_note <> '' OR p.bake_result IS NOT NULL OR p.next_time <> ''
                OR p.notes <> '')
        ORDER BY p.code_date DESC, p.mix_no DESC
        LIMIT 1"#,
        id.get(),
    )
    .fetch_optional(conn)
    .await?
    .map(TryInto::try_into)
    .transpose()
}

/// The most recent batch of the recipe, any version, with a "Next time" note.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn latest_next_time(
    conn: &mut PgConnection,
    recipe: RecipeId,
) -> Result<Option<Earlier>, Error> {
    sqlx::query_as!(
        EarlierRow,
        r#"SELECT p.id, p.bake_day_id, (p.code_date - date 'epoch') AS "code_days!", p.mix_no,
            p.dough_temp_tenths_c, p.water_temp_tenths_c, p.room_temp_tenths_c, p.bulk_minutes,
            p.oven_note, p.bake_result, p.next_time, p.notes
        FROM batch p JOIN recipe_version pv ON pv.id = p.recipe_version_id
        WHERE pv.recipe_id = $1 AND p.next_time <> ''
        ORDER BY p.code_date DESC, p.mix_no DESC
        LIMIT 1"#,
        recipe.get(),
    )
    .fetch_optional(conn)
    .await?
    .map(TryInto::try_into)
    .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperatures_take_one_decimal_a_comma_or_a_dot_and_a_minus() {
        assert_eq!(parse_temp("26"), Some(260));
        assert_eq!(parse_temp("25,5"), Some(255));
        assert_eq!(parse_temp(" 25.5 "), Some(255));
        assert_eq!(parse_temp("24.5 °C"), Some(245));
        assert_eq!(parse_temp("24°"), Some(240));
        assert_eq!(parse_temp("-2"), Some(-20));
        assert_eq!(parse_temp("−1,5"), Some(-15));
        assert_eq!(parse_temp("0"), Some(0));
        for bad in [
            "", "25,55", "25,", ",5", "abc", "2 5", "--3", "99999", "1e2",
        ] {
            assert_eq!(parse_temp(bad), None, "{bad}");
        }
    }

    #[test]
    fn bulk_time_is_hours_and_minutes() {
        assert_eq!(parse_bulk("", ""), Some(None));
        assert_eq!(parse_bulk("4", "30"), Some(Some(270)));
        assert_eq!(parse_bulk("4", ""), Some(Some(240)));
        assert_eq!(parse_bulk("", "45"), Some(Some(45)));
        assert_eq!(parse_bulk(" 0 ", "0"), Some(Some(0)));
        assert_eq!(parse_bulk("4", "60"), None, "60 minutes is an hour");
        assert_eq!(parse_bulk("4,5", ""), None);
        assert_eq!(parse_bulk("-1", ""), None);
        assert_eq!(parse_bulk("x", "5"), None);
    }

    #[test]
    fn values_out_of_range_are_refused() {
        let invalid = |c: Change| matches!(c.checked(), Err(Error::Invalid(_)));
        assert!(invalid(Change::DoughTemp(Some(601))));
        assert!(invalid(Change::WaterTemp(Some(-51))));
        assert!(invalid(Change::RoomTemp(Some(1000))));
        assert!(!invalid(Change::DoughTemp(Some(600))));
        assert!(!invalid(Change::WaterTemp(Some(-50))));
        assert!(!invalid(Change::RoomTemp(None)));
        assert!(invalid(Change::Bulk(Some(MAX_BULK_MINUTES + 1))));
        assert!(!invalid(Change::Bulk(Some(MAX_BULK_MINUTES))));
        assert!(invalid(Change::Oven("x".repeat(MAX_OVEN_CHARS + 1))));
        assert!(!invalid(Change::Oven("x".repeat(MAX_OVEN_CHARS))));
        assert!(invalid(Change::NextTime(
            "x".repeat(MAX_NEXT_TIME_CHARS + 1)
        )));
        assert!(invalid(Change::Notes("x".repeat(MAX_NOTES_CHARS + 1))));
        assert!(invalid(Change::Notes("a\0b".to_owned())));
        assert_eq!(
            Change::NextTime("  korter bulk \n".to_owned())
                .checked()
                .ok(),
            Some(Change::NextTime("korter bulk".to_owned()))
        );
        assert!(matches!(
            Change::DoughTemp(Some(700)).checked(),
            Err(Error::Invalid("dough_temp"))
        ));
    }

    #[test]
    fn a_warm_dough_gets_a_second_look() {
        assert!(!dough_needs_a_look(400));
        assert!(dough_needs_a_look(401));
        assert!(!dough_needs_a_look(255));
    }

    #[test]
    fn ratings_round_trip() {
        for rating in Rating::ALL {
            assert_eq!(Rating::from_code(rating.code()), Some(rating));
        }
        assert_eq!(Rating::from_code("great"), None);
    }

    #[test]
    fn an_empty_record_is_empty() {
        assert!(Record::default().is_empty());
        let record = Record {
            rating: Some(Rating::Okay),
            ..Record::default()
        };
        assert!(!record.is_empty());
    }
}
