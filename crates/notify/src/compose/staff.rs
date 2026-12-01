//! Emails to staff: a sign-in link (F13, ADR 0062) and passkey changes (ADR 0063). Staff
//! read English, so the server composes them with the English translator (ADR 0060).

use super::{ComposeError, Composer, LoginLink, Parts, PasskeyChange, PasskeyChanged, https};
use crate::content::{Block, Link};
use crate::email::{Email, EmailKind};

impl Composer<'_> {
    /// Only the company name in the footer: it goes to the bakery's own people.
    ///
    /// # Errors
    /// See [`Composer::order_confirmation`]; [`ComposeError::Company`] without a company
    /// name.
    pub fn staff_login_link(&self, link: &LoginLink) -> Result<Email, ComposeError> {
        let company = self.company.name.trim();
        if company.is_empty() {
            return Err(ComposeError::Company);
        }
        let parts = Parts {
            subject: self.t("email-staff-login-subject", &[])?,
            heading: self.t("email-staff-login-heading", &[])?,
            greeting: self.t("email-staff-login-greeting", &[])?,
            blocks: vec![
                Block::Paragraph(self.t(
                    "email-staff-login-intro",
                    &[("minutes", link.valid_minutes.to_string())],
                )?),
                Block::Button(Link {
                    label: self.t("email-staff-login-button", &[])?,
                    url: https(&link.login_url)?,
                }),
                Block::Paragraph(self.t("email-staff-login-ignore", &[])?),
            ],
            unsubscribe: None,
        };
        self.frame(
            EmailKind::StaffLoginLink,
            &link.to,
            parts,
            company.to_owned(),
            "email-staff-login-signoff",
        )
    }
}

impl Composer<'_> {
    /// To an owner when a staff member's passkeys change, so a passkey nobody expected
    /// does not go unnoticed (ADR 0063).
    ///
    /// # Errors
    /// See [`Composer::staff_login_link`].
    pub fn staff_passkey_changed(&self, change: &PasskeyChanged) -> Result<Email, ComposeError> {
        let company = self.company.name.trim();
        if company.is_empty() {
            return Err(ComposeError::Company);
        }
        let args = [
            ("staff", change.staff_name.clone()),
            ("passkey", change.passkey_name.clone()),
            ("at", change.at.clone()),
        ];
        let (subject, text) = match change.change {
            PasskeyChange::Added => (
                "email-staff-passkey-added-subject",
                "email-staff-passkey-added-text",
            ),
            PasskeyChange::Removed => (
                "email-staff-passkey-removed-subject",
                "email-staff-passkey-removed-text",
            ),
            PasskeyChange::Reset => (
                "email-staff-passkey-reset-subject",
                "email-staff-passkey-reset-text",
            ),
        };
        let parts = Parts {
            subject: self.t(subject, &args)?,
            heading: self.t("email-staff-passkey-heading", &[])?,
            greeting: self.t("email-staff-login-greeting", &[])?,
            blocks: vec![
                Block::Paragraph(self.t(text, &args)?),
                Block::Paragraph(self.t("email-staff-passkey-unexpected", &[])?),
            ],
            unsubscribe: None,
        };
        self.frame(
            EmailKind::StaffPasskeyChanged,
            &change.to,
            parts,
            company.to_owned(),
            "email-staff-login-signoff",
        )
    }
}
