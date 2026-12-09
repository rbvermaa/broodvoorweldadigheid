//! Public site pages: the FAQ (F4e), the contact form (F4f, ADR 0018) and the privacy
//! statement (F12, ADR 0031).

use std::time::Duration;

use askama::Template;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Form, Router};
use catalog::markdown::Block;
use i18n::FluentArgs;
use notify::{Company, ComposeError, Composer, ContactMessage};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tower_sessions::Session;

use crate::bot_trap::{Traps, Verdict};
use crate::csrf;
use crate::pages::{self, Layout};
use crate::rate_limit;
use crate::state::AppState;

/// Ten messages at once per client, then one more every five minutes.
pub const SEND_BURST: u32 = 10;
const SEND_PERIOD: Duration = Duration::from_secs(5 * 60);
pub const NAME_MAX: usize = 100;
pub const MESSAGE_MAX: usize = 5000;
const EMAIL_MAX: usize = 254;

/// `/faq`, `/contact` and `/privacy`. Only sending the contact form is rate limited.
pub fn routes(state: &AppState) -> Router<AppState> {
    let send = rate_limit::apply(
        Router::new().route("/contact", post(send)),
        state,
        SEND_PERIOD,
        SEND_BURST,
    );
    Router::new()
        .route("/faq", get(faq))
        .route("/contact", get(contact))
        .route(PRIVACY_PATH, get(privacy))
        .merge(send)
}

pub const PRIVACY_PATH: &str = "/privacy";

struct Entry {
    id: i64,
    question: String,
    answer: Vec<Block>,
}

#[derive(Template)]
#[template(path = "faq.html")]
struct FaqPage<'a> {
    layout: Layout<'a>,
    entries: Vec<Entry>,
}

async fn faq(State(state): State<AppState>) -> Response {
    let published = match state.pool.acquire().await {
        Ok(mut conn) => catalog::faq::list_published(&mut conn).await,
        Err(error) => Err(catalog::Error::Db(error)),
    };
    let entries = match published {
        Ok(entries) => entries,
        Err(error) => {
            tracing::error!(%error, "cannot load the FAQ");
            return pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let page = FaqPage {
        layout: Layout::new(&state),
        entries: entries
            .into_iter()
            .map(|entry| Entry {
                id: entry.id.get(),
                answer: entry.answer(),
                question: entry.question,
            })
            .collect(),
    };
    pages::render(&state, StatusCode::OK, &page)
}

#[derive(Debug, Default, Deserialize)]
pub struct ContactForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    message: String,
    #[serde(flatten)]
    traps: Traps,
}

/// Translated error texts; empty means no error.
#[derive(Default)]
struct Errors {
    form: String,
    name: String,
    email: String,
    message: String,
}

impl Errors {
    fn any(&self) -> bool {
        [&self.form, &self.name, &self.email, &self.message]
            .iter()
            .any(|text| !text.is_empty())
    }
}

#[derive(Template)]
#[template(path = "contact.html")]
struct ContactPage<'a> {
    layout: Layout<'a>,
    form: ContactForm,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "contact-sent.html")]
struct SentPage<'a> {
    layout: Layout<'a>,
}

async fn contact(State(state): State<AppState>, session: Session) -> Response {
    let token = match csrf::token(&session).await {
        Ok(token) => token,
        Err(error) => return session_error(&state, &error),
    };
    form_page(
        &state,
        token,
        StatusCode::OK,
        ContactForm::default(),
        Errors::default(),
    )
}

async fn send(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<ContactForm>,
) -> Response {
    let token = match csrf::token(&session).await {
        Ok(token) => token,
        Err(error) => return session_error(&state, &error),
    };
    match form.traps.check(state.clock.now()) {
        Verdict::Person => {}
        Verdict::Bot => {
            tracing::info!("contact form: spam trap filled in, nothing sent");
            return sent(&state);
        }
        Verdict::TooFast => {
            let errors = Errors {
                form: text(&state, "contact-error-too-fast"),
                ..Errors::default()
            };
            return form_page(
                &state,
                token,
                StatusCode::UNPROCESSABLE_ENTITY,
                form,
                errors,
            );
        }
    }
    let errors = validate(&state, &form);
    if errors.any() {
        return form_page(
            &state,
            token,
            StatusCode::UNPROCESSABLE_ENTITY,
            form,
            errors,
        );
    }
    let dedupe_key = submission_key(&form);
    if let Err(error) = queue(&state, &form, Some(&dedupe_key)).await {
        tracing::error!(%error, "contact form: message not queued");
        return pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
    }
    sent(&state)
}

/// Queues the message for the bakery. Nothing is stored apart from the outbox row.
async fn queue(
    state: &AppState,
    form: &ContactForm,
    dedupe_key: Option<&str>,
) -> Result<(), QueueError> {
    let to = state
        .config
        .contact_email
        .clone()
        .ok_or(QueueError::NoAddress)?;
    let mut conn = state.pool.acquire().await?;
    let company = Company::load(&mut conn).await?;
    let email = Composer::new(&state.i18n, &company).contact_message(&ContactMessage {
        to,
        name: form.name.trim().to_owned(),
        email: form.email.trim().to_owned(),
        message: form.message.trim().to_owned(),
    })?;
    notify::enqueue(&mut conn, state.clock.as_ref(), &email, dedupe_key).await?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
enum QueueError {
    #[error("BAKERY_CONTACT_EMAIL is not set")]
    NoAddress,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Compose(#[from] ComposeError),
    #[error(transparent)]
    Outbox(#[from] notify::OutboxError),
}

fn validate(state: &AppState, form: &ContactForm) -> Errors {
    let name = form.name.trim();
    let email = form.email.trim();
    let message = form.message.trim();
    let mut errors = Errors::default();
    if name.is_empty() || form.name.chars().any(char::is_control) {
        errors.name = text(state, "contact-error-name");
    } else if name.chars().count() > NAME_MAX {
        errors.name = text(state, "contact-error-name-long");
    }
    if email.len() > EMAIL_MAX || !notify::is_address(email) {
        errors.email = text(state, "contact-error-email");
    }
    if message.is_empty()
        || message
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        errors.message = text(state, "contact-error-message");
    } else if message.chars().count() > MESSAGE_MAX {
        let mut args = FluentArgs::new();
        args.set("max", MESSAGE_MAX);
        errors.message = state
            .i18n
            .t("contact-error-message-long", Some(&args))
            .unwrap_or_default();
    }
    errors
}

/// Two posts of one shown form with the same message get the same key, so a double submit
/// or a retry queues one email. Fields are length-prefixed so no two different messages
/// share an input.
fn submission_key(form: &ContactForm) -> String {
    let mut hasher = Sha256::new();
    for part in [
        form.traps.shown(),
        form.name.trim(),
        form.email.trim(),
        form.message.trim(),
    ] {
        hasher.update(part.len().to_le_bytes());
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("contact:{hex}")
}

fn text(state: &AppState, id: &str) -> String {
    state.i18n.t(id, None).unwrap_or_else(|error| {
        tracing::error!(%error, id, "missing contact form text");
        String::new()
    })
}

fn sent(state: &AppState) -> Response {
    pages::render(
        state,
        StatusCode::OK,
        &SentPage {
            layout: Layout::new(state),
        },
    )
}

fn form_page(
    state: &AppState,
    token: String,
    status: StatusCode,
    form: ContactForm,
    errors: Errors,
) -> Response {
    let page = ContactPage {
        layout: Layout::new(state).with_csrf_token(token),
        form,
        errors,
    };
    pages::render(state, status, &page)
}

fn session_error(state: &AppState, error: &tower_sessions::session::Error) -> Response {
    tracing::error!(%error, "cannot use the session");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

struct Section {
    heading: String,
    body: Vec<Block>,
}

#[derive(Template)]
#[template(path = "privacy.html")]
struct PrivacyPage<'a> {
    layout: Layout<'a>,
    intro: Vec<Block>,
    company: Vec<String>,
    who: Vec<Block>,
    sections: Vec<Section>,
}

/// The numbers the privacy statement names, from the constants the code uses.
#[must_use]
fn privacy_args() -> FluentArgs<'static> {
    use domain::retention::{
        BUSINESS_RECORDS_YEARS, SENT_EMAIL, UNCONFIRMED, UNPAID_ORDER, VOTE_ADDRESS, days,
    };
    let mut args = FluentArgs::new();
    args.set("years", BUSINESS_RECORDS_YEARS);
    args.set("unpaid_days", days(UNPAID_ORDER));
    args.set("unconfirmed_days", days(UNCONFIRMED));
    args.set("email_days", days(SENT_EMAIL));
    args.set("vote_days", days(VOTE_ADDRESS));
    args.set("hold_minutes", orders::HOLD.as_mins());
    args.set("session_days", crate::session::IDLE_DAYS);
    args
}

const PRIVACY_SECTIONS: [(&str, &str); 6] = [
    ("privacy-page-collect-title", "privacy-page-collect"),
    ("privacy-page-basis-title", "privacy-page-basis"),
    ("privacy-page-share-title", "privacy-page-share"),
    ("privacy-page-cookies-title", "privacy-page-cookies"),
    ("privacy-page-keep-title", "privacy-page-keep"),
    ("privacy-page-rights-title", "privacy-page-rights"),
];

async fn privacy(State(state): State<AppState>) -> Response {
    let contact = match state.pool.acquire().await {
        Ok(mut conn) => catalog::company::contact(&mut conn).await,
        Err(error) => Err(catalog::Error::Db(error)),
    };
    let contact = match contact {
        Ok(contact) => contact,
        Err(error) => {
            tracing::error!(%error, "cannot load the company details");
            return pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    match privacy_page(&state, &contact) {
        Ok(page) => pages::render(&state, StatusCode::OK, &page),
        Err(error) => {
            tracing::error!(%error, "missing privacy text");
            pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

fn privacy_page<'a>(
    state: &'a AppState,
    contact: &catalog::company::CompanyContact,
) -> Result<PrivacyPage<'a>, i18n::I18nError> {
    let args = privacy_args();
    let markdown = |id: &str, args: Option<&FluentArgs>| {
        state
            .i18n
            .t(id, args)
            .map(|text| catalog::markdown::parse(&text))
    };
    let mut company = Vec::new();
    for (id, value) in [
        ("privacy-page-company-name", Some(&contact.name)),
        ("privacy-page-company-address", contact.address.as_ref()),
        ("privacy-page-company-kvk", contact.kvk.as_ref()),
    ] {
        if let Some(value) = value {
            let mut line = FluentArgs::new();
            line.set("value", value.as_str());
            company.push(state.i18n.t(id, Some(&line))?);
        }
    }
    let sections = PRIVACY_SECTIONS
        .iter()
        .map(|(title, body)| {
            Ok(Section {
                heading: state.i18n.t(title, None)?,
                body: markdown(body, Some(&args))?,
            })
        })
        .collect::<Result<_, i18n::I18nError>>()?;
    Ok(PrivacyPage {
        layout: Layout::new(state),
        intro: markdown("privacy-page-intro", None)?,
        company,
        who: markdown("privacy-page-who", None)?,
        sections,
    })
}
