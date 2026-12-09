//! Notices to staff: sign-in changes (F13, ADR 0063) and payments that have to go back
//! (ADR 0012).

use domain::Clock;
use i18n::Translator;
use sqlx::PgConnection;

use crate::compose::{
    Company, ComposeError, Composer, PasskeyChange, PasskeyChanged, RefundDueNotice,
};
use crate::outbox::{OutboxError, enqueue};

#[derive(Debug, thiserror::Error)]
pub enum NoticeError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Compose(#[from] ComposeError),
    #[error(transparent)]
    Outbox(#[from] OutboxError),
}

/// Queues an English notice to every address in `owners` that `staff_name`'s passkeys
/// changed. Call it in the transaction that made the change.
///
/// # Errors
/// A database, compose or outbox error.
pub async fn queue_passkey_changed(
    conn: &mut PgConnection,
    english: &Translator,
    clock: &dyn Clock,
    owners: &[String],
    staff_name: &str,
    passkey_name: &str,
    change: PasskeyChange,
) -> Result<(), NoticeError> {
    if owners.is_empty() {
        return Ok(());
    }
    let company = Company::load(conn).await?;
    let composer = Composer::new(english, &company);
    let now = clock.now_in_bakery();
    let at = format!(
        "{}, {}",
        english.long_date(now.date()),
        i18n::time(now.time())
    );
    for to in owners {
        let mail = composer.staff_passkey_changed(&PasskeyChanged {
            to: to.clone(),
            staff_name: staff_name.to_owned(),
            passkey_name: passkey_name.to_owned(),
            change,
            at: at.clone(),
        })?;
        enqueue(conn, clock, &mail, None).await?;
    }
    Ok(())
}

/// Queues the English notice that a payment has to go back (ADR 0012) to the bakery, at
/// most once per `dedupe_key`. Call it in the transaction that marks the payment.
///
/// # Errors
/// A database, compose or outbox error.
pub async fn queue_refund_due(
    conn: &mut PgConnection,
    english: &Translator,
    clock: &dyn Clock,
    notice: &RefundDueNotice,
    dedupe_key: &str,
) -> Result<(), NoticeError> {
    let company = Company::load(conn).await?;
    let mail = Composer::new(english, &company).staff_refund_due(notice)?;
    enqueue(conn, clock, &mail, Some(dedupe_key)).await?;
    Ok(())
}
