//! Emails to staff: a sign-in link (F13, ADR 0062), passkey changes (ADR 0063) and a
//! payment that has to go back (ADR 0012). Staff read English, so the server composes them
//! with the English translator (ADR 0060).

use super::{
    ComposeError, Composer, LoginLink, Parts, PasskeyChange, PasskeyChanged, RefundDueNotice, https,
};
use crate::content::{Block, Link};
use crate::email::{Email, EmailKind};

impl Composer<'_> {
    /// # Errors
    /// See [`Composer::staff_login_link`].
    pub fn staff_daily(&self, to: &str, body: &str) -> Result<Email, ComposeError> {
        let subject = self.t("ops-title", &[])?;
        let parts = Parts {
            heading: subject.clone(),
            subject,
            greeting: self.t("email-staff-login-greeting", &[])?,
            blocks: vec![Block::Paragraph(body.to_owned())],
            unsubscribe: None,
        };
        self.frame(
            EmailKind::StaffDaily,
            to,
            parts,
            self.company.name.clone(),
            "email-staff-login-signoff",
        )
    }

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

impl Composer<'_> {
    /// To the bakery's contact address when a payment is marked refund due, so the owner
    /// refunds it from the order page.
    ///
    /// # Errors
    /// See [`Composer::staff_login_link`]; also an amount of zero or less.
    pub fn staff_refund_due(&self, notice: &RefundDueNotice) -> Result<Email, ComposeError> {
        let company = self.company.name.trim();
        if company.is_empty() {
            return Err(ComposeError::Company);
        }
        if notice.amount <= domain::Money::ZERO {
            return Err(ComposeError::Refund(notice.amount.cents()));
        }
        let args = [
            ("number", notice.order_number.clone()),
            ("amount", self.i18n.money(notice.amount.cents())),
        ];
        let parts = Parts {
            subject: self.t("email-staff-refund-due-subject", &args)?,
            heading: self.t("email-staff-refund-due-heading", &[])?,
            greeting: self.t("email-staff-login-greeting", &[])?,
            blocks: vec![
                Block::Paragraph(self.t("email-staff-refund-due-text", &args)?),
                Block::Paragraph(self.t(&notice.reason, &[])?),
                Block::Paragraph(self.t("email-staff-refund-due-action", &[])?),
                Block::Button(Link {
                    label: self.t("email-staff-refund-due-button", &[])?,
                    url: https(&notice.order_url)?,
                }),
            ],
            unsubscribe: None,
        };
        self.frame(
            EmailKind::StaffRefundDue,
            &notice.to,
            parts,
            company.to_owned(),
            "email-staff-login-signoff",
        )
    }
}
