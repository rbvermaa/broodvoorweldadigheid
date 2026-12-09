//! Staff passkeys (F13, ADR 0063): signing in on `/staff/login`, and "Your passkeys" under
//! `/staff/passkeys`. The page carries the options, so the browser's passkey prompt opens
//! straight from the tap (design/app.js); the answer comes back as JSON.

use askama::Template;
use auth::StaffUser;
use auth::passkey::{self, Error as PasskeyError, Passkey};
use auth::webauthn::{self, Assertion, Pending, RelyingParty, User};
use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use notify::PasskeyChange;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tower_sessions::Session;

use crate::backoffice::form::Fields;
use crate::backoffice::{self, Outcome, Rejection, fail, layout, path_id, t};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::staff_session;
use crate::state::AppState;

pub const SIGN_IN_PATH: &str = "/staff/login/passkey";
pub const SIGN_IN_OPTIONS_PATH: &str = "/staff/login/passkey/options";
pub const PATH: &str = "/staff/passkeys";
const SIGN_IN_KEY: &str = "passkey_sign_in";
const REGISTER_KEY: &str = "passkey_register";
const RP_NAME: &str = "Brood voor Weldadigheid";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page).post(register))
        .route("/staff/passkeys/{id}/name", post(rename))
        .route("/staff/passkeys/{id}/delete", post(remove))
}

/// Our relying party, from `PUBLIC_URL`; `None` in LAN mode, where the host is an IP
/// address and staff use the email link.
pub fn relying_party(state: &AppState) -> Option<RelyingParty> {
    RelyingParty::from_public_url(&state.config.public_url, RP_NAME)
}

/// What the sign-in page needs for its passkey button.
pub struct SignInButton {
    pub options_from: &'static str,
    pub action: &'static str,
}

/// The passkey button of the login page; `None` without passkeys (LAN mode). The page
/// carries no challenge: app.js asks [`sign_in_options`] for one when the page loads, so
/// only a browser that can use it starts a session (ADR 0071).
pub fn sign_in_button(state: &AppState) -> Option<SignInButton> {
    relying_party(state).map(|_| SignInButton {
        options_from: SIGN_IN_OPTIONS_PATH,
        action: SIGN_IN_PATH,
    })
}

/// `POST /staff/login/passkey/options`: a fresh sign-in challenge, kept in the session.
pub async fn sign_in_options(State(state): State<AppState>, session: Session) -> Response {
    let Some(rp) = relying_party(&state) else {
        return pages::error(&state, StatusCode::NOT_FOUND);
    };
    match start_sign_in(&state, &rp, &session).await {
        Ok(options) => Json(json!({ "options": options })).into_response(),
        Err(error) => json_server_error(&state, &error),
    }
}

async fn start_sign_in(
    state: &AppState,
    rp: &RelyingParty,
    session: &Session,
) -> Result<Value, String> {
    let (options, pending) =
        webauthn::start_sign_in(rp, state.clock.now()).map_err(|e| e.to_string())?;
    session
        .insert(SIGN_IN_KEY, &pending)
        .await
        .map_err(|e| e.to_string())?;
    Ok(options)
}

#[derive(Deserialize)]
pub struct Answer {
    credential: Value,
    #[serde(default)]
    name: String,
}

fn json_error(
    state: &AppState,
    status: StatusCode,
    text: &str,
    options: Option<Value>,
) -> Response {
    let mut body = json!({ "error": t(state, text) });
    if let Some(options) = options {
        body["options"] = options;
    }
    (status, Json(body)).into_response()
}

fn json_server_error(state: &AppState, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "passkey");
    json_error(
        state,
        StatusCode::INTERNAL_SERVER_ERROR,
        "staff-passkey-failed",
        None,
    )
}

fn redirect_json(target: &str) -> Response {
    Json(json!({ "redirect": target })).into_response()
}

/// `POST /staff/login/passkey`: checks the answer against the challenge in the session and
/// signs the staff member in. A failure answers with a new challenge, so the button works
/// again without reloading the page.
pub async fn sign_in(
    State(state): State<AppState>,
    session: Session,
    Json(answer): Json<Answer>,
) -> Response {
    let Some(rp) = relying_party(&state) else {
        return pages::error(&state, StatusCode::NOT_FOUND);
    };
    let pending = match session.remove::<Pending>(SIGN_IN_KEY).await {
        Ok(pending) => pending,
        Err(error) => return json_server_error(&state, &error),
    };
    let now = state.clock.now();
    let result = match (
        pending,
        Assertion::from_json(&answer.credential.to_string()),
    ) {
        (None, _) => Err(PasskeyError::WebAuthn(webauthn::Error::ChallengeExpired)),
        (Some(_), Err(error)) => Err(error.into()),
        (Some(pending), Ok(assertion)) => {
            passkey::sign_in(&state.pool, &rp, pending, &assertion, now).await
        }
    };
    let (user, login) = match result {
        Ok(signed_in) => signed_in,
        Err(PasskeyError::Staff(error)) => return json_server_error(&state, &error),
        Err(error) => {
            tracing::warn!(%error, "staff passkey sign-in refused");
            let text = match error {
                PasskeyError::WebAuthn(webauthn::Error::ChallengeExpired) => {
                    "staff-passkey-expired"
                }
                _ => "staff-passkey-failed",
            };
            return match start_sign_in(&state, &rp, &session).await {
                Ok(options) => json_error(&state, StatusCode::BAD_REQUEST, text, Some(options)),
                Err(error) => json_server_error(&state, &error),
            };
        }
    };
    if let Err(error) = staff_session::adopt(&state, &session, &login).await {
        return json_server_error(&state, &error);
    }
    tracing::info!(staff = user.id.get(), role = %user.role, "staff signed in with a passkey");
    redirect_json("/staff")
}

#[derive(Serialize, Deserialize)]
struct Registration {
    staff: i64,
    pending: Pending,
}

/// A row on "Your passkeys".
struct Row {
    id: i64,
    name: String,
    created: String,
    used: String,
    synced: bool,
    rename_action: String,
    field: String,
    dialog: String,
    remove_action: String,
    remove_text: String,
}

#[derive(Template)]
#[template(path = "staff/passkeys.html")]
struct Page<'a> {
    layout: Layout<'a>,
    rows: Vec<Row>,
    options: Option<String>,
    action: &'static str,
    prompt: bool,
    saved: bool,
    last: bool,
    duplicate: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct PageQuery {
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    opgeslagen: Option<String>,
    #[serde(default)]
    last: Option<String>,
    #[serde(default)]
    duplicate: Option<String>,
}

fn when(state: &AppState, at: jiff::Timestamp) -> String {
    let local = domain::in_bakery_time(at);
    format!(
        "{}, {}",
        state.staff_i18n.short_date_with_year(local.date()),
        i18n::time(local.time())
    )
}

fn rows(state: &AppState, passkeys: Vec<Passkey>) -> Vec<Row> {
    passkeys
        .into_iter()
        .map(|p| Row {
            rename_action: format!("{PATH}/{}/name", p.id),
            field: format!("name-{}", p.id),
            dialog: format!("remove-passkey-{}", p.id),
            remove_action: format!("{PATH}/{}/delete", p.id),
            remove_text: backoffice::t_with(
                state,
                "staff-passkeys-remove-confirm",
                &[("name", p.name.clone())],
            ),
            created: when(state, p.created_at),
            used: p
                .last_used_at
                .map_or_else(|| t(state, "staff-passkeys-never"), |at| when(state, at)),
            synced: p.synced,
            id: p.id,
            name: p.name,
        })
        .collect()
}

/// A fresh registration challenge for `staff`, kept in the session; the options for the
/// browser.
async fn start_registration(
    state: &AppState,
    rp: &RelyingParty,
    session: &Session,
    staff: &StaffUser,
) -> Result<Value, String> {
    let mut conn = state.pool.acquire().await.map_err(|e| e.to_string())?;
    let handle = passkey::user_handle(&mut conn, staff.id)
        .await
        .map_err(|e| e.to_string())?;
    let exclude = passkey::credential_ids(&mut conn, staff.id)
        .await
        .map_err(|e| e.to_string())?;
    let user = User {
        handle: &handle,
        name: staff.email.as_deref().unwrap_or(&staff.name),
        display_name: &staff.name,
    };
    let (options, pending) = webauthn::start_registration(rp, &user, &exclude, state.clock.now())
        .map_err(|e| e.to_string())?;
    let registration = Registration {
        staff: staff.id.get(),
        pending,
    };
    session
        .insert(REGISTER_KEY, &registration)
        .await
        .map_err(|e| e.to_string())?;
    Ok(options)
}

/// `GET /staff/passkeys`: every staff member's own passkeys, whatever their role.
pub async fn page(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Query(query): Query<PageQuery>,
) -> Response {
    let run = async {
        let staff = staff.0;
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let passkeys = passkey::list(&mut conn, staff.id)
            .await
            .map_err(|e| fail(&state, &e))?;
        drop(conn);
        let options = match relying_party(&state) {
            None => None,
            Some(rp) => Some(
                start_registration(&state, &rp, &session, &staff)
                    .await
                    .map_err(|e| fail(&state, &e))?
                    .to_string(),
            ),
        };
        let page = Page {
            layout: layout(&state, &session).await?,
            rows: rows(&state, passkeys),
            options,
            action: PATH,
            prompt: query.prompt.is_some(),
            saved: query.opgeslagen.is_some(),
            last: query.last.is_some(),
            duplicate: query.duplicate.is_some(),
        };
        Ok::<_, Rejection>(pages::render(&state, StatusCode::OK, &page))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

/// `POST /staff/passkeys`: stores a new passkey for the signed-in staff member and tells
/// the owners.
pub async fn register(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    Json(answer): Json<Answer>,
) -> Response {
    let staff = staff.0;
    let Some(rp) = relying_party(&state) else {
        return pages::error(&state, StatusCode::NOT_FOUND);
    };
    let registration = match session.remove::<Registration>(REGISTER_KEY).await {
        Ok(registration) => registration,
        Err(error) => return json_server_error(&state, &error),
    };
    let refused = async |text: &str| match start_registration(&state, &rp, &session, &staff).await {
        Ok(options) => json_error(&state, StatusCode::BAD_REQUEST, text, Some(options)),
        Err(error) => json_server_error(&state, &error),
    };
    let Some(registration) = registration.filter(|r| r.staff == staff.id.get()) else {
        return refused("staff-passkey-expired").await;
    };
    let now = state.clock.now();
    let new = match webauthn::finish_registration(
        &rp,
        registration.pending,
        &answer.credential.to_string(),
        now,
    ) {
        Ok(new) => new,
        Err(error) => {
            tracing::warn!(%error, staff = staff.id.get(), "passkey registration refused");
            let text = if error == webauthn::Error::ChallengeExpired {
                "staff-passkey-expired"
            } else {
                "staff-passkey-failed"
            };
            return refused(text).await;
        }
    };
    let name = passkey::clean_name(&answer.name);
    let stored = async {
        let mut tx = state.pool.begin().await?;
        passkey::add(&mut tx, staff.id, &new, &name, now).await?;
        notify_owners(&state, &mut tx, &staff.name, &name, PasskeyChange::Added).await?;
        tx.commit().await?;
        Ok::<_, ChangeError>(())
    };
    match stored.await {
        Ok(()) => {
            tracing::info!(staff = staff.id.get(), "staff passkey added");
            redirect_json(&format!("{PATH}?opgeslagen=1"))
        }
        Err(ChangeError::Passkey(PasskeyError::DuplicateCredential)) => {
            redirect_json(&format!("{PATH}?duplicate=1"))
        }
        Err(ChangeError::Passkey(
            error @ (PasskeyError::UnknownCredential | PasskeyError::WebAuthn(_)),
        )) => {
            tracing::warn!(%error, staff = staff.id.get(), "passkey not stored");
            refused("staff-passkey-failed").await
        }
        Err(error) => json_server_error(&state, &error),
    }
}

#[derive(Debug, thiserror::Error)]
enum ChangeError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Passkey(#[from] PasskeyError),
    #[error(transparent)]
    Notice(#[from] notify::staff::NoticeError),
}

async fn notify_owners(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    staff_name: &str,
    passkey_name: &str,
    change: PasskeyChange,
) -> Result<(), ChangeError> {
    let owners = passkey::owner_addresses(conn).await?;
    notify::staff::queue_passkey_changed(
        conn,
        &state.staff_i18n,
        state.clock.as_ref(),
        &owners,
        staff_name,
        passkey_name,
        change,
    )
    .await?;
    Ok(())
}

/// The name comes in field `name-{id}`, so every row's field has its own id.
pub async fn rename(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
    Form(fields): Form<Fields>,
) -> Response {
    let run = async {
        let id = path_id(&state, &id)?;
        let name = fields.text(&format!("name-{id}"));
        let mut conn = state.pool.acquire().await.map_err(|e| fail(&state, &e))?;
        let renamed = passkey::rename(&mut conn, staff.0.id, id, name)
            .await
            .map_err(|e| fail(&state, &e))?;
        if !renamed {
            return Err(backoffice::not_found(&state).into());
        }
        Ok(backoffice::saved(&headers, PATH))
    };
    run.await.unwrap_or_else(Rejection::into_response)
}

pub async fn remove(
    State(state): State<AppState>,
    staff: Staff,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let run = async {
        let staff = staff.0;
        let id = path_id(&state, &id)?;
        let removed = async {
            let mut tx = state.pool.begin().await?;
            let Some(name) = passkey::remove(&mut tx, staff.id, id).await? else {
                return Ok(None);
            };
            notify_owners(&state, &mut tx, &staff.name, &name, PasskeyChange::Removed).await?;
            tx.commit().await?;
            Ok::<_, ChangeError>(Some(name))
        };
        match removed.await {
            Ok(Some(_)) => {
                tracing::info!(staff = staff.id.get(), "staff passkey removed");
                Ok(backoffice::saved(&headers, PATH))
            }
            Ok(None) => Err(backoffice::not_found(&state).into()),
            Err(ChangeError::Passkey(PasskeyError::LastSignInMethod)) => {
                Ok(backoffice::redirect(&headers, format!("{PATH}?last=1")))
            }
            Err(error) => Err(fail(&state, &error).into()),
        }
    };
    let outcome: Outcome = run.await;
    outcome.unwrap_or_else(Rejection::into_response)
}

/// Where the email link lands: the passkeys page with a nudge when the staff member has
/// no passkey yet and passkeys work here, else the back office.
pub async fn after_link_sign_in(state: &AppState, staff: domain::StaffUserId) -> String {
    if relying_party(state).is_none() {
        return "/staff".to_string();
    }
    let none = match state.pool.acquire().await {
        Ok(mut conn) => passkey::list(&mut conn, staff)
            .await
            .is_ok_and(|list| list.is_empty()),
        Err(_) => false,
    };
    if none {
        format!("{PATH}?prompt=1")
    } else {
        "/staff".to_string()
    }
}
