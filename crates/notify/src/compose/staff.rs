//! The one email to staff: a sign-in link (F13, ADR 0062). Staff read English, so the
//! server composes it with the English translator (ADR 0060).

use super::{ComposeError, Composer, LoginLink, Parts, https};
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
