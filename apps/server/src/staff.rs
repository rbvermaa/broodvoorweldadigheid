use std::net::SocketAddr;

use askama::Template;
use auth::oidc::{OidcError, PendingLogin};
use auth::staff::{self as repo, Error as StaffError};
use auth::{Permission, Role, StaffUser};
use axum::Extension;
use axum::extract::{ConnectInfo, Form, FromRequestParts, Query, State};
use axum::http::header::HOST;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use domain::StaffUserId;
use serde::Deserialize;
use tower_sessions::Session;

use crate::csrf;
use crate::pages::{self, Layout};
use crate::staff_session;
use crate::state::AppState;

pub const LOGIN_PATH: &str = "/staff/login";
pub const DEV_LOGIN_PATH: &str = "/staff/dev-login";
pub const CALLBACK_PATH: &str = "/staff/oidc/callback";
/// Starts a sign-in through Kanidm; 404 without OIDC.
pub const KANIDM_PATH: &str = "/staff/login/kanidm";

/// Headers a reverse proxy adds; a request carrying one did not come straight from the
/// developer's own machine.
const PROXY_HEADERS: [&str; 3] = ["forwarded", "x-forwarded-for", "x-real-ip"];

/// A signed-in, active staff member. Without one the request is sent to the login.
pub struct Staff(pub StaffUser);

impl Staff {
    /// # Errors
    /// `Forbidden`, which renders the Dutch 403 page, when the role lacks `permission`.
    pub fn require(&self, state: &AppState, permission: Permission) -> Result<(), Forbidden> {
        if self.0.role.can(permission) {
            Ok(())
        } else {
            tracing::warn!(
                staff = self.0.id.get(),
                ?permission,
                "role lacks permission"
            );
            Err(Forbidden(state.clone()))
        }
    }
}

pub struct Forbidden(AppState);

impl IntoResponse for Forbidden {
    fn into_response(self) -> Response {
        pages::error_with(
            &self.0,
            StatusCode::FORBIDDEN,
            "staff-forbidden-title",
            "staff-forbidden-text",
        )
    }
}

/// HTMX swaps a redirect's target into the page, so it gets `HX-Redirect` instead.
fn to_login(headers: &HeaderMap) -> Response {
    if headers.contains_key("hx-request") {
        let mut response = StatusCode::NO_CONTENT.into_response();
        response
            .headers_mut()
            .insert("hx-redirect", HeaderValue::from_static(LOGIN_PATH));
        response
    } else {
        Redirect::to(LOGIN_PATH).into_response()
    }
}

impl FromRequestParts<AppState> for Staff {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let server_error = || pages::error(state, StatusCode::INTERNAL_SERVER_ERROR);
        let session = Session::from_request_parts(parts, state)
            .await
            .map_err(|_| server_error())?;
        match staff_session::current(state, &session).await {
            Ok(Some(staff)) => {
                pages::note_staff_role(staff.role);
                Ok(Self(staff))
            }
            Ok(None) => Err(to_login(&parts.headers)),
            Err(error) => {
                tracing::error!(%error, "cannot load the staff login");
                Err(server_error())
            }
        }
    }
}

fn server_error(state: &AppState, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "staff session");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

fn not_allowed(state: &AppState) -> Response {
    pages::error_with(
        state,
        StatusCode::FORBIDDEN,
        "staff-not-allowed-title",
        "staff-not-allowed-text",
    )
}

/// The dev login only answers a browser on this machine that talks to the server directly.
fn dev_login_allowed(
    state: &AppState,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: &HeaderMap,
) -> bool {
    if !state.config.dev_staff_login {
        return false;
    }
    let local =
        peer.is_some_and(|Extension(ConnectInfo(peer))| peer.ip().to_canonical().is_loopback());
    let proxied = PROXY_HEADERS.iter().any(|name| headers.contains_key(*name));
    let host = headers.get(HOST).and_then(|host| host.to_str().ok());
    let local_host = host.is_some_and(is_local_host);
    if !local || proxied || !local_host {
        tracing::warn!(
            ?peer,
            proxied,
            host,
            "dev login refused for a request from elsewhere"
        );
    }
    local && !proxied && local_host
}

/// A page on `evil.example` that resolves to 127.0.0.1 (DNS rebinding) reaches a loopback
/// server too; its requests still carry `Host: evil.example`.
fn is_local_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((name, port)) if port.is_empty() || is_port(port) => name,
            _ => return false,
        },
        None => match host.split_once(':') {
            Some((name, port)) if is_port(port) => name,
            Some(_) => return false,
            None => host,
        },
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

fn is_port(suffix: &str) -> bool {
    suffix
        .strip_prefix(':')
        .unwrap_or(suffix)
        .parse::<u16>()
        .is_ok()
}

#[derive(Template)]
#[template(path = "staff/login.html")]
struct LoginPage<'a> {
    layout: Layout<'a>,
    action: &'static str,
    email: String,
    error: String,
    kanidm: Option<&'static str>,
    passkey: Option<crate::staff_passkey::SignInButton>,
    dev_login: Option<&'static str>,
}

/// The sign-in page: the passkey button unless the host is an IP address (ADR 0063), the
/// email form (ADR 0062), the Kanidm button when OIDC is configured,
/// and the dev login form only where [`dev_login_allowed`] lets it in.
pub(crate) async fn login_page(
    state: &AppState,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: &HeaderMap,
    session: &Session,
    status: StatusCode,
    email: String,
    error: String,
) -> Response {
    let token = match csrf::token(session).await {
        Ok(token) => token,
        Err(error) => return server_error(state, &error),
    };
    let passkey = match crate::staff_passkey::sign_in_button(state, session).await {
        Ok(passkey) => passkey,
        Err(error) => return server_error(state, &error),
    };
    pages::render(
        state,
        status,
        &LoginPage {
            layout: Layout::new(state).with_csrf_token(token),
            action: LOGIN_PATH,
            email,
            error,
            kanidm: state.staff_login.is_some().then_some(KANIDM_PATH),
            passkey,
            dev_login: dev_login_allowed(state, peer, headers).then_some(DEV_LOGIN_PATH),
        },
    )
}

const PENDING_KEY: &str = "staff_login_pending";

fn unavailable(state: &AppState) -> Response {
    pages::error_with(
        state,
        StatusCode::SERVICE_UNAVAILABLE,
        "staff-unavailable-title",
        "staff-unavailable-text",
    )
}

fn login_down(state: &AppState) -> Response {
    pages::error_with(
        state,
        StatusCode::SERVICE_UNAVAILABLE,
        "staff-login-down-title",
        "staff-login-down-text",
    )
}

fn login_failed(state: &AppState, status: StatusCode, reason: &str) -> Response {
    tracing::warn!(reason, "staff login failed");
    pages::error_with(
        state,
        status,
        "staff-login-failed-title",
        "staff-login-failed-text",
    )
}

pub async fn login(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    session: Session,
) -> Response {
    login_page(
        &state,
        peer,
        &headers,
        &session,
        StatusCode::OK,
        String::new(),
        String::new(),
    )
    .await
}

/// Sends the browser to Kanidm with a fresh state, nonce and PKCE challenge. Without
/// `OIDC_ISSUER` there is no Kanidm sign-in: 404.
pub async fn kanidm(State(state): State<AppState>, session: Session) -> Response {
    let Some(login) = state.staff_login.as_deref() else {
        return pages::error(&state, StatusCode::NOT_FOUND);
    };
    let provider = match login.provider(state.clock.now()).await {
        Ok(provider) => provider,
        Err(error) => {
            tracing::error!(error = %auth::oidc::error_chain(&error), "staff login unavailable");
            return login_down(&state);
        }
    };
    let (url, pending) = provider.begin();
    if let Err(error) = session.insert(PENDING_KEY, pending).await {
        return server_error(&state, &error);
    }
    Redirect::to(&url).into_response()
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub async fn callback(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let pending = match session.remove::<PendingLogin>(PENDING_KEY).await {
        Ok(Some(pending)) => pending,
        Ok(None) => return login_failed(&state, StatusCode::BAD_REQUEST, "no login pending"),
        Err(error) => return server_error(&state, &error),
    };
    if let Some(error) = query.error.as_deref() {
        let code: String = error
            .chars()
            .take(40)
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        return login_failed(&state, StatusCode::BAD_REQUEST, &code);
    }
    let (Some(code), Some(returned_state)) = (query.code, query.state) else {
        return login_failed(&state, StatusCode::BAD_REQUEST, "code or state missing");
    };
    let Some(login) = state.staff_login.as_deref() else {
        return unavailable(&state);
    };
    let now = state.clock.now();
    let provider = match login.provider(now).await {
        Ok(provider) => provider,
        Err(error) => {
            tracing::error!(error = %auth::oidc::error_chain(&error), "staff login unavailable");
            return login_down(&state);
        }
    };
    let identity = match provider
        .complete(login.http(), pending, &returned_state, &code, now)
        .await
    {
        Ok(identity) => identity,
        Err(OidcError::StateMismatch) => {
            return login_failed(&state, StatusCode::BAD_REQUEST, "state mismatch");
        }
        Err(OidcError::UnknownKey) => {
            login.forget();
            return login_failed(&state, StatusCode::FORBIDDEN, "unknown signing key");
        }
        Err(error @ OidcError::Unreachable(_)) => {
            tracing::error!(error = %auth::oidc::error_chain(&error), "staff login unavailable");
            return login_down(&state);
        }
        Err(error) => {
            let reason = auth::oidc::error_chain(&error);
            return login_failed(&state, StatusCode::FORBIDDEN, &reason);
        }
    };
    let user = match repo::sign_in(&state.pool, &identity, &state.config.bootstrap_owner).await {
        Ok(user) => user,
        Err(StaffError::Unknown | StaffError::Inactive(_)) => {
            tracing::warn!(sub = %identity.sub, "refused staff login");
            return not_allowed(&state);
        }
        Err(error) => return server_error(&state, &error),
    };
    if let Err(error) = staff_session::sign_in(&state, &session, &user).await {
        return server_error(&state, &error);
    }
    tracing::info!(staff = user.id.get(), role = %user.role, "staff logged in");
    Redirect::to("/staff").into_response()
}

#[derive(Debug, Deserialize)]
pub struct DevLogin {
    staff_id: String,
}

/// Signs in as any active staff member, no questions asked. Only routed with
/// `DEV_STAFF_LOGIN=true`, and only answered for a direct request from this machine.
pub async fn dev_login(
    State(state): State<AppState>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    session: Session,
    Form(form): Form<DevLogin>,
) -> Response {
    if !dev_login_allowed(&state, peer, &headers) {
        return pages::error(&state, StatusCode::NOT_FOUND);
    }
    let Ok(id) = form.staff_id.trim().parse::<i64>() else {
        return not_allowed(&state);
    };
    let user = match repo::find(&state.pool, StaffUserId::new(id)).await {
        Ok(Some(user)) if user.active => user,
        Ok(_) => return not_allowed(&state),
        Err(error) => return server_error(&state, &error),
    };
    if let Err(error) = staff_session::sign_in(&state, &session, &user).await {
        return server_error(&state, &error);
    }
    tracing::warn!(staff = user.id.get(), role = %user.role, "staff signed in through the dev login");
    Redirect::to("/staff").into_response()
}

pub async fn logout(State(state): State<AppState>, session: Session) -> Response {
    if let Err(error) = staff_session::sign_out(&state, &session).await {
        return server_error(&state, &error);
    }
    Redirect::to("/").into_response()
}

pub fn role_message(role: Role) -> &'static str {
    match role {
        Role::Owner => "staff-role-owner",
        Role::Baker => "staff-role-baker",
        Role::Counter => "staff-role-counter",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_host_names_count_as_local() {
        for host in [
            "localhost",
            "LOCALHOST:8080",
            "127.0.0.1",
            "127.0.0.1:8080",
            "[::1]",
            "[::1]:8080",
        ] {
            assert!(is_local_host(host), "{host}");
        }
        for host in [
            "evil.example",
            "evil.example:8080",
            "localhost.evil.example",
            "localhost:",
            "localhost:http",
            "127.0.0.2",
            "::1",
            "[::1]x",
            "[::2]:8080",
            "",
        ] {
            assert!(!is_local_host(host), "{host}");
        }
    }

    #[test]
    fn every_role_has_a_fluent_name() {
        let translator = i18n::Translator::dutch().expect("Dutch texts");
        let known = translator.message_ids();
        for id in Role::ALL.into_iter().map(role_message) {
            assert!(known.iter().any(|known| known == id), "missing {id}");
        }
    }
}
