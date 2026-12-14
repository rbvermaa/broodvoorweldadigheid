//! "Bestel hetzelfde": the basket of an open drop filled with the customer's last order
//! (F4, F4b; ADR 0015). The order comes from the session: the signed-in customer's own
//! orders, or the one order a guest placed in this browser. Never from an email address,
//! and an order id from a request counts only after that check.

use std::collections::HashMap;

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use bakedays::calendar::PublicDrop;
use bakedays::{PublicStatus, range};
use domain::{BakeDayId, CustomerId, OrderId, ProductId};
use i18n::FluentArgs;
use orders::again::{self, Defaults, Offer, Plan, Price, Skipped};
use orders::donations::DonationChoice;
use orders::limits::SHOP_MAX_QTY;
use orders::{Cart, Order, Orders};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use tower_sessions::Session;

use super::cart::{self, Shelf};
use super::drops::{Ordering, menu_tiles};
use super::{LAST_ORDER_KEY, drop_path, find_drop, save_cart, server_error, session_cart};
use crate::components::{self, Message};
use crate::customer_session;
use crate::pages::{self, Layout};
use crate::state::AppState;

/// The form field and query parameter that name the earlier order.
pub(crate) const ORDER_FIELD: &str = "bestelling";
pub(crate) const QUERY: &str = "opnieuw";
/// The checkout defaults of the last "Bestel hetzelfde", for its drop only.
pub(crate) const DEFAULTS_KEY: &str = "order_again";

/// Whose earlier orders this session may use.
#[derive(Default)]
pub(crate) enum Who {
    #[default]
    Nobody,
    Customer(CustomerId),
    /// The last order a guest placed in this browser.
    Guest(OrderId),
}

/// Reads who is on the session. Reads nothing for a visitor without a session cookie, and
/// takes a pool connection only for a customer login, so call it before holding one.
///
/// # Errors
/// Fails when the session store or the customer login cannot be read.
pub(crate) async fn who(
    state: &AppState,
    session: &Session,
) -> Result<Who, customer_session::Error> {
    if let Some(customer) = customer_session::current(state, session).await? {
        return Ok(Who::Customer(customer.id));
    }
    Ok(match session.get::<i64>(LAST_ORDER_KEY).await? {
        Some(id) => Who::Guest(OrderId::new(id)),
        None => Who::Nobody,
    })
}

/// The earlier order to fill the basket with: for a customer the `requested` one if it is
/// their own and can be ordered again, else their newest that can; for a guest only the
/// order this browser placed. `None` for anyone else.
pub(crate) async fn earlier(
    conn: &mut PgConnection,
    who: &Who,
    requested: Option<OrderId>,
) -> Result<Option<Order>, orders::Error> {
    match who {
        Who::Nobody => Ok(None),
        Who::Guest(id) => again::remembered(conn, *id).await,
        Who::Customer(customer) => {
            if let Some(id) = requested
                && let Some(order) = again::own_order(conn, *customer, id).await?
            {
                return Ok(Some(order));
            }
            again::last_of_customer(conn, *customer).await
        }
    }
}

/// An order id from a form or query; anything else counts as none.
pub(crate) fn requested(values: &HashMap<String, String>, key: &str) -> Option<OrderId> {
    values
        .get(key)
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .map(OrderId::new)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Orders(#[from] orders::Error),
    #[error(transparent)]
    Catalog(#[from] catalog::Error),
    #[error(transparent)]
    BakeDays(#[from] bakedays::Error),
    #[error(transparent)]
    Text(#[from] i18n::I18nError),
}

/// `earlier` mapped onto `drop` as it is now, and the catalog products of its lines.
async fn plan(
    state: &AppState,
    conn: &mut PgConnection,
    drop: &PublicDrop,
    earlier: &Order,
) -> Result<(Plan, Shelf), Error> {
    let ids: Vec<ProductId> = earlier.lines.iter().map(|l| l.product_id).collect();
    let shelf = cart::load_products(conn, ids).await?;
    let clock = state.clock.as_ref();
    let stock = range::availability(conn, drop.bake_day_id, &Orders::new(clock)).await?;
    let menu = cart::menu_ids(drop);
    let plan = again::plan(
        &earlier.lines,
        &Offer {
            products: &shelf.products,
            kitchen: &shelf.kitchen,
            menu: &menu,
            stock: &stock,
            max_qty: SHOP_MAX_QTY,
        },
    );
    Ok((plan, shelf))
}

/// The products of `drop` that "Bestel hetzelfde" can put in a basket now.
pub(crate) async fn orderable(
    state: &AppState,
    conn: &mut PgConnection,
    drop: &PublicDrop,
) -> Result<Vec<ProductId>, Error> {
    let menu = cart::menu_ids(drop);
    let shelf = cart::load_products(conn, menu.clone()).await?;
    let clock = state.clock.as_ref();
    let stock = range::availability(conn, drop.bake_day_id, &Orders::new(clock)).await?;
    Ok(Offer {
        products: &shelf.products,
        kitchen: &shelf.kitchen,
        menu: &menu,
        stock: &stock,
        max_qty: SHOP_MAX_QTY,
    }
    .orderable())
}

fn name(shelf: &Shelf, id: ProductId) -> Option<String> {
    shelf.find(id).map(|product| product.name_nl.clone())
}

/// The block above the menu of an open drop whose basket is empty, when the earlier order
/// of `who` has a bread that can be ordered now.
pub(crate) async fn block(
    state: &AppState,
    conn: &mut PgConnection,
    drop: &PublicDrop,
    who: &Who,
    requested: Option<OrderId>,
) -> Result<Option<components::Again>, Error> {
    let Some(earlier) = earlier(conn, who, requested).await? else {
        return Ok(None);
    };
    let earlier = &earlier;
    let (plan, shelf) = plan(state, conn, drop, earlier).await?;
    if plan.lines.is_empty() {
        return Ok(None);
    }
    let t = &state.i18n;
    let mut lines = Vec::new();
    for (id, qty) in again::summary(&earlier.lines) {
        if let Some(product) = name(&shelf, id) {
            let mut args = FluentArgs::new();
            args.set("qty", qty);
            args.set("product", product);
            lines.push(t.t("again-line", Some(&args))?);
        }
    }
    let mut args = FluentArgs::new();
    args.set("lines", lines.join(", "));
    Ok(Some(components::Again {
        action: format!("{}/opnieuw", drop_path(drop.bake_day_id)),
        order: earlier.id.get(),
        summary: t.t("again-summary", Some(&args))?,
        hint: t.t("again-hint", None)?,
    }))
}

/// The checkout choices of the last "Bestel hetzelfde" in this browser.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Remembered {
    bake_day: i64,
    slot: Option<i64>,
    charity: Option<i64>,
    save: bool,
}

/// The pickup slot and donation field values to start the checkout of `day` with.
pub(crate) async fn checkout_defaults(
    session: &Session,
    day: BakeDayId,
) -> Option<(Option<i64>, Option<DonationChoice>)> {
    let remembered = match session.get::<Remembered>(DEFAULTS_KEY).await {
        Ok(remembered) => remembered?,
        Err(error) => {
            tracing::warn!(%error, "cannot read the order-again defaults");
            return None;
        }
    };
    if remembered.bake_day != day.get() {
        return None;
    }
    let donation = match (remembered.save, remembered.charity) {
        (true, _) => Some(DonationChoice::Save),
        (false, Some(id)) => Some(DonationChoice::Charity(domain::CharityId::new(id))),
        (false, None) => None,
    };
    Some((remembered.slot, donation))
}

/// Forgets the checkout defaults once an order is placed.
pub(crate) async fn forget_defaults(session: &Session) {
    if let Err(error) = session.remove::<Remembered>(DEFAULTS_KEY).await {
        tracing::warn!(%error, "cannot forget the order-again defaults");
    }
}

async fn remember_defaults(session: &Session, day: BakeDayId, defaults: Defaults) {
    let remembered = Remembered {
        bake_day: day.get(),
        slot: defaults.slot.map(|slot| slot.get()),
        charity: match defaults.donation {
            Some(DonationChoice::Charity(id)) => Some(id.get()),
            _ => None,
        },
        save: defaults.donation == Some(DonationChoice::Save),
    };
    if let Err(error) = session.insert(DEFAULTS_KEY, remembered).await {
        tracing::warn!(%error, "cannot remember the order-again defaults");
    }
}

#[derive(Template)]
#[template(path = "shop/again_update.html")]
struct AgainUpdate<'a> {
    layout: Layout<'a>,
    cart: components::Cart,
    tiles: Vec<components::Product>,
}

/// What filling the basket did, as one message for the cart panel.
fn message(
    state: &AppState,
    shelf: &Shelf,
    plan: &Plan,
    refused: &[(ProductId, String)],
    replaced: bool,
    filled: bool,
) -> Result<Message, i18n::I18nError> {
    let t = &state.i18n;
    let named = |id: &str, product: ProductId, more: &[(&str, String)]| {
        let mut args = FluentArgs::new();
        args.set("product", name(shelf, product).unwrap_or_default());
        for (key, value) in more {
            args.set(*key, value.clone());
        }
        t.t(id, Some(&args))
    };
    let mut notes = Vec::new();
    if replaced && filled {
        notes.push(t.t("cart-replaced", None)?);
    }
    for skipped in &plan.skipped {
        notes.push(match *skipped {
            Skipped::NotBaked(id) => named("again-not-baked", id, &[])?,
            Skipped::SoldOut(id) => named("again-sold-out", id, &[])?,
        });
    }
    for lowered in &plan.lowered {
        notes.push(named(
            "again-lowered",
            lowered.product_id,
            &[("qty", lowered.qty.to_string())],
        )?);
    }
    for line in &plan.lines {
        if let Price::Changed { was, now } = line.price {
            notes.push(named(
                "again-price-changed",
                line.product_id,
                &[
                    ("was", i18n::money(was.cents())),
                    ("now", i18n::money(now.cents())),
                ],
            )?);
        }
    }
    for (product, reason) in refused {
        notes.push(named(
            "again-refused",
            *product,
            &[("reason", reason.clone())],
        )?);
    }
    let first = t.t(
        if filled {
            "again-filled"
        } else {
            "again-nothing"
        },
        None,
    )?;
    let kind = if !filled || !notes.is_empty() {
        "warning"
    } else {
        "success"
    };
    notes.insert(0, first);
    Ok(Message {
        kind,
        text: notes.join(" "),
    })
}

/// "Bestel hetzelfde" (F4, F4b): sets the empty basket of an open drop to the customer's
/// earlier order, each line through the same check as a normal add. htmx gets the cart
/// panel, every card and the basket link back, and the block goes; without JavaScript the
/// drop's page shows with the message in the cart.
pub async fn fill(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    session: Session,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let day = BakeDayId::new(id);
    let htmx = headers.contains_key("hx-request");
    let back = || {
        let to = format!("{}#mandje", drop_path(day));
        if htmx {
            ([("hx-redirect", to)], "").into_response()
        } else {
            Redirect::to(&to).into_response()
        }
    };
    let who = match who(&state, &session).await {
        Ok(who) => who,
        Err(err) => return server_error(&state, "cannot read the session", &err),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let drop = match find_drop(&mut conn, &state, day).await {
        Ok(Some(drop)) => drop,
        Ok(None) => return pages::error(&state, StatusCode::NOT_FOUND),
        Err(err) => return server_error(&state, "cannot load the drop", &err),
    };
    let existing = session_cart(&session).await.filter(|c| !c.is_empty());
    if drop.status != PublicStatus::Open || existing.as_ref().is_some_and(|c| c.bake_day() == day) {
        return back();
    }
    let earlier = match earlier(&mut conn, &who, requested(&form, ORDER_FIELD)).await {
        Ok(Some(order)) => order,
        Ok(None) => return back(),
        Err(err) => return server_error(&state, "cannot load the earlier order", &err),
    };
    let (plan, shelf) = match plan(&state, &mut conn, &drop, &earlier).await {
        Ok(found) => found,
        Err(err) => return server_error(&state, "cannot map the earlier order", &err),
    };
    let mut next = Cart::new(day);
    let mut refused = Vec::new();
    for line in &plan.lines {
        let checked = cart::check_line(
            &mut conn,
            &state,
            &drop,
            line.product_id,
            line.qty,
            line.price.chosen(),
            line.sliced,
        )
        .await;
        match checked {
            Ok(Ok(change)) => {
                if let Err(err) = next.set(change.product, change.qty, change.price) {
                    return server_error(&state, "cart refused a checked quantity", &err);
                }
                next.set_sliced(change.product, change.sliced);
            }
            Ok(Err(reason)) => refused.push((line.product_id, reason)),
            Err(response) => return *response,
        }
    }
    let filled = !next.is_empty();
    let replaced = existing.is_some();
    if filled {
        if let Err(err) = save_cart(&session, &next).await {
            return server_error(&state, "cannot save the cart", &err);
        }
        match again::defaults(&mut conn, &earlier, day).await {
            Ok(defaults) => remember_defaults(&session, day, defaults).await,
            Err(err) => tracing::warn!(error = %err, "cannot read the earlier checkout choices"),
        }
    }
    let message = match message(&state, &shelf, &plan, &refused, replaced, filled) {
        Ok(message) => message,
        Err(err) => return server_error(&state, "missing text", &err),
    };
    let cart = if filled { Some(next) } else { existing };
    let extras = super::drops::Extras {
        cart_message: Some(message),
        who,
        requested: Some(earlier.id),
        ..super::drops::Extras::default()
    };
    if !htmx {
        return super::drops::menu_page(&state, &mut conn, &session, day, extras).await;
    }
    answer(
        &state,
        &mut conn,
        &session,
        &drop,
        cart.as_ref(),
        extras,
        &headers,
    )
    .await
}

async fn answer(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
    drop: &PublicDrop,
    cart: Option<&Cart>,
    extras: super::drops::Extras,
    headers: &HeaderMap,
) -> Response {
    let day = drop.bake_day_id;
    let link = super::basket_link(day, cart, true);
    let cart = cart.filter(|c| c.bake_day() == day);
    let token = match crate::csrf::token(session).await {
        Ok(token) => token,
        Err(err) => return server_error(state, "cannot read the session", &err),
    };
    let shelf = match cart::load_products(conn, cart.into_iter().flat_map(Cart::products)).await {
        Ok(shelf) => shelf,
        Err(err) => return server_error(state, "cannot load products", &err),
    };
    let ordering = Ordering {
        action: format!("{}/mandje", drop_path(day)),
        cart,
    };
    let tiles = match menu_tiles(state, conn, drop, Some(&ordering), None).await {
        Ok(menu) if menu.regrouped(headers) => {
            return super::drops::refresh_menu(state, conn, session, day, extras).await;
        }
        Ok(menu) => menu.products.unwrap_or_default(),
        Err(err) => return server_error(state, "cannot show the cards", &err),
    };
    let menu = cart::menu_ids(drop);
    match cart::view(state, day, cart, &shelf, &menu, true, extras.cart_message) {
        Ok(panel) => pages::render(
            state,
            StatusCode::OK,
            &AgainUpdate {
                layout: Layout::new(state)
                    .with_csrf_token(token)
                    .with_basket_link(link),
                cart: panel,
                tiles,
            },
        ),
        Err(err) => server_error(state, "cannot build the cart", &err),
    }
}
