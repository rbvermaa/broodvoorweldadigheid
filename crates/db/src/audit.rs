use domain::{CustomerId, StaffUserId};
use jiff::Timestamp;
use serde_json::Value;
use sqlx::PgConnection;

use crate::time::to_micros;

/// Who made a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Actor {
    Customer(CustomerId),
    Staff(StaffUserId),
    /// A job or webhook, by name.
    System(&'static str),
}

impl Actor {
    /// `customer:12`, `staff:3`, `system:hold-expiry`
    #[must_use]
    pub fn to_db(self) -> String {
        match self {
            Self::Customer(id) => format!("customer:{}", id.get()),
            Self::Staff(id) => format!("staff:{}", id.get()),
            Self::System(name) => format!("system:{name}"),
        }
    }
}

/// One change to record: an entity, what happened, and its state before and after.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry<'a> {
    pub entity: &'a str,
    pub entity_id: i64,
    pub action: &'a str,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub actor: Actor,
    pub at: Timestamp,
}

/// Appends an entry to the audit log; the table refuses updates and deletes. Call it in
/// the same transaction as the change.
///
/// # Errors
/// The database error.
pub async fn record(conn: &mut PgConnection, entry: &Entry<'_>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO audit_log (entity, entity_id, action, before, after, actor, at)
        VALUES ($1, $2, $3, $4::text::jsonb, $5::text::jsonb, $6,
            timestamptz 'epoch' + $7::bigint * interval '1 microsecond')",
        entry.entity,
        entry.entity_id,
        entry.action,
        entry.before.as_ref().map(Value::to_string),
        entry.after.as_ref().map(Value::to_string),
        entry.actor.to_db(),
        to_micros(entry.at),
    )
    .execute(conn)
    .await?;
    Ok(())
}
