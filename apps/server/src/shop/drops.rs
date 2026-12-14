use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bakedays::calendar::{PublicDrop, public_drops};
use bakedays::capacity::Remaining;
use bakedays::{PublicStatus, range};
use catalog::Pricing;
use domain::{BakeDayId, ProductId};
use i18n::FluentArgs;
use jiff::ToSpan;
use orders::Orders;
use sqlx::PgConnection;
use tower_sessions::Session;

use super::money::field_value;
use super::{
    again, cart, drop_path, drop_view, find_drop, load_session, server_error, session_cart, today,
};
use crate::components::{self, ApprovedAllergens, Message, PriceChoice, ProductOrder};
use crate::pages::{self, Layout};
use crate::state::AppState;

const CALENDAR_WEEKS: i32 = 12;
const ICAL_DAYS_BACK: i32 = 31;
const ICAL_DAYS_AHEAD: i32 = 366;

#[derive(Template)]
#[template(path = "shop/drops.html")]
struct Calendar<'a> {
    layout: Layout<'a>,
    drops: Vec<components::Drop>,
}

#[derive(Template)]
#[template(path = "shop/drop.html")]
struct DropPage<'a> {
    layout: Layout<'a>,
    menu_key: u64,
    drop: components::Drop,
    /// `None` until the menu is published.
    menu: Option<Vec<MenuCard>>,
    /// `None` while the drop is open for orders.
    notice: Option<Notice>,
    /// `None` when nothing can be ordered and the cart holds nothing to show.
    cart: Option<components::Cart>,
    /// "Bestel hetzelfde", for a returning customer with an empty basket.
    again: Option<components::Again>,
}

/// Why a drop cannot be ordered from, in one sentence.
struct Notice {
    text: String,
    next: Option<NextDrop>,
}

/// Another drop to order from instead, as a sentence that links to it.
struct NextDrop {
    href: String,
    text: String,
}

/// The earliest other open drop. Once `drop` is over, a drop that still opens will do: the
/// first one after `drop`, else the earliest. A drop that has yet to open itself only
/// points to one that is open.
fn next_drop<'a>(drop: &PublicDrop, coming: &'a [PublicDrop]) -> Option<&'a PublicDrop> {
    let waiting = |status| matches!(status, PublicStatus::Planned | PublicStatus::MenuAnnounced);
    let others = || {
        coming
            .iter()
            .filter(|other| other.bake_day_id != drop.bake_day_id)
    };
    let upcoming = || others().filter(|other| waiting(other.status));
    others()
        .find(|other| other.status == PublicStatus::Open)
        .or_else(|| {
            upcoming()
                .filter(|other| other.date > drop.date)
                .min_by_key(|other| other.date)
                .or_else(|| upcoming().min_by_key(|other| other.date))
                .filter(|_| !waiting(drop.status))
        })
}

fn notice(
    state: &AppState,
    drop: &PublicDrop,
    view: &components::Drop,
    coming: &[PublicDrop],
) -> Result<Option<Notice>, i18n::I18nError> {
    let t = &state.i18n;
    let now = state.clock.now();
    let text = match (drop.status, &view.ordering) {
        (PublicStatus::Open, _) => return Ok(None),
        (PublicStatus::Planned | PublicStatus::MenuAnnounced, Some(opens))
            if !view.opens.is_empty() =>
        {
            let mut args = FluentArgs::new();
            args.set("when", opens.when.clone());
            t.t("drop-state-opens", Some(&args))?
        }
        (PublicStatus::Planned | PublicStatus::MenuAnnounced, _) => {
            t.t("drop-state-planned", None)?
        }
        (PublicStatus::SoldOut, _) => t.t("drop-state-sold-out", None)?,
        (PublicStatus::Closed, _) if drop.cutoff_at.is_some_and(|cutoff| now >= cutoff) => {
            t.t("drop-state-deadline-passed", None)?
        }
        (PublicStatus::Closed, _) => t.t("drop-state-closed", None)?,
        (PublicStatus::Cancelled, _) => t.t("drop-state-cancelled", None)?,
    };
    let next = match next_drop(drop, coming) {
        Some(other) => {
            let other_view = drop_view(state, other, true)?;
            let mut args = FluentArgs::new();
            args.set("date", other_view.date);
            let id = if other.status == PublicStatus::Open {
                "drop-next-open"
            } else {
                "drop-next-upcoming"
            };
            Some(NextDrop {
                href: other_view.link,
                text: t.t(id, Some(&args))?,
            })
        }
        None => None,
    };
    Ok(Some(Notice { text, next }))
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ListError {
    #[error("no database connection: {0}")]
    Pool(#[from] sqlx::Error),
    #[error("cannot list drops: {0}")]
    Drops(#[from] bakedays::Error),
    #[error("cannot load products: {0}")]
    Products(#[from] catalog::Error),
    #[error("cannot show drops: {0}")]
    Text(#[from] i18n::I18nError),
}

/// The coming weeks' drops (F1a), planned drops included.
pub(crate) async fn coming(
    state: &AppState,
    conn: &mut PgConnection,
) -> Result<Vec<PublicDrop>, ListError> {
    let from = today(state);
    let to = from.checked_add(CALENDAR_WEEKS.weeks()).unwrap_or(from);
    let clock = state.clock.as_ref();
    Ok(public_drops(conn, clock, from, to, &Orders::new(clock)).await?)
}

fn views(state: &AppState, drops: &[PublicDrop]) -> Result<Vec<components::Drop>, ListError> {
    Ok(drops
        .iter()
        .map(|drop| drop_view(state, drop, true))
        .collect::<Result<_, _>>()?)
}

/// The drop the home page features, with its menu to look at; ordering is on its own page.
pub(crate) struct Featured {
    pub drop: components::Drop,
    /// `None` until the menu is published.
    pub menu: Option<Vec<MenuCard>>,
    /// The pickup moments after the first one.
    pub more_pickups: i64,
}

/// The home page's drops (F1a): the earliest open one to feature, and the others.
pub(crate) async fn for_home(
    state: &AppState,
) -> Result<(Option<Featured>, Vec<components::Drop>), ListError> {
    let mut conn = state.pool.acquire().await?;
    let mut drops = coming(state, &mut conn).await?;
    let open = drops
        .iter()
        .position(|drop| drop.status == PublicStatus::Open)
        .map(|index| drops.remove(index));
    let featured = match open {
        Some(drop) => Some(Featured {
            menu: menu_tiles(state, &mut conn, &drop, None, None)
                .await
                .map(|menu| menu.products.map(menu_cards))
                .unwrap_or_else(|error| {
                    tracing::error!(%error, "home page without the menu");
                    None
                }),
            more_pickups: i64::try_from(drop.pickups.len().saturating_sub(1)).unwrap_or(i64::MAX),
            drop: drop_view(state, &drop, true)?,
        }),
        None => None,
    };
    Ok((featured, views(state, &drops)?))
}

/// The public drop calendar (F1a): the coming weeks, planned drops included.
pub async fn calendar(State(state): State<AppState>) -> Response {
    let drops = match state.pool.acquire().await {
        Ok(mut conn) => coming(&state, &mut conn).await,
        Err(err) => Err(err.into()),
    };
    match drops.and_then(|drops| views(&state, &drops)) {
        Ok(drops) => pages::render(
            &state,
            StatusCode::OK,
            &Calendar {
                layout: Layout::new(&state),
                drops,
            },
        ),
        Err(err) => server_error(&state, "cannot show the drop calendar", &err),
    }
}

/// The iCal feed of the public drops (F1a), from a month back to a year ahead.
pub async fn ical(State(state): State<AppState>) -> Response {
    let today = today(&state);
    let from = today.checked_sub(ICAL_DAYS_BACK.days()).unwrap_or(today);
    let to = today.checked_add(ICAL_DAYS_AHEAD.days()).unwrap_or(today);
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let clock = state.clock.as_ref();
    let drops = match public_drops(&mut conn, clock, from, to, &Orders::new(clock)).await {
        Ok(drops) => drops,
        Err(err) => return server_error(&state, "cannot list drops", &err),
    };
    match bakedays::ical::render(&drops, &state.i18n, state.config.public_host(), clock.now()) {
        Ok(body) => (
            [
                (CONTENT_TYPE, "text/calendar; charset=utf-8"),
                (CACHE_CONTROL, "public, max-age=900"),
            ],
            body,
        )
            .into_response(),
        Err(err) => server_error(&state, "cannot write the iCal feed", &err),
    }
}

pub async fn photo(
    State(state): State<AppState>,
    Path((day, product, kind, size)): Path<(i64, i64, String, String)>,
) -> Response {
    let missing = || pages::error(&state, StatusCode::NOT_FOUND);
    let Some(kind) = catalog::showcase::Kind::parse(&kind) else {
        return missing();
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let product = ProductId::new(product);
    match find_drop(&mut conn, &state, BakeDayId::new(day)).await {
        Ok(Some(drop)) if cart::menu_ids(&drop).contains(&product) => {}
        Ok(_) => return missing(),
        Err(err) => return server_error(&state, "cannot load the drop", &err),
    }
    match catalog::showcase::photo(&mut conn, product, kind, &size).await {
        Ok(bytes) => (
            [
                (CONTENT_TYPE, "image/jpeg"),
                (CACHE_CONTROL, "public, max-age=300"),
            ],
            bytes,
        )
            .into_response(),
        Err(catalog::Error::NotFound) => missing(),
        Err(err) => server_error(&state, "cannot load the product photo", &err),
    }
}

/// A drop's page: its facts, the menu once published, and the cart (F1a, F4, F4b, F4c).
pub async fn menu(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
    session: Session,
) -> Response {
    if let Err(err) = load_session(&session).await {
        return server_error(&state, "cannot start a session", &err);
    }
    let who = match again::who(&state, &session).await {
        Ok(who) => who,
        Err(err) => return server_error(&state, "cannot read the customer login", &err),
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(err) => return server_error(&state, "no database connection", &err),
    };
    let extras = Extras {
        who,
        requested: again::requested(&query, again::QUERY),
        ..Extras::default()
    };
    menu_page(&state, &mut conn, &session, BakeDayId::new(id), extras).await
}

fn pwyw_hint(state: &AppState, pwyw: &domain::PayWhatYouWant) -> Result<String, i18n::I18nError> {
    let mut args = FluentArgs::new();
    args.set("min", i18n::money(pwyw.min().cents()));
    args.set("max", i18n::money(pwyw.max().cents()));
    args.set("suggested", i18n::money(pwyw.suggested().cents()));
    state.i18n.t("product-pwyw-hint", Some(&args))
}

/// What the customer already chose on a drop's page: where its forms post, and the cart.
pub(crate) struct Ordering<'a> {
    pub action: String,
    pub cart: Option<&'a orders::Cart>,
}

#[derive(Default)]
pub(crate) struct MenuTiles {
    pub products: Option<Vec<components::Product>>,
    key: u64,
}

impl MenuTiles {
    pub fn regrouped(&self, headers: &HeaderMap) -> bool {
        headers
            .get("x-menu-key")
            .is_some_and(|key| key != self.key.to_string().as_str())
    }
}

/// The menu of `drop` as product cards, `None` until it is published. With `ordering`, a
/// product that can be ordered gets its form; without, the cards are only to look at.
/// With `only`, the cards of the other products are left out.
pub(crate) async fn menu_tiles(
    state: &AppState,
    conn: &mut PgConnection,
    drop: &PublicDrop,
    ordering: Option<&Ordering<'_>>,
    only: Option<ProductId>,
) -> Result<MenuTiles, ListError> {
    let Some(menu) = &drop.menu else {
        return Ok(MenuTiles::default());
    };
    let ids = cart::menu_ids(drop)
        .into_iter()
        .filter(|id| only.is_none_or(|only| only == *id));
    let shelf = cart::load_products(conn, ids).await?;
    let mut photos = catalog::showcase::for_products(conn, &cart::menu_ids(drop)).await?;
    let mut recipe_counts = HashMap::new();
    let mut groups = DefaultHasher::new();
    for item in menu {
        let recipe = photos
            .get(&item.product_id)
            .and_then(|style| style.recipe_id);
        (item.product_id, recipe).hash(&mut groups);
        if let Some(recipe) = recipe {
            *recipe_counts.entry(recipe).or_insert(0) += 1;
        }
    }
    let path = drop_path(drop.bake_day_id);
    let clock = state.clock.as_ref();
    let stock = range::availability(conn, drop.bake_day_id, &Orders::new(clock)).await?;
    let orderable = drop.status == PublicStatus::Open;
    let waitlist = matches!(drop.status, PublicStatus::Open | PublicStatus::SoldOut)
        && stock.iter().any(|a| a.remaining == Remaining::Pieces(0))
        && sqlx::query_scalar!("SELECT waitlist_enabled FROM company WHERE id = 1")
            .fetch_one(&mut *conn)
            .await?;
    let mut tiles = Vec::new();
    for product in menu.iter().filter_map(|item| shelf.find(item.product_id)) {
        let remaining = stock
            .iter()
            .find(|a| a.product_id == product.id)
            .and_then(|a| match a.remaining {
                Remaining::Pieces(n) => Some(i64::from(n)),
                Remaining::Unlimited => None,
            });
        let allergens = ApprovedAllergens::from_catalog(product, &shelf.kitchen);
        let order = match ordering {
            Some(ordering) if orderable && allergens.is_some() => {
                let in_cart = ordering
                    .cart
                    .and_then(|c| c.lines().find(|(id, _)| *id == product.id))
                    .map(|(_, line)| line);
                let price = match product.pricing {
                    Pricing::Fixed(_) => None,
                    Pricing::PayWhatYouWant(pwyw) => Some(PriceChoice {
                        value: field_value(
                            in_cart
                                .and_then(|line| line.chosen_price)
                                .unwrap_or(pwyw.suggested()),
                        ),
                        hint: pwyw_hint(state, &pwyw)?,
                    }),
                };
                Some(ProductOrder {
                    action: ordering.action.clone(),
                    product_id: product.id.get(),
                    qty: in_cart.map_or(1, |line| line.qty).to_string(),
                    price,
                    error: String::new(),
                    in_cart: in_cart.map(|line| i64::from(line.qty)),
                    sliced: product
                        .sliceable
                        .then(|| in_cart.is_some_and(|line| line.sliced)),
                })
            }
            _ => None,
        };
        let style = photos.remove(&product.id).unwrap_or_default();
        tiles.push(components::Product {
            details: Some(components::ProductDetails {
                variant: style.recipe_id.is_some_and(|id| recipe_counts[&id] > 1),
                style,
                weight: i64::from(product.unit_weight_g),
                photos: format!("{path}/foto/{}", product.id.get()),
                order_href: format!("{path}#product-{}", product.id.get()),
                waitlist_href: (waitlist && remaining == Some(0) && allergens.is_some())
                    .then(|| format!("{path}/wachtlijst/{}", product.id.get())),
            }),
            id: product.id.get(),
            name: product.name_nl.clone(),
            description: product.description_nl.clone(),
            price_cents: product.pricing.price_incl().cents(),
            pay_what_you_want: matches!(product.pricing, Pricing::PayWhatYouWant(_)),
            allergens,
            sold_out: remaining == Some(0),
            remaining,
            order,
            feedback: None,
        });
    }
    Ok(MenuTiles {
        products: Some(tiles),
        key: groups.finish(),
    })
}

pub(crate) struct MenuCard {
    pub products: Vec<components::Product>,
    pub selected: i64,
}

fn menu_cards(tiles: Vec<components::Product>) -> Vec<MenuCard> {
    let mut groups: Vec<Vec<components::Product>> = Vec::new();
    let mut positions = HashMap::new();
    for tile in tiles {
        let next = groups.len();
        let pos = tile
            .details
            .as_ref()
            .and_then(|d| d.style.recipe_id)
            .map_or(next, |recipe| *positions.entry(recipe).or_insert(next));
        if pos == next {
            groups.push(Vec::new());
        }
        groups[pos].push(tile);
    }
    groups
        .into_iter()
        .map(|products| {
            let selected = products
                .iter()
                .min_by_key(|p| {
                    (
                        p.feedback.is_none(),
                        p.sold_out || p.allergens.is_none(),
                        p.order.as_ref().is_none_or(|o| o.in_cart.is_none()),
                    )
                })
                .expect("a card starts with one product")
                .id;
            MenuCard { products, selected }
        })
        .collect()
}

/// The answer to a change in the cart: its message, and what the customer typed.
pub(crate) struct Answer {
    pub product: ProductId,
    pub message: Message,
    pub qty: String,
    pub price: Option<String>,
    /// The "Gesneden" box as posted.
    pub sliced: bool,
}

impl Answer {
    /// Puts the message next to the button of `tile`. After an error the form shows what
    /// was typed, so it can be corrected.
    pub(crate) fn show_at(self, tile: &mut components::Product) {
        if self.message.kind == "error"
            && let Some(order) = &mut tile.order
        {
            order.qty = self.qty;
            if let (Some(choice), Some(price)) = (&mut order.price, self.price) {
                choice.value = price;
            }
            if let Some(sliced) = &mut order.sliced {
                *sliced = self.sliced;
            }
        }
        tile.feedback = Some(self.message);
    }
}

/// What a drop's page shows besides the drop: an answer to a form post without htmx, and
/// who may see "Bestel hetzelfde".
#[derive(Default)]
pub(crate) struct Extras {
    /// Shows at its product's card, or in the cart when the menu has no card for it.
    pub answer: Option<Answer>,
    /// Shows in the cart.
    pub cart_message: Option<Message>,
    pub who: again::Who,
    /// The earlier order asked for, which counts only if it is the customer's own.
    pub requested: Option<domain::OrderId>,
}

pub(crate) async fn refresh_menu(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
    day: BakeDayId,
    extras: Extras,
) -> Response {
    let mut page = menu_page(state, conn, session, day, extras).await;
    if page.status() == StatusCode::UNPROCESSABLE_ENTITY {
        *page.status_mut() = StatusCode::OK;
    }
    ([("hx-retarget", "body"), ("hx-reswap", "innerHTML")], page).into_response()
}

/// A drop's page.
pub(crate) async fn menu_page(
    state: &AppState,
    conn: &mut PgConnection,
    session: &Session,
    day: BakeDayId,
    extras: Extras,
) -> Response {
    let Extras {
        answer,
        cart_message,
        who,
        requested,
    } = extras;
    let token = match crate::csrf::token(session).await {
        Ok(token) => token,
        Err(err) => return server_error(state, "cannot start a session", &err),
    };
    let drop = match find_drop(conn, state, day).await {
        Ok(Some(drop)) => drop,
        Ok(None) => return pages::error(state, StatusCode::NOT_FOUND),
        Err(err) => return server_error(state, "cannot load the drop", &err),
    };
    let orderable = drop.status == PublicStatus::Open;
    let menu_ids = cart::menu_ids(&drop);
    let session_cart = session_cart(session).await;
    let cart = session_cart.clone().filter(|c| c.bake_day() == day);
    let ordering = Ordering {
        action: format!("{}/mandje", drop_path(day)),
        cart: cart.as_ref(),
    };
    let MenuTiles {
        products: mut tiles,
        key: menu_key,
    } = match menu_tiles(state, conn, &drop, Some(&ordering), None).await {
        Ok(tiles) => tiles,
        Err(err) => return server_error(state, "cannot show the menu", &err),
    };
    let cart_shelf =
        match cart::load_products(conn, cart.iter().flat_map(orders::Cart::products)).await {
            Ok(products) => products,
            Err(err) => return server_error(state, "cannot load products", &err),
        };
    let status = if answer.as_ref().is_some_and(|a| a.message.kind == "error") {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    let others = if orderable {
        Vec::new()
    } else {
        coming(state, conn).await.unwrap_or_else(|error| {
            tracing::error!(%error, "drop page without a link to the next drop");
            Vec::new()
        })
    };
    let again = if orderable && cart.as_ref().is_none_or(|c| c.is_empty()) {
        again::block(state, conn, &drop, &who, requested)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "drop page without Bestel hetzelfde");
                None
            })
    } else {
        None
    };
    // On a drop that is not open the notice already says why a cart action failed.
    let mut message = cart_message;
    if let Some(answer) = answer.filter(|_| orderable) {
        match tiles
            .iter_mut()
            .flatten()
            .find(|tile| tile.id == answer.product.get())
        {
            Some(tile) => answer.show_at(tile),
            None => message = Some(answer.message),
        }
    }
    let basket = orderable || cart.as_ref().is_some_and(|c| !c.is_empty());
    let layout = Layout::new(state)
        .with_csrf_token(token)
        .with_basket_link(super::basket_link(day, session_cart.as_ref(), basket));
    let page = drop_view(state, &drop, false).and_then(|view| {
        Ok(DropPage {
            layout,
            menu_key,
            notice: notice(state, &drop, &view, &others)?,
            drop: view,
            menu: tiles.map(menu_cards),
            again,
            cart: if basket {
                Some(cart::view(
                    state,
                    day,
                    cart.as_ref(),
                    &cart_shelf,
                    &menu_ids,
                    orderable,
                    message,
                )?)
            } else {
                None
            },
        })
    });
    match page {
        Ok(page) => pages::render(state, status, &page),
        Err(err) => server_error(state, "cannot show the drop", &err),
    }
}
