use std::collections::HashMap;

use askama::Template;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use bakedays::calendar::PublicDrop;
use bakedays::capacity::Remaining;
use bakedays::{PublicStatus, range};
use catalog::{KitchenMayContain, Pricing};
use domain::{BakeDayId, Money, OrderId, PriceRefused, ProductId};
use i18n::FluentArgs;
use orders::limits::SHOP_MAX_QTY;
use orders::{Cart, CartLine, Orders};
use sqlx::PgConnection;
use tower_sessions::Session;

use super::drops::{Answer, Ordering, menu_tiles};
use super::money::parse_euros;
use super::{drop_path, find_drop, save_cart, server_error, session_cart};
use crate::components::{self, Cell, Message, Table};
use crate::pages::{self, Layout};
use crate::state::AppState;

#[derive(Template)]
#[template(path = "shop/cart_update.html")]
struct CartUpdate<'a> {
    layout: Layout<'a>,
    cart: components::Cart,
    focus: bool,
    /// The other products on the menu, whose notes from earlier changes go.
    others: Vec<i64>,
    tile: Option<components::Product>,
    /// The basket of this drop holds something, so "Bestel hetzelfde" goes.
    hide_again: bool,
}

/// Catalog products, and the kitchen-wide may-contain list that every product shows and
/// needs approved before it can be ordered (F10).
pub(crate) struct Shelf {
    pub products: Vec<catalog::Product>,
    pub kitchen: KitchenMayContain,
}

impl Shelf {
    pub fn find(&self, id: ProductId) -> Option<&catalog::Product> {
        self.products.iter().find(|p| p.id == id)
    }
}

/// Catalog products by id; unknown ids are left out.
pub(crate) async fn load_products(
    conn: &mut PgConnection,
    ids: impl IntoIterator<Item = ProductId>,
) -> Result<Shelf, catalog::Error> {
    let mut products = Vec::new();
    for id in ids {
        match catalog::products::get(conn, id).await {
            Ok(product) => products.push(product),
            Err(catalog::Error::NotFound) => {}
            Err(err) => return Err(err),
        }
    }
    let kitchen = catalog::company::kitchen_may_contain(conn).await?;
    Ok(Shelf { products, kitchen })
}

/// The product ids a drop's public menu offers.
pub(crate) fn menu_ids(drop: &PublicDrop) -> Vec<ProductId> {
    drop.menu
        .iter()
        .flatten()
        .map(|item| item.product_id)
        .collect()
}

/// The cart panel for `day`. Prices come from the catalog of this moment; checkout
/// prices and checks everything again. `shelf` holds the cart's products. A line
/// whose product is no longer on `menu` stays visible, marked as unavailable and left
/// out of the total, so the customer can remove it.
pub(crate) fn view(
    state: &AppState,
    day: BakeDayId,
    cart: Option<&Cart>,
    shelf: &Shelf,
    menu: &[ProductId],
    can_check_out: bool,
    message: Option<Message>,
) -> Result<components::Cart, i18n::I18nError> {
    let t = &state.i18n;
    let mut rows = Vec::new();
    let mut summary = Vec::new();
    let mut removes = Vec::new();
    let mut slices = Vec::new();
    let mut total: i64 = 0;
    for (product_id, line) in cart
        .filter(|c| c.bake_day() == day)
        .into_iter()
        .flat_map(Cart::lines)
    {
        let Some(product) = shelf.find(product_id) else {
            continue;
        };
        let orderable = menu.contains(&product_id)
            && product.active
            && product.sold_online
            && product.allergens_approved(&shelf.kitchen);
        let amount_cell = if orderable {
            let unit = line.chosen_price.unwrap_or(product.pricing.price_incl());
            let amount = unit.cents().saturating_mul(i64::from(line.qty));
            total = total.saturating_add(amount);
            Cell::number(i18n::money(amount))
        } else {
            Cell::text(t.t("cart-line-unavailable", None)?)
        };
        let sliced = line.sliced && product.sliceable;
        let name = super::line_name(t, &product.name_nl, sliced)?;
        summary.push(super::summary_line(
            t,
            line.qty,
            &name,
            amount_cell.text.clone(),
        )?);
        rows.push(vec![
            Cell::text(name),
            Cell::number(line.qty.to_string()),
            amount_cell,
        ]);
        let mut args = FluentArgs::new();
        args.set("product", product.name_nl.clone());
        removes.push(components::CartRemove {
            product_id: product_id.get(),
            label: t.t("cart-remove", Some(&args))?,
        });
        if product.sliceable && orderable {
            slices.push(components::CartSlice {
                product_id: product_id.get(),
                sliced,
                label: t.t("cart-sliced", Some(&args))?,
            });
        }
    }
    let checkout = if can_check_out && !rows.is_empty() {
        format!("{}/afrekenen", drop_path(day))
    } else {
        String::new()
    };
    Ok(components::Cart {
        action: format!("{}/mandje", drop_path(day)),
        lines: Table {
            id: "mandje-regels".to_string(),
            caption: t.t("checkout-summary", None)?,
            head: vec![
                Cell::text(t.t("cart-product", None)?),
                Cell::number(t.t("product-qty", None)?),
                Cell::number(t.t("order-total", None)?),
            ],
            rows,
        },
        summary,
        total_cents: total,
        removes,
        slices,
        checkout,
        message,
    })
}

fn error(text: String) -> Message {
    Message {
        kind: "error",
        text,
    }
}

pub(crate) struct Change {
    pub product: ProductId,
    pub qty: u32,
    pub price: Option<Money>,
    pub sliced: bool,
}

/// The pieces, price and slicing typed for `product`; an unreadable count is above every
/// maximum.
fn typed(form: &HashMap<String, String>, product: ProductId) -> (u32, Option<Money>, bool) {
    let qty = form
        .get(&format!("aantal-{}", product.get()))
        .map_or("", |q| q.trim())
        .parse::<u32>()
        .unwrap_or(u32::MAX);
    let chosen = form
        .get(&format!("prijs-{}", product.get()))
        .and_then(|raw| parse_euros(raw));
    (qty, chosen, sliced_box(form, product))
}

/// Checks one add, change or remove typed into a product's form. `Err` holds the Dutch
/// message for the customer.
async fn check(
    conn: &mut PgConnection,
    state: &AppState,
    drop: &PublicDrop,
    product: ProductId,
    form: &HashMap<String, String>,
) -> Result<Result<Change, String>, Box<Response>> {
    let (qty, chosen, sliced) = typed(form, product);
    check_line(conn, state, drop, product, qty, chosen, sliced).await
}

/// Checks `qty` pieces of `product` at the `chosen` price against the drop's menu and
/// stock; the price counts only for a pay-what-you-want product, which needs one. The
/// wish to have it `sliced` counts only for a product the baker slices. `Err` holds the
/// Dutch message for the customer.
pub(crate) async fn check_line(
    conn: &mut PgConnection,
    state: &AppState,
    drop: &PublicDrop,
    product: ProductId,
    qty: u32,
    chosen: Option<Money>,
    sliced: bool,
) -> Result<Result<Change, String>, Box<Response>> {
    check_change(
        conn,
        state,
        drop,
        Change {
            product,
            qty,
            price: chosen,
            sliced,
        },
        None,
    )
    .await
}

pub(crate) async fn check_change(
    conn: &mut PgConnection,
    state: &AppState,
    drop: &PublicDrop,
    change: Change,
    replaces: Option<OrderId>,
) -> Result<Result<Change, String>, Box<Response>> {
    let Change {
        product,
        qty,
        price: chosen,
        sliced,
    } = change;
    let t = &state.i18n;
    let msg = |id: &str, args: Option<&FluentArgs<'_>>| {
        t.t(id, args)
            .map_err(|err| Box::new(server_error(state, "missing text", &err)))
    };
    let day = drop.bake_day_id;
    let menu = menu_ids(drop);
    if qty > SHOP_MAX_QTY {
        let mut args = FluentArgs::new();
        args.set("max", SHOP_MAX_QTY);
        return Ok(Err(msg("cart-error-qty", Some(&args))?));
    }
    if qty == 0 {
        return Ok(Ok(Change {
            product,
            qty: 0,
            price: None,
            sliced: false,
        }));
    }
    let replacing_last = replaces.is_some() && drop.status == PublicStatus::SoldOut;
    if drop.status != PublicStatus::Open && !replacing_last {
        return Ok(Err(msg("cart-error-closed", None)?));
    }
    if !menu.contains(&product) {
        return Ok(Err(msg("cart-error-unavailable", None)?));
    }
    let shelf = load_products(conn, [product])
        .await
        .map_err(|err| Box::new(server_error(state, "cannot load products", &err)))?;
    let Some(catalog) = shelf.find(product) else {
        return Ok(Err(msg("cart-error-unavailable", None)?));
    };
    if !catalog.allergens_approved(&shelf.kitchen) {
        return Ok(Err(msg("cart-error-unavailable", None)?));
    }
    let price = match catalog.pricing {
        Pricing::Fixed(_) => None,
        Pricing::PayWhatYouWant(pwyw) => {
            let Some(chosen) = chosen else {
                return Ok(Err(msg("cart-error-price", None)?));
            };
            match pwyw.check(chosen) {
                Ok(price) => Some(price),
                Err(PriceRefused::BelowMinimum { min, .. }) => {
                    let mut args = FluentArgs::new();
                    args.set("min", i18n::money(min.cents()));
                    return Ok(Err(msg("cart-error-price-low", Some(&args))?));
                }
                Err(PriceRefused::AboveMaximum { max, .. }) => {
                    let mut args = FluentArgs::new();
                    args.set("max", i18n::money(max.cents()));
                    return Ok(Err(msg("cart-error-price-high", Some(&args))?));
                }
            }
        }
    };
    let clock = state.clock.as_ref();
    let left = range::availability(conn, day, &Orders::new(clock).excluding_hold(replaces))
        .await
        .map_err(|err| Box::new(server_error(state, "cannot read the stock", &err)))?
        .into_iter()
        .find(|a| a.product_id == product)
        .map(|a| a.remaining);
    if let Some(Remaining::Pieces(n)) = left
        && qty > n
    {
        let mut args = FluentArgs::new();
        args.set("n", n);
        return Ok(Err(msg("cart-error-capacity", Some(&args))?));
    }
    Ok(Ok(Change {
        product,
        qty,
        price,
        sliced: sliced && catalog.sliceable,
    }))
}

/// Slicing on or off for a line, from its box in the basket: the line keeps its pieces and
/// price. `Err` holds the Dutch message for the customer.
async fn check_slice(
    conn: &mut PgConnection,
    state: &AppState,
    drop: &PublicDrop,
    cart: Option<&Cart>,
    product: ProductId,
    form: &HashMap<String, String>,
) -> Result<Result<Change, String>, Box<Response>> {
    let msg = |id: &str| {
        state
            .i18n
            .t(id, None)
            .map_err(|err| Box::new(server_error(state, "missing text", &err)))
    };
    let Some(line) = cart
        .filter(|c| c.bake_day() == drop.bake_day_id)
        .and_then(|c| c.lines().find(|(id, _)| *id == product))
        .map(|(_, line)| line)
    else {
        return Ok(Err(msg("cart-error-unavailable")?));
    };
    if drop.status != PublicStatus::Open {
        return Ok(Err(msg("cart-error-closed")?));
    }
    let sliceable = load_products(conn, [product])
        .await
        .map_err(|err| Box::new(server_error(state, "cannot load products", &err)))?
        .find(product)
        .is_some_and(|p| p.sliceable);
    let wanted = form
        .get(&format!("mandje-gesneden-{}", product.get()))
        .is_some_and(|value| value == "ja");
    Ok(Ok(Change {
        product,
        qty: line.qty,
        price: line.chosen_price,
        sliced: wanted && sliceable,
    }))
}

/// What a change did to the cart, as the id of its message.
fn change_text(before: Option<CartLine>, change: &Change, replaced: bool) -> &'static str {
    if change.qty == 0 && before.is_none() {
        "cart-unchanged"
    } else if change.qty == 0 {
        "cart-removed"
    } else if replaced {
        "cart-replaced"
    } else {
        match before {
            None => "cart-added",
            Some(line)
                if line.qty == change.qty
                    && line.chosen_price == change.price
                    && line.sliced == change.sliced =>
            {
                "cart-unchanged"
            }
            Some(_) => "cart-updated",
        }
    }
}

/// Adds, changes or removes one product (F4, F4b). htmx gets the cart panel back, with the
/// product's card and the menu's basket link out of band. The answer shows where the
/// customer is: at the card, or in the panel for a remove button there (`bron=mandje`),
/// which then also takes the focus. A plain form post goes back to the drop's page, to
/// the card or the panel.
pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    session: Session,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let day = BakeDayId::new(id);
    let Some(product) = form
        .get("product")
        .and_then(|raw| raw.parse::<i64>().ok())
        .map(ProductId::new)
    else {
        return pages::error(&state, StatusCode::BAD_REQUEST);
    };
    let from_panel = form.get("bron").is_some_and(|source| source == "mandje");
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let drop = match find_drop(&mut conn, &state, day).await {
        Ok(Some(drop)) => drop,
        Ok(None) => return pages::error(&state, StatusCode::NOT_FOUND),
        Err(err) => return server_error(&state, "cannot load the drop", &err),
    };
    let mut cart = session_cart(&session).await;
    let checked = if form.contains_key("snijden") {
        check_slice(&mut conn, &state, &drop, cart.as_ref(), product, &form).await
    } else {
        check(&mut conn, &state, &drop, product, &form).await
    };
    let checked = match checked {
        Ok(checked) => checked,
        Err(response) => return *response,
    };
    let message = match checked {
        Err(text) => error(text),
        Ok(change) => {
            let before = cart
                .as_ref()
                .filter(|c| c.bake_day() == day)
                .and_then(|c| c.lines().find(|(id, _)| *id == change.product))
                .map(|(_, line)| line);
            let mut replaced = false;
            let mut next = match cart.take() {
                Some(existing) if existing.bake_day() == day => existing,
                Some(other_drop) if change.qty == 0 => other_drop,
                Some(_) => {
                    replaced = true;
                    Cart::new(day)
                }
                None => Cart::new(day),
            };
            if next.bake_day() == day {
                if let Err(err) = next.set(change.product, change.qty, change.price) {
                    return server_error(&state, "cart refused a checked quantity", &err);
                }
                next.set_sliced(change.product, change.sliced);
            }
            if let Err(err) = save_cart(&session, &next).await {
                return server_error(&state, "cannot save the cart", &err);
            }
            cart = Some(next);
            let text = match state.i18n.t(change_text(before, &change, replaced), None) {
                Ok(text) => text,
                Err(err) => return server_error(&state, "missing text", &err),
            };
            Message {
                kind: if replaced { "warning" } else { "success" },
                text,
            }
        }
    };
    let answer = Answer {
        product,
        qty: form
            .get(&format!("aantal-{}", product.get()))
            .cloned()
            .unwrap_or_default(),
        price: form.get(&format!("prijs-{}", product.get())).cloned(),
        sliced: sliced_box(&form, product),
        message,
    };
    let failed = answer.message.kind == "error";
    if !headers.contains_key("hx-request") {
        return if failed {
            let extras = super::drops::Extras {
                answer: Some(answer),
                ..super::drops::Extras::default()
            };
            super::drops::menu_page(&state, &mut conn, &session, day, extras).await
        } else if from_panel {
            Redirect::to(&format!("{}#mandje", drop_path(day))).into_response()
        } else {
            Redirect::to(&format!("{}#product-{}", drop_path(day), product.get())).into_response()
        };
    }
    let link = super::basket_link(day, cart.as_ref(), true);
    let cart = cart.filter(|c| c.bake_day() == day);
    let orderable = drop.status == PublicStatus::Open;
    if !orderable && cart.as_ref().is_none_or(Cart::is_empty) {
        return ([("hx-redirect", drop_path(day))], "").into_response();
    }
    let token = match crate::csrf::token(&session).await {
        Ok(token) => token,
        Err(err) => return server_error(&state, "cannot read the session", &err),
    };
    let shelf = match load_products(&mut conn, cart.iter().flat_map(Cart::products)).await {
        Ok(shelf) => shelf,
        Err(err) => return server_error(&state, "cannot load products", &err),
    };
    let ordering = Ordering {
        action: format!("{}/mandje", drop_path(day)),
        cart: cart.as_ref(),
    };
    let mut tile = match menu_tiles(&state, &mut conn, &drop, Some(&ordering), Some(product)).await
    {
        Ok(menu) if menu.regrouped(&headers) => {
            std::mem::drop(conn);
            let who = match super::again::who(&state, &session).await {
                Ok(who) => who,
                Err(err) => return server_error(&state, "cannot read the customer login", &err),
            };
            let mut conn = match state.pool.acquire().await {
                Ok(conn) => conn,
                Err(err) => return server_error(&state, "no database connection", &err),
            };
            let requested = headers
                .get("x-reorder-id")
                .and_then(|id| id.to_str().ok()?.parse().ok())
                .map(OrderId::new);
            let mut extras = super::drops::Extras {
                who,
                requested,
                ..super::drops::Extras::default()
            };
            if from_panel {
                extras.cart_message = Some(answer.message);
            } else {
                extras.answer = Some(answer);
            }
            return super::drops::refresh_menu(&state, &mut conn, &session, day, extras).await;
        }
        Ok(menu) => menu.products.into_iter().flatten().next(),
        Err(err) => return server_error(&state, "cannot show the card", &err),
    };
    let message = match &mut tile {
        Some(tile) if !from_panel => {
            answer.show_at(tile);
            None
        }
        _ => Some(answer.message),
    };
    let hide_again = cart.as_ref().is_some_and(|c| !c.is_empty());
    let menu = menu_ids(&drop);
    match view(
        &state,
        day,
        cart.as_ref(),
        &shelf,
        &menu,
        orderable,
        message,
    ) {
        Ok(panel) => pages::render(
            &state,
            StatusCode::OK,
            &CartUpdate {
                layout: Layout::new(&state)
                    .with_csrf_token(token)
                    .with_basket_link(link),
                cart: panel,
                focus: from_panel,
                others: menu
                    .iter()
                    .map(|id| id.get())
                    .filter(|id| *id != product.get())
                    .collect(),
                tile,
                hide_again,
            },
        ),
        Err(err) => server_error(&state, "cannot build the cart", &err),
    }
}

/// Whether the "Gesneden" box of `product` was ticked.
fn sliced_box(form: &HashMap<String, String>, product: ProductId) -> bool {
    form.get(&format!("gesneden-{}", product.get()))
        .is_some_and(|value| value == "ja")
}
