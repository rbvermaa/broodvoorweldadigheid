//! The message of `cli mail test`, to check the SMTP relay before going live.

use i18n::Translator;
use jiff::Timestamp;

use super::{Company, ComposeError, Composer, Parts};
use crate::content::Block;
use crate::email::{EmailKind, OutgoingEmail};

/// A short Dutch message to `to`. It is sent straight to the relay, never queued, and
/// needs no database: the footer carries only the shop's name.
///
/// # Errors
/// [`ComposeError::Address`] for a bad recipient, or a missing Fluent message.
pub fn test_message(
    dutch: &Translator,
    to: &str,
    now: Timestamp,
) -> Result<OutgoingEmail, ComposeError> {
    let name = dutch.t("app-name", None)?;
    let company = Company {
        name: name.clone(),
        address: String::new(),
        kvk: String::new(),
    };
    let composer = Composer::new(dutch, &company);
    let parts = Parts {
        subject: composer.t("email-test-subject", &[])?,
        heading: composer.t("email-test-heading", &[])?,
        greeting: composer.greeting(None)?,
        blocks: vec![Block::Paragraph(composer.t("email-test-text", &[])?)],
        unsubscribe: None,
    };
    let email = composer.frame(EmailKind::TestMessage, to, parts, name, "email-signoff")?;
    Ok(OutgoingEmail {
        id: format!("mail-test-{}", now.as_nanosecond()),
        date: now,
        email,
    })
}
