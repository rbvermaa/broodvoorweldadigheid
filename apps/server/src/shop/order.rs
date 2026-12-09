use askama::Template;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use domain::{PaymentStatus, ProviderPaymentId};
use i18n::{Amsterdam, FluentArgs};
use orders::{CancelReason, Order, OrderDetails, OrderStatus, RefundReason, Unpayable};
use sqlx::PgConnection;
use tower_sessions::Session;

use super::checkout::{Started, start_payment};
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
    /// The latest payment failed, was cancelled or expired; the hold still runs.
    Failed,
    Expired,
    Cancelled,
    /// Paid for an order that is off; the payment goes back.
    Refund,
}

impl Shown {
    const fn alert(self) -> &'static str {
        match self {
            Self::Waiting => "info",
            Self::Paid => "success",
            Self::Failed | Self::Expired => "error",
            Self::Cancelled | Self::Refund => "warning",
        }
    }
}

/// Whether the page offers "Betaal opnieuw" (ADR 0074).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retry {
    Offered,
    /// The order has started as many payments as it may.
    Exhausted,
    No,
}

struct Situation {
    shown: Shown,
    retry: Retry,
    /// A second payment came in for the paid order and goes back.
    paid_twice: bool,
    /// Every such payment is refunded (ADR 0012).
    paid_back: bool,
    /// Payments that are still open at Mollie, for a lookup when the webhook is late.
    outstanding: Vec<String>,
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
    /// Why the last action did not work, such as Mollie being down; empty for none.
    notice: String,
    thanks: String,
    lines: Vec<SummaryLine>,
    total_cents: i64,
    /// The lines of the customer's note to the baker; empty for none.
    note: Vec<String>,
    /// When and where to pick up, and the charity; only for an order that is still on.
    pickup: Option<components::Drop>,
    /// Where "Betaal opnieuw" posts; empty when the order cannot be paid again.
    pay_again: String,
    again: String,
    /// The lines after a payment: what to do if you cannot come, and where to find the
    /// order again.
    paid: bool,
}

async fn situation(
    conn: &mut PgConnection,
    state: &AppState,
    order: &Order,
) -> Result<Situation, orders::Error> {
    let payments = orders::payments_of(conn, order.id).await?;
    let mut retry = Retry::No;
    let shown = match order.status {
        OrderStatus::Paid | OrderStatus::Confirmed | OrderStatus::PickedUp => Shown::Paid,
        OrderStatus::Cancelled | OrderStatus::Refunded => {
            if payments.iter().any(|p| p.status == PaymentStatus::Paid) {
                Shown::Refund
            } else if order.cancel_reason == Some(CancelReason::HoldExpired) {
                Shown::Expired
            } else {
                Shown::Cancelled
            }
        }
        OrderStatus::PendingPayment => {
            match orders::payability(conn, order, state.clock.now()).await? {
                Err(Unpayable::HoldExpired) => Shown::Expired,
                Err(Unpayable::DayFinal) => Shown::Cancelled,
                Err(Unpayable::Settling | Unpayable::JustStarted | Unpayable::NotPending) => {
                    Shown::Waiting
                }
                next => {
                    retry = if next.is_ok() {
                        Retry::Offered
                    } else {
                        Retry::Exhausted
                    };
                    match payments.last().map(|p| p.status) {
                        Some(
                            PaymentStatus::Failed
                            | PaymentStatus::Canceled
                            | PaymentStatus::Expired,
                        ) => Shown::Failed,
                        _ => Shown::Waiting,
                    }
                }
            }
        }
    };
    let twice: Vec<&str> = payments
        .iter()
        .filter(|p| p.refund_reason == Some(RefundReason::PaidTwice))
        .map(|p| p.reference.as_str())
        .collect();
    let paid_twice = shown == Shown::Paid && !twice.is_empty();
    let paid_back = paid_twice && {
        let refunds = orders::of_order(conn, order.id).await?;
        twice.iter().all(|reference| {
            refunds.iter().any(|r| {
                r.provider_payment_id == *reference && r.state == orders::RefundState::Done
            })
        })
    };
    Ok(Situation {
        shown,
        retry,
        paid_twice,
        paid_back,
        outstanding: payments
            .into_iter()
            .filter(|p| {
                matches!(
                    p.status,
                    PaymentStatus::Open | PaymentStatus::Pending | PaymentStatus::Authorized
                )
            })
            .map(|p| p.reference)
            .collect(),
    })
}

/// How one answer of the status page is shown.
struct Answer<'a> {
    token: &'a str,
    /// An htmx poll gets only the status block.
    polled: bool,
    csrf: String,
    notice: String,
    code: StatusCode,
}

/// The order's status page after paying, at `/bestelling/<status token>`. htmx polls it
/// while the payment is open. A full load also asks Mollie about every payment of the
/// order that is still outstanding, whatever the order shows, in case its webhook has not
/// arrived (yet): a payment completed after the hold, or a second payment of a paid
/// order, must still be recorded as refund due. At most one lookup per payment per
/// [`super::PaymentLookups::GAP`].
pub async fn page(
    State(state): State<AppState>,
    Path(token): Path<String>,
    session: Session,
    headers: HeaderMap,
) -> Response {
    let polled = headers.contains_key("hx-request");
    let csrf = match crate::csrf::token(&session).await {
        Ok(csrf) => csrf,
        Err(err) => return server_error(&state, "cannot read the session", &err),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let order = match orders::order::by_status_token(&mut conn, &token).await {
        Ok(order) => order,
        Err(orders::Error::NotFound) => return pages::error(&state, StatusCode::NOT_FOUND),
        Err(err) => return server_error(&state, "cannot load the order", &err),
    };
    if !polled {
        let outstanding = match situation(&mut conn, &state, &order).await {
            Ok(situation) => situation.outstanding,
            Err(err) => return server_error(&state, "cannot load the payment", &err),
        };
        let now = state.clock.now();
        let ask: Vec<ProviderPaymentId> = outstanding
            .into_iter()
            .filter(|reference| state.payment_lookups.claim(reference, now))
            .filter_map(|reference| ProviderPaymentId::new(reference).ok())
            .collect();
        if !ask.is_empty() {
            drop(conn);
            for id in &ask {
                if let Err(err) = super::settle(&state, id).await {
                    tracing::warn!(error = %err, "cannot ask Mollie about the payment");
                }
            }
            conn = match state.pool.acquire().await {
                Ok(conn) => conn,
                Err(err) => return server_error(&state, "no database connection", &err),
            };
        }
    }
    let answer = Answer {
        token: &token,
        polled,
        csrf,
        notice: String::new(),
        code: StatusCode::OK,
    };
    render(&state, &mut conn, order.id, answer).await
}

/// "Betaal opnieuw" (F5, ADR 0074): a new payment for an order that still waits for
/// payment within its hold, and on to Mollie. It first asks Mollie about the order's open
/// payments: one the customer is paying right now (pending at Mollie, which sends no
/// webhook for that) blocks a new one. Whoever has the status link may press it,
/// as they may see the page; the checkout rate limit applies. An order that cannot be
/// paid again goes back to its page, which says why.
pub async fn pay_again(
    State(state): State<AppState>,
    Path(token): Path<String>,
    session: Session,
) -> Response {
    let csrf = match crate::csrf::token(&session).await {
        Ok(csrf) => csrf,
        Err(err) => return server_error(&state, "cannot read the session", &err),
    };
    let (order, outstanding) = {
        let mut conn = match state.pool.acquire().await {
            Ok(conn) => conn,
            Err(err) => return server_error(&state, "no database connection", &err),
        };
        let order = match orders::order::by_status_token(&mut conn, &token).await {
            Ok(order) => order,
            Err(orders::Error::NotFound) => return pages::error(&state, StatusCode::NOT_FOUND),
            Err(err) => return server_error(&state, "cannot load the order", &err),
        };
        match situation(&mut conn, &state, &order).await {
            Ok(situation) => (order, situation.outstanding),
            Err(err) => return server_error(&state, "cannot load the payment", &err),
        }
    };
    let mut checked = Ok(());
    for reference in outstanding {
        let Ok(id) = ProviderPaymentId::new(reference) else {
            continue;
        };
        if let Err(err) = super::settle(&state, &id).await {
            checked = Err(format!("cannot ask Mollie about payment {id}: {err}"));
            break;
        }
    }
    let started = match checked {
        Ok(()) => start_payment(&state, &order).await,
        Err(err) => Err(err),
    };
    match started {
        Ok(Started::Pay(checkout_url)) => Redirect::to(&checkout_url).into_response(),
        Ok(Started::Unpayable) => Redirect::to(&format!("/bestelling/{token}")).into_response(),
        Err(err) => {
            tracing::error!(error = %err, order = order.id.get(), "cannot start the payment");
            let mut conn = match state.pool.acquire().await {
                Ok(conn) => conn,
                Err(err) => return server_error(&state, "no database connection", &err),
            };
            let answer = Answer {
                token: &token,
                polled: false,
                csrf,
                notice: state
                    .i18n
                    .t("checkout-error-payment", None)
                    .unwrap_or_default(),
                code: StatusCode::SERVICE_UNAVAILABLE,
            };
            render(&state, &mut conn, order.id, answer).await
        }
    }
}

async fn render(
    state: &AppState,
    conn: &mut PgConnection,
    id: domain::OrderId,
    answer: Answer<'_>,
) -> Response {
    let order = match orders::order::get(conn, id).await {
        Ok(order) => order,
        Err(err) => return server_error(state, "cannot load the order", &err),
    };
    let situation = match situation(conn, state, &order).await {
        Ok(situation) => situation,
        Err(err) => return server_error(state, "cannot load the payment", &err),
    };
    let details = match orders::details(conn, order.id).await {
        Ok(details) => details,
        Err(err) => return server_error(state, "cannot load the order lines", &err),
    };
    let view = match status_view(state, &details, &situation, &answer) {
        Ok(view) => view,
        Err(err) => return server_error(state, "cannot show the order", &err),
    };
    let layout = Layout::new(state).with_csrf_token(answer.csrf);
    if answer.polled {
        pages::render(
            state,
            answer.code,
            &StatusFragment {
                layout,
                status: view,
            },
        )
    } else {
        pages::render(
            state,
            answer.code,
            &OrderPage {
                layout,
                status: view,
            },
        )
    }
}

/// The message under the order number: what happened and, while the hold runs, until
/// when the bread is reserved.
fn status_text(
    t: &i18n::Translator,
    order: &Order,
    situation: &Situation,
) -> Result<String, i18n::I18nError> {
    let id = match (situation.shown, situation.retry) {
        (Shown::Waiting, Retry::Offered) => "order-status-open",
        (Shown::Waiting, Retry::Exhausted) => "order-status-failed-limit",
        (Shown::Waiting, _) => "order-status-waiting",
        (Shown::Paid, _) => "order-status-paid",
        (Shown::Failed, Retry::Offered) => "order-status-failed",
        (Shown::Failed, _) => "order-status-failed-limit",
        (Shown::Expired, _) => "order-status-expired",
        (Shown::Cancelled, _) => "order-status-cancelled",
        (Shown::Refund, _) => "order-status-refund",
    };
    let mut args = FluentArgs::new();
    if let Some(hold) = order.hold_expires_at {
        args.set("time", Amsterdam::new().time(hold));
    }
    t.t(id, Some(&args))
}

fn status_view(
    state: &AppState,
    details: &OrderDetails,
    situation: &Situation,
    answer: &Answer<'_>,
) -> Result<StatusView, i18n::I18nError> {
    let t = &state.i18n;
    let order = &details.order;
    let shown = situation.shown;
    let pill = if matches!(shown, Shown::Expired) {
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
            let name = super::line_name(t, name, line.sliced)?;
            super::summary_line(t, line.qty, &name, i18n::money(amount))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let pickup = if matches!(shown, Shown::Waiting | Shown::Paid | Shown::Failed) {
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
    let mut text = status_text(t, order, situation)?;
    if situation.paid_twice {
        let id = if situation.paid_back {
            "order-status-paid-twice-refunded"
        } else {
            "order-status-paid-twice"
        };
        text = format!("{text} {}", t.t(id, None)?);
    }
    let offered =
        situation.retry == Retry::Offered && matches!(shown, Shown::Waiting | Shown::Failed);
    Ok(StatusView {
        poll: if matches!(shown, Shown::Waiting | Shown::Failed) {
            format!("/bestelling/{}", answer.token)
        } else {
            String::new()
        },
        number: t.t("order-number", Some(&number))?,
        pill: t.t(status_id(pill), None)?,
        pill_tone: status_tone(pill).map_or("", components::Tone::name),
        kind: shown.alert(),
        text,
        notice: answer.notice.clone(),
        thanks,
        lines,
        total_cents: order.total.cents(),
        note: components::note_lines(order.note.as_deref()),
        pickup,
        pay_again: if offered {
            format!("/bestelling/{}/betalen", answer.token)
        } else {
            String::new()
        },
        again: if matches!(shown, Shown::Expired | Shown::Refund) {
            drop_path(order.bake_day_id)
        } else {
            String::new()
        },
        paid: shown == Shown::Paid,
    })
}
