use askama::Template;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use domain::{PaymentStatus, ProviderPaymentId};
use i18n::{Amsterdam, FluentArgs};
use orders::{CancelReason, Order, OrderDetails, OrderStatus};
use sqlx::PgConnection;

use super::{datetime, drop_path, server_error, short_date};
use crate::account::{status_id, status_tone};
use crate::components::{self, DropCharity, DropPickup, SummaryLine};
use crate::pages::{self, Layout};
use crate::state::AppState;

/// What the customer sees after Mollie sends them back (F5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Waiting,
    Paid,
    Failed,
    Expired,
    Cancelled,
    /// Paid for an order that is off; the payment goes back.
    Refund,
}

impl Shown {
    const fn text_id(self) -> &'static str {
        match self {
            Self::Waiting => "order-status-waiting",
            Self::Paid => "order-status-paid",
            Self::Failed => "order-status-failed",
            Self::Expired => "order-status-expired",
            Self::Cancelled => "order-status-cancelled",
            Self::Refund => "order-status-refund",
        }
    }

    const fn alert(self) -> &'static str {
        match self {
            Self::Waiting => "info",
            Self::Paid => "success",
            Self::Failed | Self::Expired => "error",
            Self::Cancelled | Self::Refund => "warning",
        }
    }
}

#[derive(Template)]
#[template(path = "shop/order.html")]
struct OrderPage<'a> {
    layout: Layout<'a>,
    status: StatusView,
}

#[derive(Template)]
#[template(source = "{% include \"shop/order_status.html\" %}", ext = "html")]
struct StatusFragment<'a> {
    layout: Layout<'a>,
    status: StatusView,
}

struct StatusView {
    /// Where htmx polls while waiting; empty once the status is final.
    poll: String,
    number: String,
    /// The status in a word or two, and its colour as in the `pill` macro.
    pill: String,
    pill_tone: &'static str,
    kind: &'static str,
    text: String,
    thanks: String,
    lines: Vec<SummaryLine>,
    total_cents: i64,
    /// When and where to pick up, and the charity; only for an order that is still on.
    pickup: Option<components::Drop>,
    again: String,
}

async fn shown(
    conn: &mut PgConnection,
    state: &AppState,
    order: &Order,
) -> Result<(Shown, Option<(String, PaymentStatus)>), orders::Error> {
    let latest = orders::latest_payment_status(conn, order.id).await?;
    let shown = match order.status {
        OrderStatus::Paid | OrderStatus::Confirmed | OrderStatus::PickedUp => Shown::Paid,
        OrderStatus::Cancelled | OrderStatus::Refunded => {
            if matches!(latest, Some((_, PaymentStatus::Paid))) {
                Shown::Refund
            } else if order.cancel_reason == Some(CancelReason::HoldExpired) {
                Shown::Expired
            } else {
                Shown::Cancelled
            }
        }
        OrderStatus::PendingPayment => match latest.as_ref().map(|(_, status)| *status) {
            Some(PaymentStatus::Failed | PaymentStatus::Canceled) => Shown::Failed,
            Some(PaymentStatus::Expired) => Shown::Expired,
            _ if order
                .hold_expires_at
                .is_none_or(|hold| state.clock.now() >= hold) =>
            {
                Shown::Expired
            }
            _ => Shown::Waiting,
        },
    };
    Ok((shown, latest))
}

/// The order's status page after paying, at `/bestelling/<status token>`. htmx polls it
/// while the payment is open. A full load also asks Mollie while the latest payment is
/// still outstanding, whatever the order shows, in case its webhook has not arrived (yet):
/// a payment completed after the hold must still be recorded as refund due. At most one
/// lookup per payment per [`super::PaymentLookups::GAP`].
pub async fn page(
    State(state): State<AppState>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> Response {
    let polled = headers.contains_key("hx-request");
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let mut order = match orders::order::by_status_token(&mut conn, &token).await {
        Ok(order) => order,
        Err(orders::Error::NotFound) => return pages::error(&state, StatusCode::NOT_FOUND),
        Err(err) => return server_error(&state, "cannot load the order", &err),
    };
    let (mut status, latest) = match shown(&mut conn, &state, &order).await {
        Ok(shown) => shown,
        Err(err) => return server_error(&state, "cannot load the payment", &err),
    };
    if !polled
        && let Some((reference, payment)) = latest
        && matches!(
            payment,
            PaymentStatus::Open | PaymentStatus::Pending | PaymentStatus::Authorized
        )
        && state.payment_lookups.claim(&reference, state.clock.now())
        && let Ok(id) = ProviderPaymentId::new(reference)
    {
        drop(conn);
        if let Err(err) = super::settle(&state, &id).await {
            tracing::warn!(error = %err, "cannot ask Mollie about the payment");
        }
        conn = match state.pool.acquire().await {
            Ok(conn) => conn,
            Err(err) => return server_error(&state, "no database connection", &err),
        };
        order = match orders::order::get(&mut conn, order.id).await {
            Ok(order) => order,
            Err(err) => return server_error(&state, "cannot load the order", &err),
        };
        status = match shown(&mut conn, &state, &order).await {
            Ok((status, _)) => status,
            Err(err) => return server_error(&state, "cannot load the payment", &err),
        };
    }
    let details = match orders::details(&mut conn, order.id).await {
        Ok(details) => details,
        Err(err) => return server_error(&state, "cannot load the order lines", &err),
    };
    let view = match status_view(&state, &details, status, &token) {
        Ok(view) => view,
        Err(err) => return server_error(&state, "cannot show the order", &err),
    };
    let layout = Layout::new(&state);
    if polled {
        pages::render(
            &state,
            StatusCode::OK,
            &StatusFragment {
                layout,
                status: view,
            },
        )
    } else {
        pages::render(
            &state,
            StatusCode::OK,
            &OrderPage {
                layout,
                status: view,
            },
        )
    }
}

fn status_view(
    state: &AppState,
    details: &OrderDetails,
    shown: Shown,
    token: &str,
) -> Result<StatusView, i18n::I18nError> {
    let t = &state.i18n;
    let order = &details.order;
    let pill = if matches!(shown, Shown::Failed | Shown::Expired) {
        OrderStatus::Cancelled
    } else {
        order.status
    };
    let lines = order
        .lines
        .iter()
        .zip(&details.products)
        .map(|(line, name)| {
            let amount = line.unit_price.cents().saturating_mul(i64::from(line.qty));
            super::summary_line(t, line.qty, name, i18n::money(amount))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let pickup = if matches!(shown, Shown::Waiting | Shown::Paid) {
        let zone = Amsterdam::new();
        let (starts, ends) = (details.pickup.starts, details.pickup.ends);
        let day = short_date(t, zone.date(starts), zone.date(state.clock.now()));
        Some(components::Drop {
            pickups: vec![DropPickup {
                when: format!("{day} {}", zone.time_range(starts, ends)?),
                datetime: datetime(&zone, starts),
                location: details.pickup.location.clone(),
                address: details.pickup.address.clone(),
            }],
            charity: details.charity.as_ref().map(|name| DropCharity {
                name: name.clone(),
                description: String::new(),
                url: String::new(),
            }),
            ..components::Drop::default()
        })
    } else {
        None
    };
    let mut number = FluentArgs::new();
    number.set("number", order.number.to_string());
    let thanks = if shown == Shown::Paid {
        let mut args = FluentArgs::new();
        args.set("name", order.customer_name.clone());
        t.t("order-thanks", Some(&args))?
    } else {
        String::new()
    };
    Ok(StatusView {
        poll: if shown == Shown::Waiting {
            format!("/bestelling/{token}")
        } else {
            String::new()
        },
        number: t.t("order-number", Some(&number))?,
        pill: t.t(status_id(pill), None)?,
        pill_tone: status_tone(pill).map_or("", components::Tone::name),
        kind: shown.alert(),
        text: t.t(shown.text_id(), None)?,
        thanks,
        lines,
        total_cents: order.total.cents(),
        pickup,
        again: if matches!(shown, Shown::Failed | Shown::Expired | Shown::Refund) {
            drop_path(order.bake_day_id)
        } else {
            String::new()
        },
    })
}
