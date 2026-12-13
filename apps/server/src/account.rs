//! Customer login by email magic link and the customer's order overview (spec, Security;
//! ADR 0029). The base for F4d, F11a and F12.

use std::collections::HashMap;
use std::time::Duration;

use askama::Template;
use auth::customer::{self, LINK_VALID, LinkRequest};
use axum::extract::{Path, Query, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use bakedays::PublicStatus;
use bakedays::calendar::PublicDrop;
use domain::{CustomerId, OrderId, ProductId};
use i18n::FluentArgs;
use notify::{Composer, LoginLink};
use orders::OrderStatus;
use serde::Deserialize;
use sqlx::PgConnection;
use tower_sessions::Session;

use crate::components::{AgainLink, OrderRow, Tone};
use crate::csrf;
use crate::customer_session;
use crate::donation;
use crate::pages::{self, Layout};
use crate::state::AppState;

pub const LOGIN_PATH: &str = "/inloggen";
pub const ORDERS_PATH: &str = "/mijn-bestellingen";
/// Asking for a link and using one: a burst of 5, then one every 12 seconds per client
/// (spec, Security).
pub const LOGIN_PERIOD: Duration = Duration::from_secs(12);
pub const LOGIN_BURST: u32 = 5;

/// The pages, behind the session and CSRF layers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(LOGIN_PATH, get(form))
        .route("/inloggen/{token}", get(link_page))
        .route(ORDERS_PATH, get(my_orders))
        .route("/mijn-bestellingen/{order}/ophalen", post(change_pickup))
        .route("/uitloggen", post(logout))
}

/// Asking for a link and using one, which the server rate limits together outside the
/// session and CSRF layers (ADR 0007).
pub fn login_routes() -> Router<AppState> {
    Router::new()
        .route(LOGIN_PATH, post(request_link))
        .route("/inloggen/{token}", post(use_link))
}

#[derive(Template)]
#[template(path = "account/login.html")]
struct LoginPage<'a> {
    layout: Layout<'a>,
    email: String,
    error: String,
}

#[derive(Template)]
#[template(path = "account/message.html")]
struct Message<'a> {
    layout: Layout<'a>,
    title: &'static str,
    text: &'static str,
    kind: &'static str,
    login_link: bool,
}

#[derive(Template)]
#[template(path = "account/link.html")]
struct LinkPage<'a> {
    layout: Layout<'a>,
    action: String,
}

#[derive(Template)]
#[template(path = "account/orders.html")]
struct OrdersPage<'a> {
    layout: Layout<'a>,
    signed_in_as: String,
    orders: Vec<OrderRow>,
    pickup_forms: Vec<PickupForm>,
    /// Saved donations the customer can still choose a charity for (F4d).
    donations: Vec<donation::ChooseForm>,
    contributions: Vec<orders::privacy::Contribution>,
    /// Whether the address gets drop alerts (F12).
    drop_alerts: bool,
    saved: bool,
    /// Why the account was not deleted, as a text id.
    refused: Option<&'static str>,
}

/// `?opgeslagen=1` after saving the drop-alert choice, `?verwijderen=open|zakelijk` when
/// deleting the account was refused (F12).
#[derive(Debug, Default, Deserialize)]
pub struct OrdersQuery {
    opgeslagen: Option<String>,
    ophalen: Option<String>,
    verwijderen: Option<String>,
}

fn refusal(reason: Option<&str>) -> Option<&'static str> {
    match reason {
        Some("open") => Some("privacy-refused-open"),
        Some("zakelijk") => Some("privacy-refused-business"),
        _ => None,
    }
}

#[derive(Deserialize)]
pub struct LoginForm {
    #[serde(default)]
    email: String,
}

const CHECK_MAIL: (&str, &str) = ("account-check-title", "account-check-text");
const LINK_FAILED: (&str, &str) = ("account-link-failed-title", "account-link-failed-text");

pub(crate) fn message(
    state: &AppState,
    status: StatusCode,
    (title, text): (&'static str, &'static str),
    kind: &'static str,
    login_link: bool,
) -> Response {
    pages::render(
        state,
        status,
        &Message {
            layout: Layout::new(state),
            title,
            text,
            kind,
            login_link,
        },
    )
}

/// For pages whose URL holds a secret or that show a customer's own data.
pub(crate) fn no_store(mut page: Response) -> Response {
    page.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    page
}

fn link_failed(state: &AppState) -> Response {
    message(state, StatusCode::NOT_FOUND, LINK_FAILED, "warning", true)
}

pub(crate) fn server_error(state: &AppState, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "customer login");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

/// The colour of an order status as a pill; a refunded order is neutral.
pub(crate) fn status_tone(status: OrderStatus) -> Option<Tone> {
    match status {
        OrderStatus::PendingPayment => Some(Tone::Warn),
        OrderStatus::Paid | OrderStatus::Confirmed | OrderStatus::PickedUp => Some(Tone::Ok),
        OrderStatus::Cancelled => Some(Tone::Alert),
        OrderStatus::Refunded => None,
    }
}

pub(crate) fn status_id(status: OrderStatus) -> &'static str {
    match status {
        OrderStatus::PendingPayment => "account-status-pending_payment",
        OrderStatus::Paid => "account-status-paid",
        OrderStatus::Confirmed => "account-status-confirmed",
        OrderStatus::PickedUp => "account-status-picked_up",
        OrderStatus::Cancelled => "account-status-cancelled",
        OrderStatus::Refunded => "account-status-refunded",
    }
}

async fn login_form(
    state: &AppState,
    session: &Session,
    status: StatusCode,
    email: String,
    error: String,
) -> Response {
    let token = match csrf::token(session).await {
        Ok(token) => token,
        Err(error) => return server_error(state, &error),
    };
    pages::render(
        state,
        status,
        &LoginPage {
            layout: Layout::new(state).with_csrf_token(token),
            email,
            error,
        },
    )
}

async fn form(State(state): State<AppState>, session: Session) -> Response {
    login_form(
        &state,
        &session,
        StatusCode::OK,
        String::new(),
        String::new(),
    )
    .await
}

/// Every well-formed address gets the same page, whether a customer has it, has asked too
/// often, or the email could not be composed: nobody learns who orders here.
async fn request_link(
    State(state): State<AppState>,
    session: Session,
    Form(input): Form<LoginForm>,
) -> Response {
    let email = input.email.trim();
    if !looks_like_email(email) {
        let error = match state.i18n.t("account-email-error", None) {
            Ok(text) => text,
            Err(error) => return server_error(&state, &error),
        };
        return login_form(
            &state,
            &session,
            StatusCode::UNPROCESSABLE_ENTITY,
            input.email,
            error,
        )
        .await;
    }
    if let Err(error) = queue_link(&state, email).await {
        tracing::error!(%error, "cannot send a login link");
    }
    message(&state, StatusCode::OK, CHECK_MAIL, "info", false)
}

/// The same loose check checkout makes, so every customer it stored can ask for a link.
pub(crate) fn looks_like_email(email: &str) -> bool {
    email.len() <= 254
        && !email.chars().any(|c| c.is_whitespace() || c.is_control())
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.contains('.') && !domain.contains('@')
        })
}

#[derive(Debug, thiserror::Error)]
enum QueueError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Customer(#[from] customer::Error),
    #[error(transparent)]
    Compose(#[from] notify::ComposeError),
    #[error(transparent)]
    Outbox(#[from] notify::OutboxError),
}

/// Issues the link and queues its email in one transaction, so a link that cannot be
/// mailed is never stored.
async fn queue_link(state: &AppState, email: &str) -> Result<(), QueueError> {
    let mut tx = state.pool.begin().await?;
    let link = match customer::request_link(&mut tx, email, state.clock.now()).await? {
        LinkRequest::Issued(link) => link,
        LinkRequest::Unknown | LinkRequest::Throttled => return Ok(()),
    };
    let company = notify::Company::load(&mut tx).await?;
    let composer = Composer::new(&state.i18n, &company);
    let mail = composer.login_link(&LoginLink {
        to: link.email,
        login_url: format!(
            "{}{LOGIN_PATH}/{}",
            state.config.public_url.trim_end_matches('/'),
            link.token.as_str()
        ),
        valid_minutes: LINK_VALID.as_mins(),
    })?;
    notify::enqueue_expiring(&mut tx, state.clock.as_ref(), &mail, None, link.expires_at).await?;
    tx.commit().await?;
    Ok(())
}

/// The page behind the link in the email. Signing in takes a press on its button, so a
/// mail scanner that opens the link does not use it up.
async fn link_page(
    State(state): State<AppState>,
    session: Session,
    Path(token): Path<String>,
) -> Response {
    let csrf = match csrf::token(&session).await {
        Ok(csrf) => csrf,
        Err(error) => return server_error(&state, &error),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    match customer::link_is_valid(&mut conn, &token, state.clock.now()).await {
        Ok(true) => no_store(pages::render(
            &state,
            StatusCode::OK,
            &LinkPage {
                layout: Layout::new(&state).with_csrf_token(csrf),
                action: format!("{LOGIN_PATH}/{token}"),
            },
        )),
        Ok(false) => link_failed(&state),
        Err(error) => server_error(&state, &error),
    }
}

async fn use_link(
    State(state): State<AppState>,
    session: Session,
    Path(token): Path<String>,
) -> Response {
    let redeemed = {
        let mut conn = match state.pool.acquire().await {
            Ok(conn) => conn,
            Err(error) => return server_error(&state, &error),
        };
        customer::redeem_link(&mut conn, &token, state.clock.now()).await
    };
    match redeemed {
        Ok(Some(id)) => match customer_session::sign_in(&state, &session, id).await {
            Ok(()) => Redirect::to(ORDERS_PATH).into_response(),
            Err(error) => server_error(&state, &error),
        },
        Ok(None) => link_failed(&state),
        Err(error) => server_error(&state, &error),
    }
}

struct PickupForm {
    action: String,
    name: String,
    label: String,
    slots: Vec<crate::components::SelectOption>,
}

fn pickup_forms(
    state: &AppState,
    choices: &[orders::manage::PickupOption],
) -> Result<Vec<PickupForm>, i18n::I18nError> {
    let zone = i18n::Amsterdam::new();
    let mut forms = Vec::new();
    for group in choices
        .chunk_by(|a, b| a.order == b.order)
        .filter(|options| options.len() > 1)
    {
        let order = group[0].order.get();
        let mut args = FluentArgs::new();
        args.set("number", group[0].number.to_string());
        let label = state.i18n.t("account-pickup", Some(&args))?;
        let mut slots = Vec::new();
        for choice in group {
            let mut args = FluentArgs::new();
            args.set("day", state.i18n.long_date(zone.date(choice.starts)));
            args.set("time", zone.time_range(choice.starts, choice.ends)?);
            args.set("place", choice.location.clone());
            slots.push(crate::components::SelectOption {
                value: choice.slot.get().to_string(),
                label: state.i18n.t("account-pickup-label", Some(&args))?,
                selected: choice.current,
            });
        }
        forms.push(PickupForm {
            action: format!("{ORDERS_PATH}/{order}/ophalen"),
            name: format!("slot-{order}"),
            label,
            slots,
        });
    }
    Ok(forms)
}

async fn change_pickup(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<i64>,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let me = match customer_session::current(&state, &session).await {
        Ok(Some(me)) => me,
        Ok(None) => return Redirect::to(LOGIN_PATH).into_response(),
        Err(error) => return server_error(&state, &error),
    };
    let refused = || Redirect::to("/mijn-bestellingen?ophalen=geweigerd").into_response();
    let Some(slot) = fields
        .get(&format!("slot-{id}"))
        .and_then(|s| s.parse::<i64>().ok())
    else {
        return refused();
    };
    let order = OrderId::new(id);
    let result: Result<(), jobs::order_emails::EmailError> = async {
        let mut tx = state.pool.begin().await.map_err(orders::Error::from)?;
        let clock = state.clock.as_ref();
        if orders::manage::change_own_pickup(
            &mut tx,
            clock,
            order,
            domain::PickupSlotId::new(slot),
            me.id,
        )
        .await?
        {
            jobs::order_emails::withdraw_reminder(&mut tx, order).await?;
            jobs::order_emails::refresh_confirmation(
                &mut tx,
                clock,
                &state.order_emails,
                order,
                orders::PaymentMode::Online,
            )
            .await?;
            jobs::order_emails::enqueue_pickup_moved(&mut tx, clock, &state.order_emails, order)
                .await?;
        }
        tx.commit().await.map_err(orders::Error::from)?;
        Ok(())
    }
    .await;
    match result {
        Ok(()) => Redirect::to("/mijn-bestellingen?opgeslagen=1").into_response(),
        Err(jobs::order_emails::EmailError::Orders(
            orders::Error::NotFound
            | orders::Error::SlotFull
            | orders::Error::SlotNotOnDay
            | orders::Error::DayFinal
            | orders::Error::WrongStatus(_)
            | orders::Error::PastDeadline
            | orders::Error::Invoiced,
        )) => refused(),
        Err(error) => server_error(&state, &error),
    }
}

async fn my_orders(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<OrdersQuery>,
) -> Response {
    let csrf = match csrf::token(&session).await {
        Ok(csrf) => csrf,
        Err(error) => return server_error(&state, &error),
    };
    let me = match customer_session::current(&state, &session).await {
        Ok(Some(me)) => me,
        Ok(None) => return Redirect::to(LOGIN_PATH).into_response(),
        Err(error) => return server_error(&state, &error),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => return server_error(&state, &error),
    };
    let list = match orders::order::for_customer(&mut conn, me.id).await {
        Ok(list) => list,
        Err(error) => return server_error(&state, &error),
    };
    let choices = match orders::manage::pickup_options(&mut conn, me.id, state.clock.now()).await {
        Ok(options) => options,
        Err(error) => return server_error(&state, &error),
    };
    let pickup_forms = match pickup_forms(&state, &choices) {
        Ok(forms) => forms,
        Err(error) => return server_error(&state, &error),
    };
    let again = match again_links(&state, &mut conn, me.id).await {
        Ok(again) => again,
        Err(error) => {
            tracing::error!(%error, "Mijn bestellingen without Bestel opnieuw");
            HashMap::new()
        }
    };
    let saved =
        match orders::donations::saved_of_customer(&mut conn, me.id, state.clock.now()).await {
            Ok(saved) => saved,
            Err(error) => return server_error(&state, &error),
        };
    let mut donations = Vec::with_capacity(saved.len());
    for saved in &saved {
        match donation::form(&state, &mut conn, saved, None, String::new()).await {
            Ok(form) => donations.push(form),
            Err(error) => return server_error(&state, &error),
        }
    }
    let contributions = match orders::privacy::contributions(&mut conn, me.id).await {
        Ok(history) => history,
        Err(error) => return server_error(&state, &error),
    };
    let drop_alerts = match notify::subscribers::of_address(&mut conn, &me.email).await {
        Ok(subscription) => subscription.is_some_and(|s| s.is_active()),
        Err(error) => return server_error(&state, &error),
    };
    std::mem::drop(conn);
    let page = orders_page(&state, &me.email, &list, again);
    match page {
        Ok((signed_in_as, orders)) => no_store(pages::render(
            &state,
            StatusCode::OK,
            &OrdersPage {
                layout: Layout::new(&state).with_csrf_token(csrf),
                signed_in_as,
                pickup_forms,
                orders,
                donations,
                contributions,
                drop_alerts,
                saved: query.opgeslagen.is_some(),
                refused: if query.ophalen.is_some() {
                    Some("account-pickup-refused")
                } else {
                    refusal(query.verwijderen.as_deref())
                },
            },
        )),
        Err(error) => server_error(&state, &error),
    }
}

fn orders_page(
    state: &AppState,
    email: &str,
    list: &[orders::order::CustomerOrder],
    mut again: HashMap<OrderId, Vec<AgainLink>>,
) -> Result<(String, Vec<OrderRow>), i18n::I18nError> {
    let t = |id: &str| state.i18n.t(id, None);
    let mut args = FluentArgs::new();
    args.set("email", email.to_owned());
    let signed_in_as = state.i18n.t("account-orders-signed-in-as", Some(&args))?;
    let rows = list
        .iter()
        .map(|order| {
            Ok(OrderRow {
                number: order.number.to_string(),
                href: format!("/bestelling/{}", order.status_token),
                date: state.i18n.long_date(order.date),
                status: t(status_id(order.status))?,
                tone: status_tone(order.status).map_or("", Tone::name),
                total: i18n::money(order.total.cents()),
                again: again.remove(&order.id).unwrap_or_default(),
            })
        })
        .collect::<Result<_, i18n::I18nError>>()?;
    Ok((signed_in_as, rows))
}

/// "Bestel opnieuw" per order that can be ordered again: a link to each open drop that
/// bakes one of its breads, named by date when there are several to choose from.
async fn again_links(
    state: &AppState,
    conn: &mut PgConnection,
    customer: CustomerId,
) -> Result<HashMap<OrderId, Vec<AgainLink>>, Box<dyn std::error::Error + Send + Sync>> {
    let candidates = orders::again::candidates(conn, customer).await?;
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }
    let mut open: Vec<(PublicDrop, Vec<ProductId>)> = Vec::new();
    for drop in crate::shop::coming(state, conn).await? {
        if drop.status == PublicStatus::Open {
            let orderable = crate::shop::orderable_again(state, conn, &drop).await?;
            open.push((drop, orderable));
        }
    }
    let mut links = HashMap::new();
    for (order, products) in candidates {
        let drops: Vec<&PublicDrop> = open
            .iter()
            .filter(|(_, orderable)| products.iter().any(|id| orderable.contains(id)))
            .map(|(drop, _)| drop)
            .collect();
        let several = drops.len() > 1;
        let mut list = Vec::with_capacity(drops.len());
        for drop in drops {
            let text = if several {
                let mut args = FluentArgs::new();
                args.set("date", crate::shop::drop_view(state, drop, true)?.date);
                state.i18n.t("account-orders-again-on", Some(&args))?
            } else {
                state.i18n.t("account-orders-again", None)?
            };
            list.push(AgainLink {
                href: format!(
                    "{}?{}={}#bestel-hetzelfde",
                    crate::shop::drop_path(drop.bake_day_id),
                    crate::shop::AGAIN_QUERY,
                    order.get()
                ),
                text,
            });
        }
        links.insert(order, list);
    }
    Ok(links)
}

async fn logout(State(state): State<AppState>, session: Session) -> Response {
    if let Err(error) = customer_session::sign_out(&state, &session).await {
        return server_error(&state, &error);
    }
    Redirect::to("/").into_response()
}

#[cfg(test)]
mod tests {
    use i18n::Translator;

    use super::*;

    #[test]
    fn every_text_exists() {
        let i18n = Translator::dutch().expect("Dutch texts");
        for (title, text) in [CHECK_MAIL, LINK_FAILED] {
            i18n.t(title, None).expect(title);
            i18n.t(text, None).expect(text);
        }
        for status in OrderStatus::ALL {
            let id = status_id(*status);
            i18n.t(id, None).expect(id);
        }
        for reason in ["open", "zakelijk"] {
            let id = refusal(Some(reason)).expect(reason);
            i18n.t(id, None).expect(id);
        }
        assert_eq!(refusal(Some("anders")), None);
    }
}
