use jiff::Timestamp;
use serde_json::Value;
use sqlx::PgConnection;

use crate::Error;

pub use db::audit::{Actor, Entry};

/// Appends an entry to the audit log; the table refuses updates and deletes. Call it in
/// the same transaction as the change.
///
/// # Errors
/// [`Error::Db`].
pub async fn record(conn: &mut PgConnection, entry: &Entry<'_>) -> Result<(), Error> {
    db::audit::record(conn, entry).await?;
    Ok(())
}

/// An audit entry as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    pub action: String,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub actor: String,
    pub at: Timestamp,
}

/// The audit entries of one entity, oldest first.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn history(
    conn: &mut PgConnection,
    entity: &str,
    entity_id: i64,
) -> Result<Vec<Logged>, Error> {
    sqlx::query!(
        r#"SELECT action, before::text AS before, after::text AS after, actor,
            (extract(epoch FROM at) * 1000000)::bigint AS "at_us!"
        FROM audit_log WHERE entity = $1 AND entity_id = $2 ORDER BY id"#,
        entity,
        entity_id,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        let json = |text: Option<String>| {
            text.map(|t| serde_json::from_str(&t))
                .transpose()
                .map_err(|e| Error::Corrupt(e.to_string()))
        };
        Ok(Logged {
            action: row.action,
            before: json(row.before)?,
            after: json(row.after)?,
            actor: row.actor,
            at: db::time::from_micros(row.at_us)?,
        })
    })
    .collect()
}
