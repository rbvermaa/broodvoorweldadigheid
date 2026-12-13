use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use askama::Template;
use axum::extract::{ConnectInfo, Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use bakedays::calendar::PublicDrop;
use bakedays::{BakeDayStatus, PublicStatus, days};
use domain::{
    BakeDayId, CharityId, CustomerId, IdempotencyKey, Money, NewPayment, OrderId, OrderNote,
    PaymentError, PaymentMethod, PaymentStatus, PickupSlotId, ProductId,
};
use i18n::{Amsterdam, FluentArgs};
use orders::donations::{self, DonationChoice};
use orders::limits::SHOP_MAX_QTY;
use orders::{
    Cart, CartError, Contact, CustomerInput, Error as OrderError, InShop, Order, OrderStatus,
};
use sqlx::{Acquire, PgConnection};
use tower_sessions::Session;

use super::{
    cart, drop_path, drop_view, find_drop, load_session, save_cart, server_error, session_cart,
};
use crate::components::{self, Message, PickupWindow, SelectOption};
use crate::customer_session::{self, CUSTOMER_KEY};
use crate::pages::{self, Layout};
use crate::rate_limit::ClientIp;
use crate::state::AppState;

#[derive(Template)]
#[template(path = "shop/checkout.html")]
struct CheckoutPage<'a> {
    layout: Layout<'a>,
    drop: components::Drop,
    action: String,
    cart: components::Cart,
    edits: Vec<EditLine>,
    edit_action: String,
    form: Fields,
    windows: Vec<PickupWindow>,
    /// Where the donation goes, on a charity drop (F4d).
    donation: Option<DonationField>,
    message: Option<Message>,
    /// The fields that need attention, in the order of the form, for the links in the alert.
    invalid: Vec<InvalidField>,
    /// The id of the first field with an error, which gets autofocus; empty for none.
    focus: String,
    /// The 1-based pickup window that gets autofocus; 0 for none.
    pickup_focus: usize,
    pay_label: String,
    pay_note: String,
    /// The hint under the note to the baker, with its most characters.
    note_hint: String,
    note_max: String,
    /// Where "Wis gegevens" posts, when the form shows a guest's remembered details.
    forget: Option<String>,
}

struct InvalidField {
    target: String,
    label: String,
}

struct EditLine {
    id: i64,
    name: String,
    qty: u32,
    less: Option<u32>,
    more: Option<u32>,
}

struct Offer {
    id: i64,
    qty: u32,
    label: String,
}

struct DonationField {
    options: Vec<SelectOption>,
    hint: String,
}

const DROP_CHARITY: &str = "drop";
const SAVE: &str = "bewaren";
/// The last order a guest placed in this browser: its name, email and phone fill in the
/// next checkout. Only the id is kept; the details are read from the order, so an erase
/// (F12) also ends them.
pub(crate) const LAST_ORDER_KEY: &str = "last_order";

/// What the customer typed, and a Dutch message per field that is wrong.
#[derive(Default)]
struct Fields {
    offer: Option<Offer>,
    no_methods: bool,
    name: String,
    email: String,
    phone: String,
    slot: String,
    marketing: bool,
    donation: String,
    /// The note to the baker as typed.
    note: String,
    name_error: String,
    email_error: String,
    phone_error: String,
    slot_error: String,
    donation_error: String,
    note_error: String,
    /// Filled in from the last order of a guest in this browser.
    remembered: bool,
    /// The status page of this browser's own order that waits for payment, linked from
    /// the hold-limit message.
    held_order: Option<String>,
}

impl Fields {
    fn from_contact(contact: Contact, remembered: bool) -> Self {
        Self {
            name: contact.name,
            email: contact.email,
            phone: contact.phone.unwrap_or_default(),
            remembered,
            ..Self::default()
        }
    }

    fn from_form(form: &HashMap<String, String>) -> Self {
        let get = |key: &str| form.get(key).cloned().unwrap_or_default();
        Self {
            name: get("naam"),
            email: get("email"),
            phone: get("telefoon"),
            slot: get("ophaalmoment"),
            marketing: form.get("nieuwsbrief").is_some_and(|v| v == "ja"),
            donation: get("donatie"),
            note: get("opmerking"),
            ..Self::default()
        }
    }

    fn has_errors(&self) -> bool {
        !(self.name_error.is_empty()
            && self.email_error.is_empty()
            && self.phone_error.is_empty()
            && self.slot_error.is_empty()
            && self.donation_error.is_empty()
            && self.note_error.is_empty())
    }
}

async fn windows(
    conn: &mut PgConnection,
    state: &AppState,
    drop: &PublicDrop,
    chosen: &str,
    replaces: Option<OrderId>,
) -> Result<Vec<PickupWindow>, String> {
    let slots = days::list_slots(conn, drop.bake_day_id)
        .await
        .map_err(|err| err.to_string())?;
    let zone = Amsterdam::new();
    let now = state.clock.now();
    let mut windows = Vec::new();
    for pickup in &drop.pickups {
        let max = slots
            .iter()
            .find(|slot| slot.id == pickup.slot_id)
            .and_then(|slot| slot.max_orders);
        let places_left = match max {
            Some(max) => {
                let taken = orders::slot_orders_except(conn, pickup.slot_id, now, replaces)
                    .await
                    .map_err(|err| err.to_string())?;
                Some(i64::from(max) - taken)
            }
            None => None,
        };
        let value = pickup.slot_id.get().to_string();
        windows.push(PickupWindow {
            selected: value == chosen,
            value,
            day: state.i18n.long_date(zone.date(pickup.starts_at)),
            time: zone
                .time_range(pickup.starts_at, pickup.ends_at)
                .map_err(|err| err.to_string())?,
            place: format!("{}, {}", pickup.location_name, pickup.address),
            places_left,
        });
    }
    if windows.len() == 1 && chosen.is_empty() {
        windows[0].selected = !windows[0].is_full();
    }
    Ok(windows)
}

/// The donation select of a charity drop: its own charity first, then the other active
/// charities, then saving it for later. `None` on a normal sale.
async fn donation_field(
    conn: &mut PgConnection,
    state: &AppState,
    drop: &PublicDrop,
    chosen: &str,
) -> Result<Option<DonationField>, String> {
    let (Some(charity), Some(drop_charity)) = (
        drop.charity.as_ref(),
        days::get(conn, drop.bake_day_id)
            .await
            .map_err(|err| err.to_string())?
            .charity_id,
    ) else {
        return Ok(None);
    };
    let chosen = if chosen.is_empty() {
        DROP_CHARITY
    } else {
        chosen
    };
    let option = |value: String, label: String| SelectOption {
        selected: value == chosen,
        value,
        label,
    };
    let mut args = FluentArgs::new();
    args.set("charity", charity.name.clone());
    let mut options = vec![option(
        DROP_CHARITY.to_owned(),
        text(state, "checkout-donation-drop", Some(&args)),
    )];
    for other in catalog::charities::list_active(conn)
        .await
        .map_err(|err| err.to_string())?
    {
        if other.id != drop_charity {
            options.push(option(other.id.get().to_string(), other.name));
        }
    }
    options.push(option(
        SAVE.to_owned(),
        text(state, "checkout-donation-save", None),
    ));
    let mut args = FluentArgs::new();
    args.set("months", donations::SAVE_MONTHS);
    Ok(Some(DonationField {
        options,
        hint: text(state, "checkout-donation-hint", Some(&args)),
    }))
}

/// The customer's donation choice, if the form holds one this drop offers.
async fn donation_choice(
    conn: &mut PgConnection,
    drop: &PublicDrop,
    value: &str,
) -> Result<Option<DonationChoice>, OrderError> {
    if drop.charity.is_none() {
        return Ok(Some(DonationChoice::DropCharity));
    }
    Ok(match value.trim() {
        "" | DROP_CHARITY => Some(DonationChoice::DropCharity),
        SAVE => Some(DonationChoice::Save),
        id => match id.parse::<i64>() {
            Ok(id) => catalog::charities::list_active(conn)
                .await?
                .iter()
                .any(|charity| charity.id.get() == id)
                .then_some(DonationChoice::Charity(CharityId::new(id))),
            Err(_) => None,
        },
    })
}

/// The fields with an error, in the order of the form, the id of the first one, and the
/// pickup window that gets focus when the pickup slot comes first: the chosen one if it can
/// still be chosen, else the first that is not full. With every window full none gets focus.
fn invalid_fields(
    state: &AppState,
    form: &Fields,
    windows: &[PickupWindow],
) -> (Vec<InvalidField>, String, usize) {
    let open = windows
        .iter()
        .position(|window| window.selected && !window.is_full())
        .or_else(|| windows.iter().position(|window| !window.is_full()))
        .map(|index| index + 1);
    let pickup = format!("ophaalmoment-{}", open.unwrap_or(1));
    let fields = [
        (&form.slot_error, pickup.as_str(), "checkout-pickup-short"),
        (&form.name_error, "naam", "checkout-name"),
        (&form.email_error, "email", "checkout-email"),
        (&form.phone_error, "telefoon", "checkout-phone"),
        (&form.donation_error, "donatie", "checkout-donation-short"),
        (&form.note_error, "opmerking", "checkout-note-short"),
    ];
    let invalid: Vec<InvalidField> = fields
        .iter()
        .filter(|(error, _, _)| !error.is_empty())
        .map(|(_, target, label)| InvalidField {
            target: (*target).to_owned(),
            label: text(state, label, None),
        })
        .collect();
    let focus = invalid
        .first()
        .map(|field| field.target.clone())
        .unwrap_or_default();
    let pickup_focus = if focus == pickup {
        open.unwrap_or(0)
    } else {
        0
    };
    (invalid, focus, pickup_focus)
}

const fn method_text(method: PaymentMethod) -> &'static str {
    match method {
        PaymentMethod::Ideal => "payment-method-ideal",
        PaymentMethod::Wero => "payment-method-wero",
        PaymentMethod::CreditCard => "payment-method-creditcard",
        PaymentMethod::Bancontact => "payment-method-bancontact",
    }
}

/// The line under the pay button: Mollie, and the methods [`start_payment`] offers.
fn pay_note(state: &AppState, methods: &[PaymentMethod]) -> String {
    let names: Vec<String> = methods
        .iter()
        .map(|method| text(state, method_text(*method), None))
        .collect();
    let methods = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            let mut args = FluentArgs::new();
            args.set("rest", rest.join(", "));
            args.set("last", last.clone());
            text(state, "checkout-pay-methods", Some(&args))
        }
        _ => names.concat(),
    };
    let mut args = FluentArgs::new();
    args.set("methods", methods);
    text(state, "checkout-pay-note", Some(&args))
}

async fn eligible_methods(state: &AppState, amount: Money) -> Result<Vec<PaymentMethod>, String> {
    tokio::time::timeout(
        Duration::from_secs(2),
        state.payments.payment_methods(amount),
    )
    .await
    .map_err(|_| "payment method lookup timed out".to_owned())?
    .map_err(|err| err.to_string())
}

async fn render_page(
    state: &AppState,
    mut conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
    session: &Session,
    (drop, cart): (&PublicDrop, &Cart),
    form: Fields,
    message: Option<Message>,
    status: StatusCode,
) -> Response {
    let token = match crate::csrf::token(session).await {
        Ok(token) => token,
        Err(err) => return server_error(state, "cannot read the session", &err),
    };
    let shelf = match cart::load_products(&mut conn, cart.products()).await {
        Ok(shelf) => shelf,
        Err(err) => return server_error(state, "cannot load products", &err),
    };
    let windows = match windows(
        &mut conn,
        state,
        drop,
        &form.slot,
        unpaid_reference(session).await,
    )
    .await
    {
        Ok(windows) => windows,
        Err(err) => return server_error(state, "cannot list pickup slots", &err),
    };
    let donation = match donation_field(&mut conn, state, drop, &form.donation).await {
        Ok(donation) => donation,
        Err(err) => return server_error(state, "cannot list charities", &err),
    };
    std::mem::drop(conn);
    let (invalid, focus, pickup_focus) = invalid_fields(state, &form, &windows);
    let pieces = super::pieces(cart);
    let edits = cart
        .lines()
        .filter_map(|(id, line)| {
            let product = shelf.find(id)?;
            Some(EditLine {
                id: id.get(),
                name: product.name_nl.clone(),
                qty: line.qty,
                less: (line.qty > 1).then_some(line.qty.saturating_sub(1)),
                more: (line.qty < SHOP_MAX_QTY).then_some(line.qty.saturating_add(1)),
            })
        })
        .collect();
    let page = drop_view(state, drop, false).and_then(|view| {
        let cart = cart::view(
            state,
            drop.bake_day_id,
            Some(cart),
            &shelf,
            &cart::menu_ids(drop),
            false,
            None,
        )?;
        let mut args = FluentArgs::new();
        args.set("amount", state.i18n.money(cart.total_cents));
        Ok(CheckoutPage {
            layout: Layout::new(state)
                .with_csrf_token(token)
                .with_basket(pieces),
            drop: view,
            edits,
            edit_action: format!("{}/afrekenen#mandje", drop_path(drop.bake_day_id)),
            action: format!("{}/bestellen", drop_path(drop.bake_day_id)),
            pay_label: text(state, "checkout-pay", Some(&args)),
            pay_note: if form.no_methods {
                String::new()
            } else {
                text(state, "checkout-pay-unknown", None)
            },
            note_hint: {
                let mut args = FluentArgs::new();
                args.set("max", OrderNote::MAX_CHARS);
                text(state, "checkout-note-hint", Some(&args))
            },
            note_max: OrderNote::MAX_CHARS.to_string(),
            cart,
            forget: form
                .remembered
                .then(|| format!("{}/afrekenen/wissen", drop_path(drop.bake_day_id))),
            form,
            windows,
            donation,
            message,
            invalid,
            focus,
            pickup_focus,
        })
    });
    match page {
        Ok(mut page) => {
            if status == StatusCode::OK && page.cart.total_cents > 0 {
                match eligible_methods(state, Money::from_cents(page.cart.total_cents)).await {
                    Ok(methods) if methods.is_empty() => {
                        page.form.no_methods = true;
                        page.pay_note = text(state, "checkout-pay-none", None);
                    }
                    Ok(methods) => page.pay_note = pay_note(state, &methods),
                    Err(err) => tracing::warn!(error = %err, "cannot list payment methods"),
                }
            }
            crate::account::no_store(pages::render(state, status, &page))
        }
        Err(err) => server_error(state, "cannot show the checkout", &err),
    }
}

/// The drop and the session's cart for it, or where to send the customer instead.
async fn drop_and_cart(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
    day: BakeDayId,
) -> Result<(PublicDrop, Cart), Box<Response>> {
    let drop = match find_drop(conn, state, day).await {
        Ok(Some(drop)) => drop,
        Ok(None) => return Err(Box::new(pages::error(state, StatusCode::NOT_FOUND))),
        Err(err) => return Err(Box::new(server_error(state, "cannot load the drop", &err))),
    };
    match session_cart(session).await {
        Some(cart) if cart.bake_day() == day && !cart.is_empty() => Ok((drop, cart)),
        _ => Err(Box::new(Redirect::to(&drop_path(day)).into_response())),
    }
}

/// The checkout form (F4): name, email, optional phone, pickup slot and the marketing
/// wish, unticked. A charity drop says who the money goes to (F4c).
pub async fn form(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    session: Session,
) -> Response {
    if let Err(err) = load_session(&session).await {
        return server_error(&state, "cannot start a session", &err);
    }
    let customer = match customer_session::current(&state, &session).await {
        Ok(customer) => customer,
        Err(err) => return server_error(&state, "cannot read the customer login", &err),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let (drop, cart) = match drop_and_cart(&state, &mut conn, &session, BakeDayId::new(id)).await {
        Ok(found) => found,
        Err(response) => return *response,
    };
    let mut fields = match prefill(&mut conn, &session, customer.map(|c| c.id)).await {
        Ok(fields) => fields,
        Err(err) => return server_error(&state, "cannot fill in the checkout", &err),
    };
    if let Some((slot, donation)) =
        super::again::checkout_defaults(&session, drop.bake_day_id).await
    {
        fields.slot = slot.map(|slot| slot.to_string()).unwrap_or_default();
        fields.donation = match donation {
            Some(DonationChoice::Save) => SAVE.to_owned(),
            Some(DonationChoice::Charity(id)) => id.get().to_string(),
            Some(DonationChoice::DropCharity) | None => String::new(),
        };
    }
    let message = message_for_closed(&state, &drop);
    render_page(
        &state,
        conn,
        &session,
        (&drop, &cart),
        fields,
        message,
        StatusCode::OK,
    )
    .await
}

pub async fn edit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    session: Session,
    Form(raw): Form<HashMap<String, String>>,
) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let (drop, mut cart) =
        match drop_and_cart(&state, &mut conn, &session, BakeDayId::new(id)).await {
            Ok(found) => found,
            Err(response) => return *response,
        };
    let change = raw.get("wijzig").and_then(|value| {
        let (product, qty) = value.split_once(':')?;
        let id = ProductId::new(product.parse().ok()?);
        let (_, line) = cart.lines().find(|(key, _)| *key == id)?;
        Some((id, qty.parse::<u32>().ok()?, line))
    });
    let Some((id, qty, line)) = change else {
        return pages::error(&state, StatusCode::BAD_REQUEST);
    };
    let (status, message) = match cart::check_change(
        &mut conn,
        &state,
        &drop,
        cart::Change {
            product: id,
            qty,
            price: line.chosen_price,
            sliced: line.sliced,
        },
        unpaid_reference(&session).await,
    )
    .await
    {
        Err(response) => return *response,
        Ok(Err(text)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Message {
                kind: "error",
                text,
            },
        ),
        Ok(Ok(change)) => {
            if let Err(err) = cart.set(id, qty, change.price) {
                return server_error(&state, "cannot change the basket", &err);
            }
            if let Err(err) = save_cart(&session, &cart).await {
                return server_error(&state, "cannot save the basket", &err);
            }
            if cart.is_empty() {
                return Redirect::to(&drop_path(drop.bake_day_id)).into_response();
            }
            (
                StatusCode::OK,
                Message {
                    kind: "success",
                    text: text(&state, "cart-updated", None),
                },
            )
        }
    };
    let mut fields = Fields::from_form(&raw);
    fields.remembered = matches!(session.get::<i64>(LAST_ORDER_KEY).await, Ok(Some(_)));
    render_page(
        &state,
        conn,
        &session,
        (&drop, &cart),
        fields,
        Some(message),
        status,
    )
    .await
}

/// A signed-in customer's details from their customer record; otherwise those of the last
/// order a guest placed in this browser, if its customer was not erased.
async fn prefill(
    conn: &mut PgConnection,
    session: &Session,
    customer: Option<CustomerId>,
) -> Result<Fields, OrderError> {
    if let Some(customer) = customer {
        return Ok(orders::contact_of_customer(conn, customer)
            .await?
            .map(|contact| Fields::from_contact(contact, false))
            .unwrap_or_default());
    }
    let last = match session.get::<i64>(LAST_ORDER_KEY).await {
        Ok(last) => last,
        Err(err) => {
            tracing::warn!(error = %err, "cannot read the last order");
            None
        }
    };
    let Some(last) = last else {
        return Ok(Fields::default());
    };
    match orders::contact_of_order(conn, OrderId::new(last)).await? {
        Some(contact) => Ok(Fields::from_contact(contact, true)),
        None => {
            forget_last_order(session).await;
            Ok(Fields::default())
        }
    }
}

async fn forget_last_order(session: &Session) {
    if let Err(err) = session.remove::<i64>(LAST_ORDER_KEY).await {
        tracing::warn!(error = %err, "cannot forget the last order");
    }
}

/// A signed-in customer's details come from their record, so only a guest's order is kept.
async fn remember_guest_order(session: &Session, order: OrderId) {
    match session.get::<String>(CUSTOMER_KEY).await {
        Ok(None) => {
            if let Err(err) = session.insert(LAST_ORDER_KEY, order.get()).await {
                tracing::warn!(error = %err, "cannot remember the last order");
            }
        }
        Ok(Some(_)) => {}
        Err(err) => tracing::warn!(error = %err, "cannot read the customer login"),
    }
}

/// "Niet jij? Wis gegevens": the next checkout in this browser starts empty.
pub async fn forget(Path(id): Path<i64>, session: Session) -> Response {
    forget_last_order(&session).await;
    super::again::forget_defaults(&session).await;
    Redirect::to(&format!("{}/afrekenen", drop_path(BakeDayId::new(id)))).into_response()
}

fn message_for_closed(state: &AppState, drop: &PublicDrop) -> Option<Message> {
    (drop.status != PublicStatus::Open).then(|| Message {
        kind: "warning",
        text: state
            .i18n
            .t("checkout-error-closed", None)
            .unwrap_or_default(),
    })
}

fn text(state: &AppState, id: &str, args: Option<&FluentArgs<'_>>) -> String {
    state.i18n.t(id, args).unwrap_or_else(|err| {
        tracing::error!(%err, id, "missing text");
        String::new()
    })
}

/// Checks the fields the server can judge before the order exists. Name, email and phone
/// are checked again by `orders::checkout`.
fn check_fields(state: &AppState, form: &mut Fields) -> Option<PickupSlotId> {
    if form.name.trim().is_empty() {
        form.name_error = text(state, "checkout-error-name", None);
    }
    let email = form.email.trim();
    if !email
        .split_once('@')
        .is_some_and(|(l, d)| !l.is_empty() && d.contains('.'))
    {
        form.email_error = text(state, "checkout-error-email", None);
    }
    let slot = form.slot.parse::<i64>().ok().map(PickupSlotId::new);
    if slot.is_none() {
        form.slot_error = text(state, "checkout-error-pickup", None);
    }
    slot
}

/// The note to the baker, counted after trimming; a note that is too long gets its error
/// and counts as none.
fn check_note(state: &AppState, form: &mut Fields) -> Option<OrderNote> {
    match OrderNote::parse(&form.note) {
        Ok(note) => note,
        Err(too_long) => {
            let mut args = FluentArgs::new();
            args.set("chars", too_long.chars);
            args.set("max", OrderNote::MAX_CHARS);
            form.note_error = text(state, "checkout-error-note", Some(&args));
            None
        }
    }
}

/// The message for an order the shop refused; field errors go into `form`.
async fn refusal(
    state: &AppState,
    conn: &mut PgConnection,
    error: &OrderError,
    form: &mut Fields,
) -> Option<Message> {
    let error_text = |id: &str| Message {
        kind: "error",
        text: text(state, id, None),
    };
    match error {
        OrderError::Invalid("name") => form.name_error = text(state, "checkout-error-name", None),
        OrderError::Invalid("email") => {
            form.email_error = text(state, "checkout-error-email", None);
        }
        OrderError::Invalid("phone") => {
            form.phone_error = text(state, "checkout-error-phone", None);
        }
        OrderError::SlotNotOnDay => form.slot_error = text(state, "checkout-error-pickup", None),
        OrderError::SlotFull => form.slot_error = text(state, "checkout-error-slot-full", None),
        OrderError::Invalid("charity" | "donation") => {
            form.donation_error = text(state, "checkout-error-donation", None);
        }
        OrderError::PastDeadline => return Some(error_text("checkout-error-deadline")),
        OrderError::CapacityExceeded {
            product_id,
            remaining,
        } => {
            let name = catalog::products::get(conn, *product_id)
                .await
                .map(|p| p.name_nl)
                .unwrap_or_default();
            let mut args = FluentArgs::new();
            args.set("product", name);
            args.set("n", *remaining);
            form.offer = Some(Offer {
                id: product_id.get(),
                qty: *remaining,
                label: text(
                    state,
                    if *remaining == 0 {
                        "cart-remove"
                    } else {
                        "checkout-adjust"
                    },
                    Some(&args),
                ),
            });
            return Some(Message {
                kind: "error",
                text: text(state, "checkout-error-capacity", Some(&args)),
            });
        }
        OrderError::Cart(CartError::TooMany(_)) => {
            let mut args = FluentArgs::new();
            args.set("max", SHOP_MAX_QTY);
            return Some(Message {
                kind: "error",
                text: text(state, "cart-error-qty", Some(&args)),
            });
        }
        OrderError::TooManyHolds => {
            let mut args = FluentArgs::new();
            args.set("minutes", orders::HOLD.as_mins());
            return Some(Message {
                kind: "error",
                text: text(state, "checkout-error-holds", Some(&args)),
            });
        }
        OrderError::Cart(_) => return Some(error_text("checkout-error-unavailable")),
        OrderError::FreeOrder => return Some(error_text("checkout-error-free")),
        _ => return Some(error_text("checkout-error-closed")),
    }
    Some(error_text("checkout-error-form"))
}

/// What [`start_payment`] did.
pub(super) enum Started {
    /// Send the customer to this Mollie checkout.
    Pay(String),
    /// The order cannot start a payment (any more); its status page says why.
    Unpayable,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PaymentFailure {
    #[error("no supported payment method for this amount")]
    NoMethods,
    #[error("{0}")]
    Unavailable(String),
}

impl From<String> for PaymentFailure {
    fn from(message: String) -> Self {
        Self::Unavailable(message)
    }
}

impl PaymentFailure {
    pub(super) const fn message(&self) -> &'static str {
        match self {
            Self::NoMethods => "checkout-pay-none",
            Self::Unavailable(_) => "checkout-error-payment",
        }
    }
}

/// Creates the order's next Mollie payment and records it (F5, ADR 0074). The
/// idempotency key comes from the order and the attempt, so a create retried after a lost
/// answer, or sent twice at once, starts one payment, while "Betaal opnieuw" starts a new
/// one. The caller holds no pool connection: the Mollie call can take seconds, so each
/// database step takes a connection of its own and gives it back before the call.
pub(super) async fn start_payment(
    state: &AppState,
    order: &Order,
) -> Result<Started, PaymentFailure> {
    let (token, next) = {
        let mut conn = state.pool.acquire().await.map_err(|err| err.to_string())?;
        let token = orders::order::status_token(&mut conn, order.id)
            .await
            .map_err(|err| err.to_string())?;
        match orders::next_payment(&mut conn, state.clock.as_ref(), order.id).await {
            Ok(next) => (token, next),
            Err(OrderError::Unpayable(reason)) => {
                tracing::info!(order = order.id.get(), ?reason, "no further payment");
                return Ok(Started::Unpayable);
            }
            Err(err) => return Err(err.to_string().into()),
        }
    };
    let available = match eligible_methods(state, order.total).await {
        Ok(methods) if methods.is_empty() => return Err(PaymentFailure::NoMethods),
        Ok(methods) => methods,
        Err(error) => {
            tracing::warn!(%error, "letting Mollie select payment methods");
            Vec::new()
        }
    };
    let (methods, revision) = {
        let mut conn = state.pool.acquire().await.map_err(|err| err.to_string())?;
        next.request_methods(&mut conn, order.id, &available)
            .await
            .map_err(|err| err.to_string())?
    };
    let mut args = FluentArgs::new();
    args.set("number", order.number.to_string());
    let base = &state.config.public_url;
    let mut key = next.idempotency_key(order.id);
    if revision > 0 {
        key.push_str(&format!("-retry-{revision}"));
    }
    let request = NewPayment {
        amount: order.total,
        description: state
            .i18n
            .t("payment-description", Some(&args))
            .map_err(|err| err.to_string())?,
        redirect_url: format!("{base}/bestelling/{token}"),
        webhook_url: format!("{base}/webhooks/mollie"),
        order: order.id,
        methods,
        idempotency_key: Some(IdempotencyKey::new(key).map_err(|err| err.to_string())?),
    };
    let created = match state.payments.create_payment(&request).await {
        Ok(payment) => payment,
        Err(error @ PaymentError::Rejected { .. }) => {
            let mut conn = state.pool.acquire().await.map_err(|err| err.to_string())?;
            next.reject_request(&mut conn, order.id, revision)
                .await
                .map_err(|err| err.to_string())?;
            return Err(error.to_string().into());
        }
        Err(error) => return Err(error.to_string().into()),
    };
    let mut conn = state.pool.acquire().await.map_err(|err| err.to_string())?;
    orders::payment_started(
        &mut conn,
        state.clock.as_ref(),
        order.id,
        created.id.as_str(),
        order.total,
    )
    .await
    .map_err(|err| err.to_string())?;
    // An earlier payment may have been paid or started settling, or the hold may have run
    // out, while Mollie created this one.
    let current = orders::order::get(&mut conn, order.id)
        .await
        .map_err(|err| err.to_string())?;
    let settling = orders::payments_of(&mut conn, order.id)
        .await
        .map_err(|err| err.to_string())?
        .iter()
        .any(|p| matches!(p.status, PaymentStatus::Pending | PaymentStatus::Authorized));
    let now = state.clock.now();
    if current.status != OrderStatus::PendingPayment
        || current.hold_expires_at.is_none_or(|hold| now >= hold)
        || settling
    {
        return Ok(Started::Unpayable);
    }
    Ok(Started::Pay(created.checkout_url))
}

/// The checkout page with "betalen lukt nu even niet", on a fresh connection.
async fn payment_unavailable(
    state: &AppState,
    session: &Session,
    (drop, cart): (&PublicDrop, &Cart),
    mut form: Fields,
    failure: &PaymentFailure,
) -> Response {
    let conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(state, "no database connection", &err),
    };
    form.no_methods = matches!(failure, PaymentFailure::NoMethods);
    let message = Some(Message {
        kind: "error",
        text: text(state, failure.message(), None),
    });
    render_page(
        state,
        conn,
        session,
        (drop, cart),
        form,
        message,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await
}

/// Places the order, replacing `old` if given, and stores the donation choice in the same
/// transaction, so a refused choice leaves no order, hold or cancelled order behind.
async fn place(
    conn: &mut PgConnection,
    clock: &dyn domain::Clock,
    (cart, customer, slot): (&Cart, &CustomerInput, PickupSlotId),
    shop: InShop<'_>,
    choice: DonationChoice,
) -> Result<Order, OrderError> {
    let mut tx = conn.begin().await?;
    let order = orders::checkout_in_shop(&mut tx, clock, cart, customer, slot, shop).await?;
    donations::choose_at_checkout(&mut tx, order.id, choice).await?;
    tx.commit().await?;
    Ok(order)
}

/// Places the order (F4, F4b, F4c) and sends the customer to Mollie (F5). The deadline,
/// stock and prices are checked again here, never trusted from the page (ADR 0011).
pub async fn submit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    session: Session,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(raw): Form<HashMap<String, String>>,
) -> Response {
    let day = BakeDayId::new(id);
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let (drop, cart) = match drop_and_cart(&state, &mut conn, &session, day).await {
        Ok(found) => found,
        Err(response) => return *response,
    };
    if let Err(error) = orders::count_submission(&mut conn, day).await {
        tracing::warn!(%error, "cannot count checkout submission");
    }
    let unpaid = match remembered_order(&state, &mut conn, &session, &drop).await {
        Ok(Remembered::Nothing) => None,
        Ok(Remembered::Unpaid(order)) => Some(order),
        Ok(Remembered::Settled(order)) => {
            return to_status_page(&state, &mut conn, &session, &order).await;
        }
        Err(response) => return *response,
    };
    let mut form = Fields::from_form(&raw);
    match catalog::company::drop_alerts(&mut conn).await {
        Ok(true) => {}
        // A held order keeps the wish it was placed with, so an unchanged retry still
        // matches it.
        Ok(false) => form.marketing = unpaid.as_ref().is_some_and(|order| order.marketing_opt_in),
        Err(err) => return server_error(&state, "cannot read the drop alert switch", &err),
    }
    let slot = check_fields(&state, &mut form);
    let note = check_note(&state, &mut form);
    let choice = match donation_choice(&mut conn, &drop, &form.donation).await {
        Ok(Some(choice)) => choice,
        Ok(None) => {
            form.donation_error = text(&state, "checkout-error-donation", None);
            DonationChoice::DropCharity
        }
        Err(err) => return server_error(&state, "cannot check the donation choice", &err),
    };
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(slot) = slot.filter(|_| !form.has_errors()) else {
        let message = Some(Message {
            kind: "error",
            text: text(&state, "checkout-error-form", None),
        });
        return render_page(
            &state,
            conn,
            &session,
            (&drop, &cart),
            form,
            message,
            unprocessable,
        )
        .await;
    };
    let customer = CustomerInput {
        email: form.email.clone(),
        name: form.name.clone(),
        phone: Some(form.phone.clone()).filter(|p| !p.trim().is_empty()),
        marketing_opt_in: form.marketing,
    };
    if let Some(unpaid) = &unpaid {
        match orders::same_as_order(&mut conn, unpaid, &cart, &customer, slot, note.as_ref()).await
        {
            Ok(true) => {
                match donations::choose_at_checkout(&mut conn, unpaid.id, choice).await {
                    Ok(()) => {}
                    Err(OrderError::WrongStatus(_)) => {
                        return to_status_page(&state, &mut conn, &session, unpaid).await;
                    }
                    Err(OrderError::Invalid(_)) => {
                        form.donation_error = text(&state, "checkout-error-donation", None);
                        let message = Some(Message {
                            kind: "error",
                            text: text(&state, "checkout-error-form", None),
                        });
                        return render_page(
                            &state,
                            conn,
                            &session,
                            (&drop, &cart),
                            form,
                            message,
                            unprocessable,
                        )
                        .await;
                    }
                    Err(err) => {
                        return server_error(&state, "cannot store the donation choice", &err);
                    }
                }
                std::mem::drop(conn);
                return retry_payment(&state, &session, (&drop, &cart), unpaid, form).await;
            }
            Ok(false) => {}
            Err(err) => return server_error(&state, "cannot compare the unpaid order", &err),
        }
    }
    let clock = state.clock.as_ref();
    let placed = place(
        &mut conn,
        clock,
        (&cart, &customer, slot),
        InShop {
            replaces: unpaid.as_ref().map(|old| old.id),
            client: ClientIp {
                trusted_proxy: state.config.trusted_proxy,
            }
            .quota_key(peer.ip(), &headers),
            note: note.as_ref(),
        },
        choice,
    )
    .await;
    let order = match placed {
        Ok(order) => order,
        Err(OrderError::NotReplaceable) => {
            let Some(old) = &unpaid else {
                return server_error(&state, "checkout failed", &OrderError::NotReplaceable);
            };
            if let Err(err) = session.remove::<i64>(UNPAID_KEY).await {
                tracing::warn!(error = %err, "cannot forget the unpaid order");
            }
            return to_status_page(&state, &mut conn, &session, old).await;
        }
        Err(OrderError::Db(err)) => return server_error(&state, "checkout failed", &err),
        Err(OrderError::NotFound) => return pages::error(&state, StatusCode::NOT_FOUND),
        Err(
            err @ (OrderError::Corrupt(_)
            | OrderError::Catalog(_)
            | OrderError::BakeDays(_)
            | OrderError::Money(_)
            | OrderError::PaymentOfOtherOrder),
        ) => return server_error(&state, "checkout failed", &err),
        Err(err) => {
            tracing::info!(error = %err, "checkout refused");
            if matches!(err, OrderError::CapacityExceeded { .. })
                && let Err(error) = orders::stock_conflict(&mut conn, day).await
            {
                tracing::warn!(%error, "cannot count stock conflict");
            }
            let message = if unpaid.is_some() && matches!(err, OrderError::PastDeadline) {
                Some(Message {
                    kind: "error",
                    text: text(&state, "checkout-error-replace-deadline", None),
                })
            } else {
                let message = refusal(&state, &mut conn, &err, &mut form).await;
                if matches!(err, OrderError::TooManyHolds) {
                    form.held_order = own_held_order(&state, &mut conn, &session).await;
                }
                message
            };
            return render_page(
                &state,
                conn,
                &session,
                (&drop, &cart),
                form,
                message,
                unprocessable,
            )
            .await;
        }
    };
    if let Err(error) = orders::observe_stock(&mut conn, clock, day).await {
        tracing::warn!(%error, "cannot record reserved stock");
    }
    if unpaid.is_some()
        && let Err(err) = session.remove::<i64>(UNPAID_KEY).await
    {
        tracing::warn!(error = %err, "cannot forget the replaced order");
    }
    remember_guest_order(&session, order.id).await;
    super::again::forget_defaults(&session).await;
    if let Err(err) = session.insert(HELD_KEY, order.id.get()).await {
        tracing::warn!(error = %err, "cannot remember the held order");
    }
    std::mem::drop(conn);
    if let Err(err) = save_cart(&session, &Cart::new(day)).await {
        tracing::warn!(error = %err, "cannot empty the cart");
    }
    match start_payment(&state, &order).await {
        Ok(Started::Pay(checkout_url)) => Redirect::to(&checkout_url).into_response(),
        Ok(Started::Unpayable) => status_page_of(&state, &session, &order).await,
        Err(err) => {
            tracing::error!(error = %err, order = order.id.get(), "cannot start the payment");
            if let Err(err) = save_cart(&session, &cart).await {
                tracing::warn!(error = %err, "cannot restore the cart");
            }
            if let Err(err) = session.insert(UNPAID_KEY, order.id.get()).await {
                tracing::warn!(error = %err, "cannot remember the unpaid order");
            }
            // tower-sessions does not save a session on a 5xx answer. The store takes its
            // own pool connection, so this runs while the handler holds none.
            if let Err(err) = session.save().await {
                tracing::warn!(error = %err, "cannot save the session");
            }
            payment_unavailable(&state, &session, (&drop, &cart), form, &err).await
        }
    }
}

/// The order whose payment could not be started, so a second try pays that order instead
/// of placing another one and holding the stock twice.
const UNPAID_KEY: &str = "unpaid_order";

async fn unpaid_reference(session: &Session) -> Option<OrderId> {
    match session.get::<i64>(UNPAID_KEY).await {
        Ok(id) => id.map(OrderId::new),
        Err(err) => {
            tracing::warn!(error = %err, "cannot read the unpaid order");
            None
        }
    }
}

/// What became of the order the session remembers.
enum Remembered {
    Nothing,
    /// Still waiting for payment within its hold: the next checkout pays or replaces it.
    Unpaid(Order),
    /// Paid meanwhile, for example in another tab.
    Settled(Order),
}

/// The order the session remembers for this drop. It stays payable while its hold runs;
/// the deadline and stock play no part, since the order was placed in time and its hold
/// keeps its stock (spec, payment within the hold). Only a cancelled or finished bake day
/// ends it early. The session forgets an order that can no longer be paid; a database
/// error is a 500 and forgets nothing.
async fn remembered_order(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
    drop: &PublicDrop,
) -> Result<Remembered, Box<Response>> {
    let Some(id) = unpaid_reference(session).await else {
        return Ok(Remembered::Nothing);
    };
    let order = match orders::order::get(conn, id).await {
        Ok(order) if order.bake_day_id == drop.bake_day_id => Some(order),
        Ok(_) | Err(OrderError::NotFound) => None,
        Err(err) => {
            return Err(Box::new(server_error(
                state,
                "cannot load the unpaid order",
                &err,
            )));
        }
    };
    let now = state.clock.now();
    let remembered = match order {
        Some(order)
            if matches!(
                order.status,
                OrderStatus::Paid | OrderStatus::Confirmed | OrderStatus::PickedUp
            ) =>
        {
            Remembered::Settled(order)
        }
        Some(order)
            if order.status == OrderStatus::PendingPayment
                && order.hold_expires_at.is_some_and(|hold| now < hold) =>
        {
            let day = match days::get(conn, drop.bake_day_id).await {
                Ok(day) => day,
                Err(err) => {
                    return Err(Box::new(server_error(
                        state,
                        "cannot load the bake day",
                        &err,
                    )));
                }
            };
            if matches!(day.status, BakeDayStatus::Cancelled | BakeDayStatus::Done) {
                Remembered::Nothing
            } else {
                return Ok(Remembered::Unpaid(order));
            }
        }
        _ => Remembered::Nothing,
    };
    if let Err(err) = session.remove::<i64>(UNPAID_KEY).await {
        tracing::warn!(error = %err, "cannot forget the unpaid order");
    }
    Ok(remembered)
}

/// Sends the customer to the status page of an order that was paid meanwhile, instead of
/// placing a second one.
async fn to_status_page(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
    order: &Order,
) -> Response {
    let token = match orders::order::status_token(conn, order.id).await {
        Ok(token) => token,
        Err(err) => return server_error(state, "cannot load the status token", &err),
    };
    if let Err(err) = save_cart(session, &Cart::new(order.bake_day_id)).await {
        tracing::warn!(error = %err, "cannot empty the cart");
    }
    Redirect::to(&format!("/bestelling/{token}")).into_response()
}

/// Pays an unpaid order again, when the customer sent the same checkout
/// ([`orders::same_as_order`]). The idempotency key makes Mollie return
/// the same payment if the first try did reach it.
async fn retry_payment(
    state: &AppState,
    session: &Session,
    (drop, cart): (&PublicDrop, &Cart),
    order: &Order,
    form: Fields,
) -> Response {
    match start_payment(state, order).await {
        Ok(started) => {
            if let Err(err) = session.remove::<i64>(UNPAID_KEY).await {
                tracing::warn!(error = %err, "cannot forget the unpaid order");
            }
            match started {
                Started::Pay(checkout_url) => {
                    if let Err(err) = save_cart(session, &Cart::new(drop.bake_day_id)).await {
                        tracing::warn!(error = %err, "cannot empty the cart");
                    }
                    Redirect::to(&checkout_url).into_response()
                }
                Started::Unpayable => status_page_of(state, session, order).await,
            }
        }
        Err(err) => {
            tracing::error!(error = %err, order = order.id.get(), "cannot start the payment");
            payment_unavailable(state, session, (drop, cart), form, &err).await
        }
    }
}

/// [`to_status_page`] on a connection of its own, for a handler that holds none.
async fn status_page_of(state: &AppState, session: &Session, order: &Order) -> Response {
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(state, "no database connection", &err),
    };
    to_status_page(state, &mut conn, session, order).await
}

/// The last order placed in this browser, whatever the login, so the hold-limit message can
/// link to it. Only the id is kept.
const HELD_KEY: &str = "held_order";

/// The status page of the last order this browser placed, while it waits for payment
/// within its hold. Never an order found by the email address in the form, which anyone
/// can type.
async fn own_held_order(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
) -> Option<String> {
    let id = match session.get::<i64>(HELD_KEY).await {
        Ok(id) => OrderId::new(id?),
        Err(err) => {
            tracing::warn!(error = %err, "cannot read the held order");
            return None;
        }
    };
    let order = match orders::order::get(conn, id).await {
        Ok(order) => order,
        Err(err) => {
            tracing::warn!(error = %err, "cannot load the held order");
            return None;
        }
    };
    let now = state.clock.now();
    if order.status != OrderStatus::PendingPayment
        || order.hold_expires_at.is_none_or(|hold| now >= hold)
    {
        return None;
    }
    match orders::order::status_token(conn, id).await {
        Ok(token) => Some(format!("/bestelling/{token}")),
        Err(err) => {
            tracing::warn!(error = %err, "cannot load the status token");
            None
        }
    }
}
