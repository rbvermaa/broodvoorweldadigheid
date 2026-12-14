//! The compact drop list on /drops and the home page, and the drop page's facts (F1, F1a,
//! F4c).
#![forbid(unsafe_code)]

use db::audit::Actor;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use bakedays::{NewBakeDay, PickupLocationInput, PickupSlotInput, Schedule, days, pickup};
use domain::{BakeDayId, CharityId, PickupLocationId};
use i18n::{FluentArgs, Translator};
use jiff::Timestamp;
use server::AppState;
use server::config::Config;
use sqlx::{PgConnection, PgPool};
use testkit::FakeClock;
use tower::ServiceExt;

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn dutch(id: &str) -> String {
    Translator::dutch().unwrap().t(id, None).unwrap()
}

fn dutch_with(id: &str, args: &[(&str, &str)]) -> String {
    let mut fluent = FluentArgs::new();
    for (key, value) in args {
        fluent.set(*key, (*value).to_owned());
    }
    Translator::dutch().unwrap().t(id, Some(&fluent)).unwrap()
}

struct Shop {
    app: Router,
    clock: Arc<FakeClock>,
    pool: PgPool,
}

/// Wednesday 28 October 2026.
fn shop(pool: PgPool) -> Shop {
    let config = Config::from_lookup(|key| {
        (key == "DATABASE_URL").then(|| "postgres://unused/db".to_string())
    })
    .unwrap();
    let clock = Arc::new(FakeClock::new(ts("2026-10-28T12:00:00Z")));
    let state =
        AppState::new(pool.clone(), Translator::dutch().unwrap(), config).with_clock(clock.clone());
    Shop {
        app: server::router(state),
        clock,
        pool,
    }
}

async fn get(shop: &Shop, path: &str) -> String {
    let mut request = Request::get(path).body(Body::empty()).unwrap();
    request.extensions_mut().insert(ConnectInfo(
        "192.0.2.10:5000".parse::<SocketAddr>().unwrap(),
    ));
    let response = shop.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

/// A drop on `date` at De Proef (Saturdays 11:00–12:00, deadline Thursday 20:00).
async fn drop_on(conn: &mut PgConnection, date: &str, charity: Option<CharityId>) -> BakeDayId {
    days::create(
        conn,
        &NewBakeDay {
            date: date.parse().unwrap(),
            location_id: PickupLocationId::new(1),
            online_ordering: true,
            charity_id: charity,
        },
    )
    .await
    .unwrap()
    .id
}

async fn opens_at(conn: &mut PgConnection, day: BakeDayId, at: &str) {
    let current = days::get(conn, day).await.unwrap();
    days::update_schedule(
        conn,
        day,
        &Schedule {
            online_ordering: true,
            menu_publish_at: None,
            opens_at: Some(ts(at)),
            cutoff_at: current.cutoff_at,
        },
    )
    .await
    .unwrap();
}

/// Opens the drop with a bread on its range, as a Bread Drop opens only with something
/// to order.
async fn open(conn: &mut PgConnection, clock: &FakeClock, day: BakeDayId) {
    opens_at(conn, day, "2026-10-01T00:00:00Z").await;
    let bread: i64 = sqlx::query_scalar(
        "WITH baker AS (INSERT INTO staff_user (oidc_sub, name, role) VALUES ('test-baker', 'Testbakker', 'baker')
            ON CONFLICT (oidc_sub) DO UPDATE SET name = EXCLUDED.name RETURNING id),
         kitchen AS (UPDATE company SET may_contain_approved_by = (SELECT id FROM baker),
            address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678',
            may_contain_approved_at = '2026-10-01T10:00:00Z')
         INSERT INTO product (name_nl, price_incl_cents, vat_rate, unit_weight_g, dough_g_per_piece,
            allergens_approved_by, allergens_approved_at)
         VALUES ('Desem', 450, 9, 800, 900, (SELECT id FROM baker), '2026-10-01T10:00:00Z')
         RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    bakedays::range::set_product(
        conn,
        day,
        &bakedays::BakeDayProduct {
            product_id: domain::ProductId::new(bread),
            max_qty: Some(10),
        },
    )
    .await
    .unwrap();
    days::open(conn, clock, day, Actor::System("test"))
        .await
        .unwrap();
}

async fn charity(conn: &mut PgConnection, name: &str) -> CharityId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO charity (name, description, url)
         VALUES ($1, 'Helpt mensen in de buurt', 'https://example.org/doel') RETURNING id",
    )
    .bind(name)
    .fetch_one(conn)
    .await
    .unwrap();
    CharityId::new(id)
}

/// The markup of the compact list, or "" when the page has none.
fn rows(html: &str) -> &str {
    html.find("<ul class=\"drop-rows\"").map_or("", |start| {
        let end = html[start..].find("</ul>").unwrap() + start;
        &html[start..end]
    })
}

/// The card of the featured open drop on the home page, up to its button, or "".
fn featured(html: &str) -> &str {
    html.find("<div class=\"card drop-feature\">")
        .map_or("", |start| {
            let end = html[start..].find("</a></p>").unwrap() + start;
            &html[start..end + "</a>".len()]
        })
}

fn link(day: BakeDayId) -> String {
    format!("href=\"/drops/{}\"", day.get())
}

/// The row in `list` that links to `day`.
fn row_of(list: &str, day: BakeDayId) -> &str {
    let at = list.find(&link(day)).unwrap();
    let start = list[..at].rfind("<li").unwrap();
    let end = list[at..].find("</li>").unwrap() + at;
    &list[start..end]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_calendar_lists_one_short_row_per_drop(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let voedselbank = charity(&mut conn, "Voedselbank Westerveld").await;
    let open_day = drop_on(&mut conn, "2026-10-31", Some(voedselbank)).await;
    open(&mut conn, &shop.clock, open_day).await;
    let planned = drop_on(&mut conn, "2026-11-07", None).await;
    opens_at(&mut conn, planned, "2026-11-02T08:00:00Z").await;
    let cancelled = drop_on(&mut conn, "2026-11-14", None).await;
    days::cancel(
        &mut conn,
        shop.clock.as_ref(),
        cancelled,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .unwrap();
    let two_places = drop_on(&mut conn, "2026-11-21", None).await;
    let dorpshuis = pickup::create_location(
        &mut conn,
        &PickupLocationInput {
            name: "Dorpshuis".to_string(),
            address: "Dorpsstraat 1, 8384 EA Wilhelminaoord".to_string(),
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    days::add_slot(
        &mut conn,
        two_places,
        dorpshuis.id,
        &PickupSlotInput {
            starts_at: ts("2026-11-22T09:00:00Z"),
            ends_at: ts("2026-11-22T09:30:00Z"),
            max_orders: None,
        },
    )
    .await
    .unwrap();
    opens_at(&mut conn, two_places, "2026-10-27T08:00:00Z").await;
    let next_year = drop_on(&mut conn, "2027-01-09", None).await;
    let closed = drop_on(&mut conn, "2026-11-28", None).await;
    open(&mut conn, &shop.clock, closed).await;
    days::close(
        &mut conn,
        shop.clock.as_ref(),
        closed,
        Actor::System("test"),
    )
    .await
    .unwrap();

    let html = get(&shop, "/drops").await;
    let list = rows(&html);
    assert!(!list.is_empty(), "{html}");
    for day in [open_day, planned, cancelled, two_places, next_year] {
        assert!(list.contains(&link(day)), "{list}");
    }
    assert!(
        list.contains(&format!(
            "<a class=\"drop-row-link\" {}>\n<span class=\"drop-row-date\"><span class=\"visually-hidden\">{}</span> <time datetime=\"2026-10-31\">za 31 okt</time></span>",
            link(open_day),
            dutch("drop-label-pickup")
        )),
        "{list}"
    );
    assert_eq!(list.matches("<a ").count(), 6, "{list}");
    assert!(list.contains(">za 9 jan 2027</time>"), "{list}");
    assert!(!list.contains("za 31 okt 2026"), "{list}");

    assert!(!html.contains("Normale verkoop"), "{html}");
    assert!(!list.contains("Gepland"), "{list}");

    let head = part(
        list,
        "<li class=\"drop-rows-head\" aria-hidden=\"true\">",
        "</li>",
    );
    for id in [
        "drop-label-pickup",
        "drop-label-deadline",
        "drop-label-charity",
    ] {
        assert!(head.contains(&format!(">{}</span>", dutch(id))), "{head}");
    }
    assert_eq!(
        list.matches("class=\"drop-rows-head\"").count(),
        1,
        "{list}"
    );
    assert_eq!(list.matches("<li class=\"drop-row\">").count(), 6, "{list}");
    assert_eq!(
        list.matches(&format!(
            "<span class=\"visually-hidden\">{}</span> <time datetime=",
            dutch("drop-label-pickup")
        ))
        .count(),
        6,
        "{list}"
    );

    for gone in [
        "11:00–12:00",
        "De Proef",
        "Majoor van Swietenlaan",
        "Dorpshuis",
        "ander moment",
    ] {
        assert!(!list.contains(gone), "{gone} in {list}");
    }

    let until = format!(
        "<span class=\"drop-row-label\">{}</span>",
        dutch("drop-label-order-until")
    );
    let row = row_of(list, open_day);
    assert!(
        row.contains(&format!(
            "{until} <time datetime=\"2026-10-29T20:00+01:00\">do 29 okt 20:00</time></span>"
        )),
        "{row}"
    );
    assert!(
        row.contains(&format!(
            "<span class=\"drop-row-label\">{}</span> Voedselbank Westerveld</span>",
            dutch("drop-label-charity")
        )),
        "{row}"
    );
    assert_eq!(list.matches("Voedselbank Westerveld").count(), 1, "{list}");
    assert!(!list.contains("voor Voedselbank"), "{list}");
    assert_eq!(
        list.matches("class=\"drop-row-charity\"").count(),
        1,
        "{list}"
    );

    let deadline = format!(
        "<span class=\"drop-row-label\">{}</span>",
        dutch("drop-label-deadline")
    );
    let opens = dutch_with("drop-opens-from", &[("when", "ma 2 nov 09:00")]);
    let row = row_of(list, planned);
    assert!(
        row.contains(&format!(
            "{deadline} <time datetime=\"2026-11-05T20:00+01:00\">do 5 nov 20:00</time> <span class=\"drop-row-more\">{opens}</span></span>"
        )),
        "{row}"
    );
    assert_eq!(list.matches("drop-row-more").count(), 1, "{list}");

    assert_eq!(list.matches("drop-row-status").count(), 3, "{list}");
    assert!(
        row_of(list, closed).contains(&dutch("drop-status-closed")),
        "{list}"
    );
    for day in [cancelled, closed] {
        assert!(!row_of(list, day).contains("drop-row-order"), "{list}");
    }
    for (day, when) in [
        (next_year, "do 7 jan 2027 20:00"),
        (two_places, "do 19 nov 20:00"),
    ] {
        let row = row_of(list, day);
        assert!(row.contains(&format!(">{when}</time></span>")), "{row}");
        assert!(!row.contains("drop-row-status"), "{row}");
    }
    assert!(list.contains(&dutch("drop-status-open")), "{list}");
    assert!(list.contains(&dutch("drop-status-cancelled")), "{list}");
    assert!(html.contains(&dutch("drops-ical")), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_drop_page_shows_its_facts_as_a_short_list(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let voedselbank = charity(&mut conn, "Voedselbank Westerveld").await;
    let charity_day = drop_on(&mut conn, "2026-10-31", Some(voedselbank)).await;
    open(&mut conn, &shop.clock, charity_day).await;
    let normal = drop_on(&mut conn, "2026-11-07", None).await;
    let dorpshuis = pickup::create_location(
        &mut conn,
        &PickupLocationInput {
            name: "Dorpshuis".to_string(),
            address: "Dorpsstraat 1, 8384 EA Wilhelminaoord".to_string(),
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    days::add_slot(
        &mut conn,
        normal,
        dorpshuis.id,
        &PickupSlotInput {
            starts_at: ts("2026-11-08T09:00:00Z"),
            ends_at: ts("2026-11-08T09:30:00Z"),
            max_orders: None,
        },
    )
    .await
    .unwrap();

    let html = get(&shop, &format!("/drops/{}", charity_day.get())).await;
    assert!(html.contains("<dl class=\"drop-facts\""), "{html}");
    assert!(html.contains(&dutch("drop-label-pickup")), "{html}");
    assert!(html.contains(">za 31 okt 11:00–12:00</time>"), "{html}");
    assert!(html.contains("De Proef"), "{html}");
    assert!(
        html.contains("Majoor van Swietenlaan 15, 8382 CE Frederiksoord"),
        "{html}"
    );
    assert!(html.contains(&dutch("drop-label-order-until")), "{html}");
    assert!(html.contains(">do 29 okt 20:00</time>"), "{html}");
    assert!(html.contains(&dutch("drop-label-charity")), "{html}");
    assert!(html.contains("Voedselbank Westerveld"), "{html}");
    assert!(html.contains("Helpt mensen in de buurt"), "{html}");
    assert!(html.contains(&dutch("drop-status-open")), "{html}");
    assert!(!html.contains("Normale verkoop"), "{html}");

    let html = get(&shop, &format!("/drops/{}", normal.get())).await;
    assert!(!html.contains(&dutch("drop-label-charity")), "{html}");
    assert!(!html.contains("Normale verkoop"), "{html}");
    assert!(!html.contains("class=\"drop-status"), "{html}");
    assert!(html.contains(">za 7 nov 11:00–12:00</time>"), "{html}");
    assert!(html.contains(">zo 8 nov 10:00–10:30</time>"), "{html}");
    assert!(html.contains("Dorpshuis"), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_home_page_features_the_open_drop_and_lists_the_rest(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let voedselbank = charity(&mut conn, "Voedselbank Westerveld").await;
    let open_day = drop_on(&mut conn, "2026-10-31", Some(voedselbank)).await;
    open(&mut conn, &shop.clock, open_day).await;
    let planned = drop_on(&mut conn, "2026-11-07", None).await;

    let html = get(&shop, "/").await;
    let feature = featured(&html);
    assert!(feature.contains(&link(open_day)), "{html}");
    assert!(
        feature.contains(&format!(
            "<a class=\"button button-primary\" {}>{}</a>",
            link(open_day),
            dutch("drop-order-button")
        )),
        "{feature}"
    );
    assert!(
        feature.contains(&dutch("drop-label-order-until")),
        "{feature}"
    );
    assert!(feature.contains("Voedselbank Westerveld"), "{feature}");
    assert!(
        feature.contains(
            "<time datetime=\"2026-10-31T11:00+01:00\">za 31 okt 11:00–12:00</time> De Proef"
        ),
        "{feature}"
    );
    let list = rows(&html);
    assert!(list.contains(&link(planned)), "{html}");
    assert!(!list.contains(&link(open_day)), "{list}");
    // The feature and the order button under its menu.
    assert_eq!(html.matches(&link(open_day)).count(), 2, "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_an_open_drop_the_home_page_only_lists(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let first = drop_on(&mut conn, "2026-10-31", None).await;
    let second = drop_on(&mut conn, "2026-11-07", None).await;

    let html = get(&shop, "/").await;
    assert_eq!(featured(&html), "", "{html}");
    assert!(!steps(&html).contains("<time"), "{html}");
    let list = rows(&html);
    assert!(list.contains(&link(first)), "{html}");
    assert!(list.contains(&link(second)), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn with_two_open_drops_the_home_page_features_the_earliest(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let later = drop_on(&mut conn, "2026-11-07", None).await;
    open(&mut conn, &shop.clock, later).await;
    let earliest = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, earliest).await;

    let html = get(&shop, "/").await;
    let feature = featured(&html);
    assert!(feature.contains(&link(earliest)), "{html}");
    assert!(!feature.contains(&link(later)), "{feature}");
    let list = rows(&html);
    assert!(list.contains(&link(later)), "{html}");
    assert!(!list.contains(&link(earliest)), "{list}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_drops_the_home_page_shows_neither(pool: PgPool) {
    let shop = shop(pool);
    let html = get(&shop, "/").await;
    assert_eq!(featured(&html), "", "{html}");
    assert_eq!(rows(&html), "", "{html}");
    assert!(!html.contains("data-tone=\"peach\""), "{html}");
    assert!(html.contains("data-tone=\"sky\""), "{html}");
}

/// The part of `html` from `start` up to the next `end`.
fn part<'a>(html: &'a str, start: &str, end: &str) -> &'a str {
    let from = html
        .find(start)
        .unwrap_or_else(|| panic!("{start} missing:\n{html}"));
    let to = html[from..].find(end).expect(end) + from;
    &html[from..to]
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_home_page_has_the_menu_a_hero_and_a_panel_per_section(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let open_day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, open_day).await;
    drop_on(&mut conn, "2026-11-07", None).await;

    let html = get(&shop, "/").await;
    let header = part(&html, "<header class=\"site-header\">", "</header>");
    assert!(
        header.contains("<a class=\"site-brand\" href=\"/\">"),
        "{header}"
    );
    assert!(header.contains("<nav class=\"site-nav\""), "{header}");
    assert!(header.contains("<a href=\"/drops\">"), "{header}");
    assert!(!header.contains("site-nav-basket"), "{header}");
    assert!(
        html.contains("<main id=\"inhoud\" class=\"site-main site-main-bands\">"),
        "{html}"
    );

    let hero = part(&html, "<div class=\"hero\">", "<section");
    assert!(
        hero.contains(&format!(
            "<h1 class=\"hero-title\">{}</h1>",
            dutch("home-hero-title")
        )),
        "{hero}"
    );
    assert!(hero.contains(&dutch("home-intro")), "{hero}");
    assert!(
        hero.contains(&format!(
            "<a class=\"button button-primary\" href=\"/drops/{}#menu\">{}</a>",
            open_day.get(),
            dutch("drop-order-button")
        )),
        "{hero}"
    );
    assert!(hero.contains(&format!(
        "<a href=\"/drops\">{}</a>",
        dutch("home-hero-cta")
    )));
    assert!(
        hero.contains(&format!(
            "<a href=\"#zo-werkt-het\">{}</a>",
            dutch("home-steps-eyebrow")
        )),
        "{hero}"
    );
    assert_eq!(html.matches("logo-disc-hero").count(), 1, "{html}");
    assert_eq!(html.matches("<h1").count(), 1, "{html}");

    let next = part(
        &html,
        "<section class=\"panel\" data-tone=\"peach\" aria-labelledby=\"home-drop-titel\">",
        "</section>",
    );
    assert!(next.contains("<div class=\"wrap\">"), "{next}");
    assert!(
        next.contains(&format!(
            "<p class=\"eyebrow\">{}</p>",
            dutch("home-next-drop")
        )),
        "{next}"
    );
    assert!(
        next.contains("<h2 id=\"home-drop-titel\">zaterdag 31 oktober 2026</h2>"),
        "{next}"
    );
    assert!(next.contains("<div class=\"card drop-feature\">"), "{next}");
    assert!(next.contains("<ul class=\"drop-rows\""), "{next}");
    assert!(
        next.contains(&format!(
            "<h3 id=\"home-drops-titel\">{}</h3>",
            dutch("home-drops-title")
        )),
        "{next}"
    );

    let steps = part(
        &html,
        "<section class=\"panel\" data-tone=\"sky\" aria-labelledby=\"zo-werkt-het\">",
        "</section>",
    );
    assert!(
        steps.contains("<ol class=\"steps\" role=\"list\">"),
        "{steps}"
    );
    assert_eq!(
        steps.matches("<li class=\"card step\">").count(),
        3,
        "{steps}"
    );
    for n in ["1", "2", "3"] {
        assert!(
            steps.contains(&format!(
                "<h3 class=\"step-title\">{}</h3>",
                dutch(&format!("home-step-{n}-title"))
            )),
            "{steps}"
        );
    }
    assert_eq!(
        steps.matches("<p class=\"step-text\">").count(),
        4,
        "{steps}"
    );
    assert!(
        steps.contains(&format!(
            "<p class=\"step-text\">{}</p>\n<p class=\"step-text\"><time datetime=\"2026-10-31T11:00+01:00\">za 31 okt 11:00–12:00</time></p>",
            dutch("home-step-3-text")
        )),
        "{steps}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_an_open_drop_the_home_panel_is_titled_for_the_list(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    drop_on(&mut conn, "2026-10-31", None).await;

    let html = get(&shop, "/").await;
    let panel = part(
        &html,
        "<section class=\"panel\" data-tone=\"peach\" aria-labelledby=\"home-drops-titel\">",
        "</section>",
    );
    assert!(
        panel.contains(&format!(
            "<p class=\"eyebrow\">{}</p>",
            dutch("drops-title")
        )),
        "{panel}"
    );
    assert!(
        panel.contains(&format!(
            "<h2 id=\"home-drops-titel\">{}</h2>",
            dutch("home-drops-title")
        )),
        "{panel}"
    );
    assert!(!html.contains(&dutch("home-next-drop")), "{html}");
    assert!(!html.contains("drop-feature"), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_calendar_is_a_peach_panel_from_edge_to_edge(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, day).await;

    let html = get(&shop, "/drops").await;
    assert!(
        html.contains("<main id=\"inhoud\" class=\"site-main site-main-bands\">"),
        "{html}"
    );
    let panel = part(
        &html,
        "<div class=\"panel\" data-tone=\"peach\">",
        "</main>",
    );
    assert!(panel.contains("<div class=\"wrap\">"), "{panel}");
    assert!(
        panel.contains(&format!("<h1>{}</h1>", dutch("drops-title"))),
        "{panel}"
    );
    let list = rows(panel);
    assert!(
        list.contains(&format!(
            "drop-status drop-status-open\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>{}</span>",
            dutch("drop-status-open")
        )),
        "{list}"
    );
    assert!(panel.contains(&dutch("drops-ical")), "{panel}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_row_shows_the_day_of_the_first_pickup_moment(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    let slot = days::list_slots(&mut conn, day).await.unwrap()[0].id;
    days::update_slot(
        &mut conn,
        slot,
        &PickupSlotInput {
            starts_at: ts("2026-11-01T09:00:00Z"),
            ends_at: ts("2026-11-01T10:00:00Z"),
            max_orders: None,
        },
    )
    .await
    .unwrap();

    let html = get(&shop, "/drops").await;
    let row = row_of(rows(&html), day);
    assert!(
        row.contains(&format!(
            "<a class=\"drop-row-link\" {}>\n<span class=\"drop-row-date\"><span class=\"visually-hidden\">{}</span> <time datetime=\"2026-11-01\">zo 1 nov</time></span>",
            link(day),
            dutch("drop-label-pickup")
        )),
        "{row}"
    );
    assert!(!row.contains("za 31 okt"), "{row}");
}

/// The cards of "Zo werkt het" on the home page.
fn steps(html: &str) -> &str {
    part(
        html,
        "<section class=\"panel\" data-tone=\"sky\" aria-labelledby=\"zo-werkt-het\">",
        "</section>",
    )
}

fn dutch_count(id: &str, n: i64) -> String {
    let mut fluent = FluentArgs::new();
    fluent.set("n", n);
    Translator::dutch().unwrap().t(id, Some(&fluent)).unwrap()
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn with_more_pickup_moments_the_third_step_shows_the_first_and_counts_the_rest(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, day).await;
    let dorpshuis = pickup::create_location(
        &mut conn,
        &PickupLocationInput {
            name: "Dorpshuis".to_string(),
            address: "Dorpsstraat 1, 8384 EA Wilhelminaoord".to_string(),
            notes: String::new(),
        },
    )
    .await
    .unwrap();
    let mut add = async |starts_at: &str, ends_at: &str| {
        days::add_slot(
            &mut conn,
            day,
            dorpshuis.id,
            &PickupSlotInput {
                starts_at: ts(starts_at),
                ends_at: ts(ends_at),
                max_orders: None,
            },
        )
        .await
        .unwrap();
    };
    add("2026-11-01T09:00:00Z", "2026-11-01T09:30:00Z").await;

    let html = get(&shop, "/").await;
    let feature = featured(&html);
    assert!(
        feature.contains(">za 31 okt 11:00–12:00</time> De Proef"),
        "{feature}"
    );
    assert!(
        feature.contains(">zo 1 nov 10:00–10:30</time> Dorpshuis"),
        "{feature}"
    );
    let first = "<p class=\"step-text\"><time datetime=\"2026-10-31T11:00+01:00\">za 31 okt 11:00–12:00</time>";
    assert!(
        steps(&html).contains(&format!(
            "{first} {}</p>",
            dutch_count("home-step-3-more", 1)
        )),
        "{html}"
    );
    assert!(!steps(&html).contains("zo 1 nov"), "{html}");

    add("2026-10-31T14:00:00Z", "2026-10-31T15:00:00Z").await;
    let html = get(&shop, "/").await;
    assert!(
        steps(&html).contains(&format!(
            "{first} {}</p>",
            dutch_count("home-step-3-more", 2)
        )),
        "{html}"
    );
    assert_ne!(
        dutch_count("home-step-3-more", 1),
        dutch_count("home-step-3-more", 2)
    );
}

/// The one status line of a drop page that cannot be ordered from, or "".
fn notice(html: &str) -> &str {
    assert!(
        html.matches("<div class=\"alert alert-info\"").count() <= 1,
        "{html}"
    );
    html.find("<div class=\"alert alert-info\"")
        .map_or("", |start| {
            let end = html[start..].find("</div>").unwrap() + start;
            &html[start..end]
        })
}

fn has_no_basket(html: &str) {
    for gone in ["id=\"mandje\"", "site-nav-basket", "drop-split"] {
        assert!(!html.contains(gone), "{gone} in {html}");
    }
}

async fn drop_page(shop: &Shop, day: BakeDayId) -> String {
    get(shop, &format!("/drops/{}", day.get())).await
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_planned_drop_says_ordering_is_not_open_yet_and_has_no_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-11-07", None).await;

    let html = drop_page(&shop, day).await;
    let line = notice(&html);
    assert!(line.contains(&dutch("drop-state-planned")), "{html}");
    assert!(!line.contains("<a "), "{line}");
    assert!(html.contains(&dutch("drop-menu-later")), "{html}");
    has_no_basket(&html);

    opens_at(&mut conn, day, "2026-11-02T08:00:00Z").await;
    let html = drop_page(&shop, day).await;
    let line = notice(&html);
    assert!(
        line.contains(&dutch_with(
            "drop-state-opens",
            &[("when", "ma 2 nov 09:00")]
        )),
        "{html}"
    );
    assert!(!line.contains(&dutch("drop-state-planned")), "{line}");
    has_no_basket(&html);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_planned_drop_points_to_an_open_drop_only(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-11-07", None).await;
    let later = drop_on(&mut conn, "2026-11-14", None).await;

    let html = drop_page(&shop, day).await;
    assert!(!notice(&html).contains("<a "), "{html}");

    open(&mut conn, &shop.clock, later).await;
    let html = drop_page(&shop, day).await;
    assert!(
        notice(&html).contains(&format!(
            "<a {}>{}</a>",
            link(later),
            dutch_with("drop-next-open", &[("date", "za 14 nov")])
        )),
        "{html}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_open_drop_has_no_status_line_and_shows_the_basket(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, day).await;

    let html = drop_page(&shop, day).await;
    assert_eq!(notice(&html), "", "{html}");
    assert!(html.contains("id=\"mandje\""), "{html}");
    assert!(html.contains("<div class=\"split drop-split\">"), "{html}");
    assert!(html.contains("site-nav-basket"), "{html}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn after_the_deadline_the_page_says_so_and_names_the_next_drop(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, day).await;
    shop.clock.set(ts("2026-10-29T19:00:00Z"));

    let html = drop_page(&shop, day).await;
    let line = notice(&html);
    assert!(
        line.contains(&dutch("drop-state-deadline-passed")),
        "{html}"
    );
    assert!(!line.contains("<a "), "{line}");
    has_no_basket(&html);

    let planned = drop_on(&mut conn, "2026-11-07", None).await;
    let html = drop_page(&shop, day).await;
    assert!(
        notice(&html).contains(&format!(
            "<a {}>{}</a>",
            link(planned),
            dutch_with("drop-next-upcoming", &[("date", "za 7 nov")])
        )),
        "{html}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_drop_closed_before_its_deadline_does_not_blame_the_deadline(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, day).await;
    days::close(&mut conn, shop.clock.as_ref(), day, Actor::System("test"))
        .await
        .unwrap();

    let html = drop_page(&shop, day).await;
    let line = notice(&html);
    assert!(line.contains(&dutch("drop-state-closed")), "{html}");
    assert!(
        !line.contains(&dutch("drop-state-deadline-passed")),
        "{line}"
    );
    has_no_basket(&html);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_cancelled_drop_says_so_and_prefers_an_open_drop_to_point_to(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let day = drop_on(&mut conn, "2026-10-31", None).await;
    days::cancel(
        &mut conn,
        shop.clock.as_ref(),
        day,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .unwrap();
    let planned = drop_on(&mut conn, "2026-11-07", None).await;
    let open_day = drop_on(&mut conn, "2026-11-14", None).await;
    open(&mut conn, &shop.clock, open_day).await;

    let html = drop_page(&shop, day).await;
    let line = notice(&html);
    assert!(line.contains(&dutch("drop-state-cancelled")), "{html}");
    assert!(
        line.contains(&format!(
            "<a {}>{}</a>",
            link(open_day),
            dutch_with("drop-next-open", &[("date", "za 14 nov")])
        )),
        "{line}"
    );
    assert!(!line.contains(&link(planned)), "{line}");
    assert_eq!(line.matches("<a ").count(), 1, "{line}");
    has_no_basket(&html);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_row_labels_the_deadline_until_the_drop_is_open(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let open_day = drop_on(&mut conn, "2026-10-31", None).await;
    open(&mut conn, &shop.clock, open_day).await;
    let planned = drop_on(&mut conn, "2026-11-07", None).await;

    let html = get(&shop, "/drops").await;
    let list = rows(&html);
    let label = |id: &str| format!("<span class=\"drop-row-label\">{}</span>", dutch(id));
    let row = row_of(list, open_day);
    assert!(row.contains(&label("drop-label-order-until")), "{row}");
    assert!(!row.contains(&label("drop-label-deadline")), "{row}");
    let row = row_of(list, planned);
    assert!(row.contains(&label("drop-label-deadline")), "{row}");
    assert!(!row.contains(&dutch("drop-label-order-until")), "{row}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_step_on_the_home_page_has_a_sentence(pool: PgPool) {
    let shop = shop(pool);
    let html = get(&shop, "/").await;
    let cards = steps(&html);
    for n in 1..=3 {
        assert!(
            cards.contains(&format!(
                "<h3 class=\"step-title\">{}</h3>\n<p class=\"step-text\">{}</p>",
                dutch(&format!("home-step-{n}-title")),
                dutch(&format!("home-step-{n}-text"))
            )),
            "{cards}"
        );
    }
    assert!(
        dutch("home-step-1-text").contains("kies je zelf je prijs"),
        "the first step names pay what you want"
    );
    assert!(
        dutch("home-step-1-text").contains("goede doel"),
        "the first step names the charity"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_footer_links_to_the_faq_the_contact_page_and_privacy(pool: PgPool) {
    let shop = shop(pool);
    let html = get(&shop, "/").await;
    let footer = part(&html, "<footer class=\"site-footer\">", "</footer>");
    assert!(
        footer.contains(&format!(
            "<li><a href=\"/faq\">{}</a></li>",
            dutch("faq-title")
        )),
        "{footer}"
    );
    assert!(
        footer.contains(&format!(
            "<li><a href=\"/contact\">{}</a></li>",
            dutch("site-nav-contact")
        )),
        "{footer}"
    );
    assert!(
        footer.contains(&format!(
            "<li><a href=\"/privacy\">{}</a></li>",
            dutch("footer-privacy")
        )),
        "{footer}"
    );
    assert!(!footer.contains("KvK"), "{footer}");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_next_drop_is_the_first_one_after_this_drop(pool: PgPool) {
    let shop = shop(pool);
    let mut conn = shop.pool.acquire().await.unwrap();
    let earlier = drop_on(&mut conn, "2026-11-07", None).await;
    let day = drop_on(&mut conn, "2026-11-14", None).await;
    days::cancel(
        &mut conn,
        shop.clock.as_ref(),
        day,
        "Ziek",
        Actor::System("test"),
    )
    .await
    .unwrap();

    let html = drop_page(&shop, day).await;
    assert!(
        notice(&html).contains(&format!(
            "<a {}>{}</a>",
            link(earlier),
            dutch_with("drop-next-upcoming", &[("date", "za 7 nov")])
        )),
        "{html}"
    );

    let later = drop_on(&mut conn, "2026-11-21", None).await;
    let html = drop_page(&shop, day).await;
    let line = notice(&html);
    assert!(
        line.contains(&format!(
            "<a {}>{}</a>",
            link(later),
            dutch_with("drop-next-upcoming", &[("date", "za 21 nov")])
        )),
        "{html}"
    );
    assert_eq!(line.matches("<a ").count(), 1, "{line}");
}
