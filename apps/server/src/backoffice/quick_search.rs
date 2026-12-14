//! ⌘K: one search over the back-office lists, grouped by type (ADR 0056). It matches the
//! same fields as each list (ADR 0051) and shows only the lists the staff member may open.
//! Customers are never listed; they keep the exact email lookup (ADR 0031).

use std::collections::BTreeMap;

use askama::Template;
use auth::Permission;
use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use bakedays::days;
use catalog::{charities, products};
use domain::CharityId;
use recipes::{ingredients, recipes as store};
use reports::invoices;
use tower_sessions::Session;

use super::{
    Rejection, Search, Step, bake_days, business, charities as charity_pages, fail, is_htmx,
    layout, products as product_pages, recipes as recipe_pages, t, t_count, t_with,
};
use crate::pages::{self, Layout};
use crate::staff::Staff;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new().route(PATH, get(search).post(private_search))
}

const PATH: &str = "/staff/zoeken";
/// Hits shown per group; the list itself shows the rest.
const PER_GROUP: usize = 8;

pub struct Hit {
    pub title: String,
    pub detail: String,
    pub href: String,
}

pub struct Group {
    pub title: String,
    pub hits: Vec<Hit>,
}

/// templates/staff/quick_search_results.html
pub struct Results {
    pub q: String,
    pub groups: Vec<Group>,
    /// "Niets gevonden voor «q»".
    pub none: String,
    /// For the live region; empty without a term.
    pub found: String,
}

#[derive(Template)]
#[template(path = "staff/quick_search.html")]
struct SearchPage<'a> {
    layout: Layout<'a>,
    results: Results,
}

#[derive(Template)]
#[template(path = "staff/quick_search_results.html")]
struct ResultsFragment {
    results: Results,
}

fn group(state: &AppState, title: &str, hits: impl Iterator<Item = Hit>) -> Option<Group> {
    let hits: Vec<Hit> = hits.take(PER_GROUP).collect();
    (!hits.is_empty()).then(|| Group {
        title: t(state, title),
        hits,
    })
}

async fn find(state: &AppState, staff: &Staff, search: &Search, private: bool) -> Step<Vec<Group>> {
    let can = |permission| staff.0.role.can(permission);
    let err = |e: &dyn std::fmt::Display| Rejection::from(fail(state, &e));
    let mut conn = state.pool.acquire().await.map_err(|e| err(&e))?;
    let mut groups = Vec::new();
    let term = search.q.trim();
    if can(Permission::ViewOrders) && term.len() <= orders::MAX_EMAIL_LEN {
        let hits = orders::manage::lookup(&mut conn, term, private && can(Permission::EditOrders))
            .await
            .map_err(|e| err(&e))?;
        groups.extend(group(
            state,
            "staff-nav-orders",
            hits.into_iter().map(|(id, number)| Hit {
                href: super::orders::order_path(id),
                title: number.to_string(),
                detail: String::new(),
            }),
        ));
    }
    if can(Permission::ManageBakeDays) {
        let from = state.clock.now_in_bakery().date();
        let to = from.saturating_add(jiff::Span::new().days(bake_days::DAYS_AHEAD));
        let list = days::list_between(&mut conn, from, to)
            .await
            .map_err(|e| err(&e))?;
        let charity_names: BTreeMap<CharityId, String> = charities::list_all(&mut conn)
            .await
            .map_err(|e| err(&e))?
            .into_iter()
            .map(|c| (c.id, c.name))
            .collect();
        groups.extend(group(
            state,
            "quick-search-drops",
            list.iter().filter_map(|day| {
                let date = state.staff_i18n.long_date(day.date);
                let compact = state.staff_i18n.compact_date(day.date);
                let numeric = i18n::numeric_date(day.date);
                let iso = day.date.to_string();
                let charity = day
                    .charity_id
                    .and_then(|id| charity_names.get(&id).cloned())
                    .unwrap_or_default();
                search
                    .matches(&[&date, &compact, &numeric, &iso, &charity])
                    .then(|| Hit {
                        title: date,
                        detail: charity,
                        href: bake_days::day_path(day.id),
                    })
            }),
        ));
    }
    if can(Permission::EditAllergens) {
        let all = products::list_all(&mut conn).await.map_err(|e| err(&e))?;
        groups.extend(group(
            state,
            "quick-search-products",
            all.into_iter()
                .filter(|p| search.matches(&[&p.name_nl]))
                .map(|p| Hit {
                    href: product_pages::product_path(p.id),
                    title: p.name_nl,
                    detail: String::new(),
                }),
        ));
        let all = ingredients::list(&mut conn).await.map_err(|e| err(&e))?;
        groups.extend(group(
            state,
            "quick-search-ingredients",
            all.into_iter()
                .filter(|i| search.matches(&[&i.name, &i.supplier_name]))
                .map(|i| Hit {
                    href: format!("/staff/ingredients/{}", i.id.get()),
                    title: i.name,
                    detail: i.supplier_name,
                }),
        ));
    }
    if can(Permission::Production) {
        let all = store::list(&mut conn).await.map_err(|e| err(&e))?;
        groups.extend(group(
            state,
            "quick-search-recipes",
            all.into_iter()
                .filter(|s| search.matches(&[&s.recipe.name, &s.products.join(" ")]))
                .map(|s| Hit {
                    href: recipe_pages::recipe_path(s.recipe.id),
                    title: s.recipe.name,
                    detail: s.products.join(", "),
                }),
        ));
    }
    if can(Permission::ManageCharities) {
        let all = charities::list_all(&mut conn).await.map_err(|e| err(&e))?;
        groups.extend(group(
            state,
            "quick-search-charities",
            all.into_iter()
                .filter(|c| search.matches(&[&c.name, &c.url]))
                .map(|c| Hit {
                    href: charity_pages::charity_path(c.id),
                    title: c.name,
                    detail: String::new(),
                }),
        ));
    }
    if can(Permission::EditOrders) {
        let invoicing = can(Permission::Invoicing);
        let all = invoices::list_accounts(&mut conn)
            .await
            .map_err(|e| err(&e))?;
        groups.extend(group(
            state,
            "quick-search-business",
            all.into_iter()
                .filter(|a| invoicing || a.on_account_allowed)
                .filter(|a| search.matches(&[&a.company_name, &a.kvk]))
                .map(|a| {
                    let page = business::account_path(a.id);
                    Hit {
                        // Without Invoicing only the order form opens, as in the list.
                        href: if invoicing {
                            page
                        } else {
                            format!("{page}/order")
                        },
                        title: a.company_name,
                        detail: a.kvk,
                    }
                }),
        ));
    }
    Ok(groups)
}

/// `/staff/zoeken?q=`: for htmx only the results, else the page with its own search field.
pub async fn search(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Query(search): Query<Search>,
) -> Response {
    render(state, staff, session, headers, search, false).await
}

async fn private_search(
    State(state): State<AppState>,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    Form(search): Form<Search>,
) -> Response {
    render(state, staff, session, headers, search, true).await
}

async fn render(
    state: AppState,
    staff: Staff,
    session: Session,
    headers: HeaderMap,
    search: Search,
    private: bool,
) -> Response {
    let run = async {
        let q = search
            .q
            .trim()
            .chars()
            .take(orders::MAX_EMAIL_LEN)
            .collect::<String>();
        let groups = if q.is_empty() {
            Vec::new()
        } else {
            find(&state, &staff, &search, private).await?
        };
        let hits: usize = groups.iter().map(|g| g.hits.len()).sum();
        let results = Results {
            none: t_with(&state, "search-none", &[("q", q.clone())]),
            found: if q.is_empty() {
                String::new()
            } else {
                t_count(
                    &state,
                    "search-count",
                    u32::try_from(hits).unwrap_or(u32::MAX),
                )
            },
            q,
            groups,
        };
        let layout = layout(&state, &session).await?;
        Ok(if is_htmx(&headers) {
            pages::render(&state, StatusCode::OK, &ResultsFragment { results })
        } else {
            pages::render(&state, StatusCode::OK, &SearchPage { layout, results })
        })
    };
    run.await.unwrap_or_else(Rejection::into_response)
}
