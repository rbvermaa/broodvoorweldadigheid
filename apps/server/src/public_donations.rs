//! The public donation page (F11d, ADR 0040): totals per drop and per charity, switched
//! on by the owner in the company settings.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use askama::Template;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use db::PgPool;
use domain::{BakeDayId, CharityId, Money};
use reports::public::{self, Amount, MIN_ORDERS};
use tokio::time::Instant;

use crate::components::{BarChart, Cell, CharityCard, Table};
use crate::pages::{self, Layout};
use crate::state::AppState;

pub const PATH: &str = "/giften";

/// How long a server trusts its copy of the switch for the footer link.
pub const FRESH: Duration = Duration::from_secs(30);

/// Browsers may keep the page this long. `private`: the header differs for signed-in
/// customers, so no shared cache may keep it.
const CACHE: &str = "private, max-age=60";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(PATH, get(page))
        .route("/giften/{id}", get(result))
}

/// The owner's switch for the page, cached for [`FRESH`].
#[derive(Default)]
pub struct Switch {
    cached: Mutex<Option<(Instant, bool)>>,
}

impl Switch {
    /// # Errors
    /// When the database cannot be read.
    pub async fn is_on(&self, pool: &PgPool) -> Result<bool, catalog::Error> {
        let cached = *self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, on)) = cached
            && at.elapsed() < FRESH
        {
            return Ok(on);
        }
        let mut conn = pool.acquire().await?;
        let on = catalog::company::public_donations(&mut conn).await?;
        self.remember(on);
        Ok(on)
    }

    /// After the owner changed it on this server.
    pub fn remember(&self, on: bool) {
        *self.cached.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), on));
    }
}

#[derive(Template)]
#[template(path = "donations.html")]
struct Page<'a> {
    layout: Layout<'a>,
    total: Option<String>,
    /// How many Bread Drops the total covers.
    drop_count: i64,
    chart: Option<BarChart>,
    charities: Vec<CharityCard>,
    drops: Table,
    min_orders: i64,
}

fn server_error(state: &AppState, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "public donation page");
    pages::error(state, StatusCode::INTERNAL_SERVER_ERROR)
}

fn money(amount: Money) -> String {
    i18n::money(amount.cents())
}

fn text(state: &AppState, id: &str) -> String {
    state.i18n.t(id, None).unwrap_or_else(|error| {
        tracing::error!(%error, "missing text");
        id.to_owned()
    })
}

async fn page(State(state): State<AppState>) -> Response {
    show(state, None).await
}

async fn result(State(state): State<AppState>, Path(id): Path<i64>) -> Response {
    show(state, Some(BakeDayId::new(id))).await
}

pub(crate) fn path(day: BakeDayId) -> String {
    format!("{PATH}/{}", day.get())
}

async fn show(state: AppState, day: Option<BakeDayId>) -> Response {
    let Ok(mut conn) = state.pool.acquire().await else {
        return pages::error(&state, StatusCode::INTERNAL_SERVER_ERROR);
    };
    match catalog::company::public_donations(&mut conn).await {
        Ok(true) => {}
        Ok(false) => return pages::error(&state, StatusCode::NOT_FOUND),
        Err(error) => return server_error(&state, &error),
    }
    let known: BTreeMap<CharityId, (String, String)> =
        match catalog::charities::list_all(&mut conn).await {
            Ok(list) => list
                .into_iter()
                .map(|c| (c.id, (c.name, c.description)))
                .collect(),
            Err(error) => return server_error(&state, &error),
        };
    let totals = match public::donations(&mut conn).await {
        Ok(totals) => totals,
        Err(error) => return server_error(&state, &error),
    };
    let name = |id: CharityId| known.get(&id).map(|c| c.0.clone()).unwrap_or_default();
    let description = |id: CharityId| known.get(&id).map(|c| c.1.clone()).unwrap_or_default();
    let hidden = text(&state, "giften-hidden");
    let shown = |amount: Amount| match amount {
        Amount::Shown(m) => money(m),
        Amount::Hidden => hidden.clone(),
    };
    if let Some(day) = day {
        let Some(drop) = totals
            .drops
            .iter()
            .find(|d| d.bake_day_id == day && d.published)
        else {
            return pages::error(&state, StatusCode::NOT_FOUND);
        };
        let photo = match photo(&state, &mut conn, day).await {
            Ok(photo) => photo,
            Err(error) => return server_error(&state, &error),
        };
        let next = match crate::shop::coming(&state, &mut conn).await {
            Ok(coming) => coming
                .into_iter()
                .find(|d| {
                    matches!(
                        d.status,
                        bakedays::PublicStatus::Open
                            | bakedays::PublicStatus::Planned
                            | bakedays::PublicStatus::MenuAnnounced
                    )
                })
                .map(|d| {
                    (
                        crate::shop::drop_path(d.bake_day_id),
                        state.i18n.long_date(d.date),
                    )
                }),
            Err(error) => return server_error(&state, &error),
        };
        let recipients = drop
            .recipients
            .iter()
            .map(|r| CharityCard {
                name: r
                    .charity
                    .map_or_else(|| text(&state, "giften-unassigned"), name),
                description: r.charity.map_or_else(String::new, description),
                amount: shown(r.amount),
            })
            .collect();
        return crate::account::no_store(pages::render(
            &state,
            StatusCode::OK,
            &ResultPage {
                layout: Layout::new(&state),
                date: state.i18n.long_date(drop.date),
                raised: match drop.amount {
                    Amount::Shown(m) => Some(money(m)),
                    Amount::Hidden => None,
                },
                sent: match drop.transferred {
                    Amount::Shown(Money::ZERO) => text(&state, "giften-pending"),
                    other => shown(other),
                },
                breads: drop.breads,
                recipients,
                photo,
                next,
                min_orders: i64::try_from(MIN_ORDERS).unwrap_or(i64::MAX),
            },
        ));
    }
    drop(conn);

    let mut charities: Vec<(String, Amount, String)> = totals
        .charities
        .iter()
        .map(|c| (name(c.charity), c.amount, description(c.charity)))
        .collect();
    charities.sort_by(|a, b| a.0.cmp(&b.0));
    let bars: Vec<(String, i64, String)> = charities
        .iter()
        .filter_map(|(label, amount, _)| match amount {
            Amount::Shown(m) => Some((label.clone(), m.cents(), money(*m))),
            Amount::Hidden => None,
        })
        .collect();
    let chart = (!bars.is_empty())
        .then(|| BarChart::new("giften-per-doel", text(&state, "giften-chart"), bars));
    let mut cards: Vec<CharityCard> = charities
        .into_iter()
        .map(|(name, amount, description)| CharityCard {
            name,
            description,
            amount: shown(amount),
        })
        .collect();
    if let Some(amount) = totals.unassigned {
        cards.push(CharityCard {
            name: text(&state, "giften-unassigned"),
            description: String::new(),
            amount: shown(amount),
        });
    }
    let drop_rows = totals
        .drops
        .iter()
        .map(|d| {
            vec![
                if d.published {
                    Cell::link(state.i18n.long_date(d.date), path(d.bake_day_id))
                } else {
                    Cell::text(state.i18n.long_date(d.date))
                },
                Cell::text(name(d.charity)),
                Cell::number(shown(d.amount)),
            ]
        })
        .collect();

    let page = Page {
        layout: Layout::new(&state),
        total: match totals.total {
            Amount::Shown(m) if !totals.drops.is_empty() => Some(money(m)),
            _ => None,
        },
        drop_count: i64::try_from(totals.drops.len()).unwrap_or(i64::MAX),
        chart,
        charities: cards,
        drops: Table {
            id: "giften-drops".to_owned(),
            caption: text(&state, "giften-drops-title"),
            head: vec![
                Cell::text(text(&state, "giften-col-drop")),
                Cell::text(text(&state, "giften-col-charity")),
                Cell::number(text(&state, "giften-col-amount")),
            ],
            rows: drop_rows,
        },
        min_orders: i64::try_from(MIN_ORDERS).unwrap_or(i64::MAX),
    };
    let mut response = pages::render(&state, StatusCode::OK, &page);
    if response.status() == StatusCode::OK {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, axum::http::HeaderValue::from_static(CACHE));
    }
    response.into_response()
}

#[derive(Template)]
#[template(path = "drop_result.html")]
struct ResultPage<'a> {
    layout: Layout<'a>,
    date: String,
    raised: Option<String>,
    sent: String,
    breads: Option<i64>,
    recipients: Vec<CharityCard>,
    photo: Option<(String, String, i64)>,
    next: Option<(String, String)>,
    min_orders: i64,
}

async fn photo(
    state: &AppState,
    conn: &mut sqlx::PgConnection,
    day: BakeDayId,
) -> Result<Option<(String, String, i64)>, bakedays::Error> {
    let Some(menu) = crate::shop::find_drop(conn, state, day)
        .await?
        .and_then(|d| d.menu)
    else {
        return Ok(None);
    };
    let products = menu.iter().map(|p| p.product_id).collect::<Vec<_>>();
    let photos = catalog::showcase::for_products(conn, &products).await?;
    Ok(menu.into_iter().find_map(|p| {
        let available = photos.get(&p.product_id)?;
        let (kind, revision) = available
            .loaf
            .map(|v| ("loaf", v))
            .or_else(|| available.crumb.map(|v| ("crumb", v)))?;
        Some((
            format!("/drops/{}/foto/{}/{kind}", day.get(), p.product_id.get()),
            p.name,
            revision,
        ))
    }))
}

pub(crate) fn share(
    state: &AppState,
    drop: &public::PublicDrop,
) -> Result<Option<(String, String)>, i18n::I18nError> {
    let (true, Amount::Shown(raised)) = (drop.published, drop.amount) else {
        return Ok(None);
    };
    let mut args = i18n::FluentArgs::new();
    args.set("date", state.i18n.long_date(drop.date));
    args.set("raised", money(raised));
    args.set(
        "url",
        format!(
            "{}{}",
            state.config.public_url.trim_end_matches('/'),
            path(drop.bake_day_id)
        ),
    );
    let sent = match drop.transferred {
        Amount::Shown(m) if m > Money::ZERO => {
            args.set("amount", money(m));
            state.i18n.t("giften-share-sent", Some(&args))?
        }
        _ => String::new(),
    };
    args.set("sent", sent);
    Ok(Some((
        state.i18n.t("giften-newsletter", Some(&args))?,
        state.i18n.t("giften-instagram", Some(&args))?,
    )))
}
