//! The public webshop: drop calendar, menu, cart, checkout, order status and the Mollie
//! webhook (F1a, F4, F4b, F4c, F5). See ADR 0015.

mod again;
mod cart;
mod checkout;
mod drops;
mod lookups;
pub mod money;
mod order;
mod recovery;
mod webhook;

use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use bakedays::calendar::{PublicDrop, public_drops};
use bakedays::{PublicStatus, days};
use domain::{BakeDayId, in_bakery_time};
use i18n::{Amsterdam, FluentArgs};
use orders::Orders;
use sqlx::PgConnection;
use tower_sessions::Session;

use crate::components::{Drop, DropCharity, DropMoment, DropOrdering, DropPickup, DropStatus};
use crate::pages;
use crate::state::AppState;

pub(crate) use again::{
    DEFAULTS_KEY as AGAIN_DEFAULTS_KEY, QUERY as AGAIN_QUERY, orderable as orderable_again,
};
pub(crate) use checkout::LAST_ORDER_KEY;
pub(crate) use drops::{Featured, coming, for_home};
pub use lookups::PaymentLookups;
pub use recovery::{recheck_order, recover_payments, run_recovery};
pub use webhook::{TryAgain, settle};

const CART_KEY: &str = "cart";
/// Checkout: a burst of 5 tries, then one every 12 seconds per client (spec, Security).
pub const CHECKOUT_PERIOD: Duration = Duration::from_secs(12);
pub const CHECKOUT_BURST: u32 = 5;
/// Checkout views and basket edits fetch payment methods without starting a payment.
pub const PREVIEW_PERIOD: Duration = Duration::from_secs(3);
pub const PREVIEW_BURST: u32 = 12;
/// The webhook: 120 calls at once, then one every second per client. Mollie calls from a
/// few addresses, once per status change of a payment, and tries again after a 429.
pub const WEBHOOK_PERIOD: Duration = Duration::from_secs(1);
pub const WEBHOOK_BURST: u32 = 120;

/// Pages and htmx actions behind the session and CSRF layers.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/drops", get(drops::calendar))
        .route("/drops.ics", get(drops::ical))
        .route("/drops/{id}", get(drops::menu))
        .route("/drops/{id}/mandje", post(cart::update))
        .route("/drops/{id}/opnieuw", post(again::fill))
        .route("/drops/{id}/afrekenen/wissen", post(checkout::forget))
        .route("/bestelling/{token}", get(order::page))
}

pub(crate) fn preview_routes() -> Router<AppState> {
    Router::new().route(
        "/drops/{id}/afrekenen",
        get(checkout::form).post(checkout::edit),
    )
}

pub(crate) fn photo_routes() -> Router<AppState> {
    Router::new().route(
        "/drops/{id}/foto/{product}/{kind}/{size}",
        get(drops::photo),
    )
}

/// The checkout POST and "Betaal opnieuw", which the server rate limits together (spec,
/// Security; ADR 0074).
pub fn checkout_routes() -> Router<AppState> {
    Router::new()
        .route("/drops/{id}/bestellen", post(checkout::submit))
        .route("/bestelling/{token}/betalen", post(order::pay_again))
}

/// Mollie's webhook: no session and no CSRF token, since Mollie cannot send one. It
/// only carries a payment id, which is looked up in our records and then at Mollie before
/// anything changes. The server rate limits it.
pub fn webhook_routes() -> Router<AppState> {
    Router::new().route("/webhooks/mollie", post(webhook::mollie))
}

pub(crate) fn drop_path(id: BakeDayId) -> String {
    format!("/drops/{}", id.get())
}

/// One public drop by id, as the calendar shows it; `None` for an unknown or
/// production-only day.
pub(crate) async fn find_drop(
    conn: &mut PgConnection,
    state: &AppState,
    id: BakeDayId,
) -> Result<Option<PublicDrop>, bakedays::Error> {
    let day = match days::get(conn, id).await {
        Ok(day) => day,
        Err(bakedays::Error::NotFound) => return Ok(None),
        Err(err) => return Err(err),
    };
    let clock = state.clock.as_ref();
    Ok(
        public_drops(conn, clock, day.date, day.date, &Orders::new(clock))
            .await?
            .into_iter()
            .find(|drop| drop.bake_day_id == id),
    )
}

/// The status a customer can act on; planned drops show when ordering opens instead.
const fn status_id(status: PublicStatus) -> Option<&'static str> {
    match status {
        PublicStatus::Planned | PublicStatus::MenuAnnounced => None,
        PublicStatus::Open => Some("drop-status-open"),
        PublicStatus::SoldOut => Some("drop-status-sold-out"),
        PublicStatus::Closed => Some("drop-status-closed"),
        PublicStatus::Cancelled => Some("drop-status-cancelled"),
    }
}

/// `za 12 dec`, with the year when it is not `today`'s.
fn short_date(t: &i18n::Translator, date: jiff::civil::Date, today: jiff::civil::Date) -> String {
    if date.year() == today.year() {
        t.short_date(date)
    } else {
        t.short_date_with_year(date)
    }
}

fn datetime(zone: &Amsterdam, at: jiff::Timestamp) -> String {
    zone.local(at).strftime("%Y-%m-%dT%H:%M%:z").to_string()
}

/// The display text of a drop. `link` makes the date link to the drop's page.
pub(crate) fn drop_view(
    state: &AppState,
    drop: &PublicDrop,
    link: bool,
) -> Result<Drop, i18n::I18nError> {
    let t = &state.i18n;
    let zone = Amsterdam::new();
    let now = state.clock.now();
    let today = zone.date(now);
    let pickups = drop
        .pickups
        .iter()
        .map(|pickup| {
            let day = zone.date(pickup.starts_at);
            let range = zone.time_range(pickup.starts_at, pickup.ends_at)?;
            Ok(DropPickup {
                when: format!("{} {range}", short_date(t, day, today)),
                datetime: datetime(&zone, pickup.starts_at),
                location: pickup.location_name.clone(),
                address: pickup.address.clone(),
            })
        })
        .collect::<Result<_, i18n::I18nError>>()?;
    let planned = matches!(
        drop.status,
        PublicStatus::Planned | PublicStatus::MenuAnnounced
    );
    let opens_later = drop.opens_at.filter(|opens| planned && *opens > now);
    let ordering = match (drop.status, opens_later, drop.cutoff_at) {
        (_, Some(opens), _) => Some(("drop-label-order-from", opens)),
        (PublicStatus::Open, _, Some(cutoff)) => Some(("drop-label-order-until", cutoff)),
        (_, _, Some(cutoff)) if planned => Some(("drop-label-deadline", cutoff)),
        _ => None,
    };
    let moment = |at: jiff::Timestamp| DropMoment {
        when: format!("{} {}", short_date(t, zone.date(at), today), zone.time(at)),
        datetime: datetime(&zone, at),
    };
    let opens = match opens_later {
        Some(at) => {
            let mut args = FluentArgs::new();
            args.set("when", moment(at).when);
            t.t("drop-opens-from", Some(&args))?
        }
        None => String::new(),
    };
    let deadline = drop.cutoff_at.filter(|_| ordering.is_some()).map(moment);
    let deadline_label = t.t(
        if planned {
            "drop-label-deadline"
        } else {
            "drop-label-order-until"
        },
        None,
    )?;
    let ordering = match ordering {
        Some((label, at)) => {
            let at = moment(at);
            Some(DropOrdering {
                label: t.t(label, None)?,
                when: at.when,
                datetime: at.datetime,
            })
        }
        None => None,
    };
    let status = match status_id(drop.status) {
        Some(id) => Some(DropStatus {
            text: t.t(id, None)?,
            open: drop.status == PublicStatus::Open,
        }),
        None => None,
    };
    let charity = drop.charity.as_ref().map(|charity| {
        let web = charity.url.starts_with("https://") || charity.url.starts_with("http://");
        DropCharity {
            name: charity.name.clone(),
            description: charity.description.clone(),
            url: if web {
                charity.url.clone()
            } else {
                String::new()
            },
        }
    });
    let day = t.long_date(drop.date);
    let mut heading = FluentArgs::new();
    heading.set("date", day.clone());
    let first_pickup = drop
        .pickups
        .iter()
        .map(|pickup| zone.date(pickup.starts_at))
        .min()
        .unwrap_or(drop.date);
    Ok(Drop {
        date: short_date(t, first_pickup, today),
        heading: t.t("drop-heading", Some(&heading))?,
        day,
        datetime: first_pickup.to_string(),
        status,
        pickups,
        ordering,
        deadline,
        deadline_label,
        opens,
        charity,
        link: if link {
            drop_path(drop.bake_day_id)
        } else {
            String::new()
        },
    })
}

/// Reads the session from its store, which takes a pool connection of its own. Pages call
/// it before they hold a connection, so a full pool cannot leave every request waiting
/// for a second one. The page needs the CSRF token anyway, so that is what it reads.
pub(crate) async fn load_session(session: &Session) -> Result<(), tower_sessions::session::Error> {
    crate::csrf::token(session).await.map(|_| ())
}

/// The session's cart, if it is for `day`. An unreadable cart counts as none.
pub(crate) async fn session_cart(session: &Session) -> Option<orders::Cart> {
    match session.get::<orders::Cart>(CART_KEY).await {
        Ok(cart) => cart,
        Err(error) => {
            tracing::warn!(%error, "dropping an unreadable cart");
            None
        }
    }
}

/// The pieces in `cart`, for the basket link in the shop menu.
pub(crate) fn pieces(cart: &orders::Cart) -> i64 {
    cart.lines().map(|(_, line)| i64::from(line.qty)).sum()
}

/// The bake day of the session's basket and the pieces in it; `None` without one. Reads
/// nothing for a visitor without a session cookie.
pub(crate) async fn session_basket(session: &Session) -> Option<(BakeDayId, i64)> {
    session_cart(session)
        .await
        .filter(|cart| !cart.is_empty())
        .map(|cart| (cart.bake_day(), pieces(&cart)))
}

/// The shop menu's basket link on the page of `day`: to this page's own cart while it holds
/// something or `panel` shows it anyway, else to the cart of another drop, else none.
pub(crate) fn basket_link(
    day: BakeDayId,
    cart: Option<&orders::Cart>,
    panel: bool,
) -> Option<crate::pages::BasketLink> {
    match cart.filter(|cart| !cart.is_empty()) {
        Some(cart) if cart.bake_day() == day => Some(crate::pages::BasketLink {
            href: "#mandje".to_string(),
            pieces: pieces(cart),
        }),
        Some(cart) => Some(crate::pages::BasketLink {
            href: format!("{}#mandje", drop_path(cart.bake_day())),
            pieces: pieces(cart),
        }),
        None => panel.then(|| crate::pages::BasketLink {
            href: "#mandje".to_string(),
            pieces: 0,
        }),
    }
}

pub(crate) async fn save_cart(
    session: &Session,
    cart: &orders::Cart,
) -> Result<(), tower_sessions::session::Error> {
    if cart.is_empty() {
        session.remove::<orders::Cart>(CART_KEY).await.map(|_| ())
    } else {
        session.insert(CART_KEY, cart).await
    }
}

/// Today in the bakery's time zone.
pub(crate) fn today(state: &AppState) -> jiff::civil::Date {
    in_bakery_time(state.clock.now()).date()
}

pub(crate) fn server_error(
    state: &AppState,
    what: &str,
    error: &dyn std::fmt::Display,
) -> Response {
    tracing::error!(%error, "{what}");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

pub(crate) fn summary_line(
    t: &i18n::Translator,
    qty: u32,
    name: &str,
    amount: String,
) -> Result<crate::components::SummaryLine, i18n::I18nError> {
    let mut args = i18n::FluentArgs::new();
    args.set("qty", qty);
    args.set("product", name);
    Ok(crate::components::SummaryLine {
        text: t.t("order-line", Some(&args))?,
        amount,
    })
}

/// A product's name on a line of a basket or order, with "gesneden" when every piece is to
/// be sliced.
pub(crate) fn line_name(
    t: &i18n::Translator,
    name: &str,
    sliced: bool,
) -> Result<String, i18n::I18nError> {
    if !sliced {
        return Ok(name.to_owned());
    }
    let mut args = i18n::FluentArgs::new();
    args.set("product", name);
    t.t("order-line-sliced", Some(&args))
}
