//! `cli mail test`: one message through the SMTP relay the server uses (ADR 0068).

use std::path::Path;

use clap::Args;
use notify::{EmailSender, SendError, SmtpConfig, SmtpConfigError, SmtpSender};

#[derive(Debug, Args)]
pub struct TestArgs {
    #[arg(long, env = "MAIL_TEST_TO", help = "where the test email goes")]
    pub to: String,
    #[arg(long, env = "SMTP_HOST")]
    pub smtp_host: Option<String>,
    #[arg(long, env = "SMTP_PORT")]
    pub smtp_port: Option<String>,
    #[arg(long, env = "SMTP_TLS", help = "starttls (default), tls or none")]
    pub smtp_tls: Option<String>,
    #[arg(long, env = "SMTP_USERNAME")]
    pub smtp_username: Option<String>,
    #[arg(long, env = "SMTP_PASSWORD_FILE")]
    pub smtp_password_file: Option<String>,
    #[arg(long, env = "MAIL_FROM")]
    pub mail_from: Option<String>,
    #[arg(
        long,
        env = "BAKERY_CONTACT_EMAIL",
        help = "where replies to customer mails go"
    )]
    pub bakery_contact_email: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0:?} is not an email address")]
    BadRecipient(String),
    #[error(transparent)]
    Config(#[from] SmtpConfigError),
    #[error(transparent)]
    Compose(#[from] notify::ComposeError),
    #[error(transparent)]
    I18n(#[from] i18n::I18nError),
    #[error("the relay {relay} did not take the test email: {error}")]
    Send { relay: String, error: SendError },
}

impl TestArgs {
    /// The same reading of the settings as the server's (`SmtpConfig::from_lookup`).
    fn config(&self) -> Result<SmtpConfig, SmtpConfigError> {
        SmtpConfig::from_lookup(
            |key| {
                match key {
                    "SMTP_HOST" => &self.smtp_host,
                    "SMTP_PORT" => &self.smtp_port,
                    "SMTP_TLS" => &self.smtp_tls,
                    "SMTP_USERNAME" => &self.smtp_username,
                    "SMTP_PASSWORD_FILE" => &self.smtp_password_file,
                    "MAIL_FROM" => &self.mail_from,
                    "BAKERY_CONTACT_EMAIL" => &self.bakery_contact_email,
                    _ => &None,
                }
                .clone()
            },
            |path: &Path| std::fs::read_to_string(path).map_err(|error| error.to_string()),
        )
    }
}

/// Sends the test message and returns the line to print.
///
/// # Errors
/// [`Error`] for a bad recipient or setting, or when the relay does not take the message.
pub async fn test(args: &TestArgs, now: jiff::Timestamp) -> Result<String, Error> {
    let to = args.to.trim();
    if !notify::is_address(to) {
        return Err(Error::BadRecipient(to.to_owned()));
    }
    let config = args.config()?;
    let relay = format!("{}:{}", config.host, config.port);
    let message = notify::test_message(&i18n::Translator::dutch()?, to, now)?;
    SmtpSender::new(&config)?
        .send(&message)
        .await
        .map_err(|error| Error::Send {
            relay: relay.clone(),
            error,
        })?;
    let replies = match &config.reply_to {
        Some(reply_to) => format!(", replies to {}", reply_to.email),
        None => String::new(),
    };
    Ok(format!(
        "the relay {relay} took a test email from {} to {to}{replies}{}",
        config.from.email,
        if config.username.is_some() {
            " (with a login)"
        } else {
            " (without a login)"
        }
    ))
}
