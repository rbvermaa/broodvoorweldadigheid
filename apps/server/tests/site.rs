#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::header::{CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{Request, StatusCode};
use catalog::faq::{self, FaqInput};
use db::PgPool;
use i18n::Translator;
use jiff::SignedDuration;
use server::AppState;
use server::config::Config;
use server::site::{self, MESSAGE_MAX, NAME_MAX, SEND_BURST};
use testkit::{FakeClock, FakeEmailSender};
use tower::ServiceExt;

const BAKERY: &str = "bakker@example.org";

fn dutch(id: &str) -> String {
    Translator::dutch()
        .expect("Dutch texts")
        .t(id, None)
        .expect("message")
}

fn field_error(id: &str) -> String {
    let mut args = i18n::FluentArgs::new();
    args.set("max", MESSAGE_MAX);
    Translator::dutch()
        .expect("Dutch texts")
        .t(id, Some(&args))
        .expect("message")
}

fn state(pool: PgPool, contact_email: Option<&str>) -> AppState {
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_owned()),
        "BAKERY_CONTACT_EMAIL" => contact_email.map(str::to_owned),
        "PUBLIC_URL" => Some("https://broodvoorweldadigheid.test".to_owned()),
        _ => None,
    })
    .expect("config");
    AppState::new(pool, Translator::dutch().expect("Dutch texts"), config)
}

struct Site {
    app: Router,
    clock: Arc<FakeClock>,
    pool: PgPool,
}

fn site_with(pool: PgPool, contact_email: Option<&str>) -> Site {
    let clock = Arc::new(FakeClock::new("2026-12-01T09:00:00Z".parse().unwrap()));
    let state = state(pool.clone(), contact_email).with_clock(clock.clone());
    let routes = site::routes(&state);
    Site {
        app: server::with_shell(routes, state),
        clock,
        pool,
    }
}

fn site(pool: PgPool) -> Site {
    site_with(pool, Some(BAKERY))
}

struct Reply {
    status: StatusCode,
    cookie: Option<String>,
    body: String,
}

async fn send(app: &Router, mut request: Request<Body>) -> Reply {
    request.extensions_mut().insert(ConnectInfo(
        "192.0.2.7:5000".parse::<SocketAddr>().expect("addr"),
    ));
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let cookie = response.headers().get(SET_COOKIE).map(|value| {
        value
            .to_str()
            .expect("ascii")
            .split(';')
            .next()
            .expect("pair")
            .to_owned()
    });
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    Reply {
        status,
        cookie,
        body: String::from_utf8(bytes.to_vec()).expect("utf-8"),
    }
}

async fn get(app: &Router, path: &str, cookie: Option<&str>) -> Reply {
    let mut request = Request::get(path);
    if let Some(cookie) = cookie {
        request = request.header(COOKIE, cookie);
    }
    send(app, request.body(Body::empty()).expect("request")).await
}

/// A browser that opened the contact form: the hidden time field of the form it got.
struct Visitor {
    shown: String,
}

fn shown_of(page: &str) -> String {
    page.split("name=\"shown\" value=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("shown field")
        .to_owned()
}

/// Opens the form as a first-time visitor, which starts no session.
async fn open_form(site: &Site) -> Visitor {
    let reply = get(&site.app, "/contact", None).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(reply.cookie, None);
    assert!(!reply.body.contains("name=\"_csrf\""));
    Visitor {
        shown: shown_of(&reply.body),
    }
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn body(fields: &[(&str, &str)]) -> String {
    fields
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// `fetch_site` is the browser's `Sec-Fetch-Site`: where the page with the form lives.
async fn post(site: &Site, fetch_site: Option<&str>, fields: &[(&str, &str)]) -> Reply {
    let mut request =
        Request::post("/contact").header(CONTENT_TYPE, "application/x-www-form-urlencoded");
    if let Some(fetch_site) = fetch_site {
        request = request.header("sec-fetch-site", fetch_site);
    }
    let request = request.body(Body::from(body(fields))).expect("request");
    send(&site.app, request).await
}

/// Sends the form the visitor got, from our own page.
async fn submit(site: &Site, visitor: &Visitor, fields: &[(&str, &str)]) -> Reply {
    let mut all = vec![("shown", visitor.shown.as_str())];
    all.extend_from_slice(fields);
    post(site, Some("same-origin"), &all).await
}

const GOOD: [(&str, &str); 3] = [
    ("name", "Sanne de Vries"),
    ("email", "sanne@example.org"),
    ("message", "Kan ik ook een halfje bestellen?"),
];

fn with(field: &'static str, value: &'static str) -> Vec<(&'static str, &'static str)> {
    GOOD.iter()
        .map(|&(name, old)| (name, if name == field { value } else { old }))
        .collect()
}

#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct Queued {
    kind: String,
    to_address: String,
    reply_to: Option<String>,
}

async fn queued(pool: &PgPool) -> Vec<Queued> {
    sqlx::query_as("SELECT kind, to_address, reply_to FROM email_outbox ORDER BY id")
        .fetch_all(pool)
        .await
        .expect("outbox")
}

fn wait(site: &Site) {
    site.clock.advance(SignedDuration::from_secs(5));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn faq_shows_the_seeded_questions(pool: PgPool) {
    let site = site(pool);
    let reply = get(&site.app, "/faq", None).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(&dutch("faq-title")));
    assert!(
        reply.body.contains("Waar haal ik mijn brood op?"),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("<strong>De Proef</strong>"));
    for question in [
        "Hoe kies ik zelf mijn prijs?",
        "Kan ik mijn bestelling wijzigen of annuleren?",
        "Wat als ik mijn brood niet kan ophalen?",
        "Mag iemand anders mijn brood ophalen?",
    ] {
        assert!(reply.body.contains(question), "{question}");
    }
    assert_eq!(reply.body.matches("<h2 id=\"vraag-").count(), 8);
    assert!(
        reply
            .body
            .contains("<a href=\"/contact\">Neem contact met ons op</a>"),
        "{}",
        reply.body
    );
    assert!(reply.body.contains("Kies in de shop een Bread Drop"));
    assert!(!reply.body.contains("bakdag"), "{}", reply.body);
    assert!(reply.body.contains("href=\"/contact\""));
    assert!(
        reply.body.contains(
            "<div class=\"panel\" data-tone=\"sky\">
<div class=\"wrap wrap-reading\">"
        ),
        "{}",
        reply.body
    );
    assert_eq!(
        reply
            .body
            .matches("<section class=\"card faq-item\" aria-labelledby=\"vraag-")
            .count(),
        reply.body.matches("<h2 id=\"vraag-").count()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn faq_shows_published_entries_in_order_with_safe_markdown(pool: PgPool) {
    sqlx::query("DELETE FROM faq_entry")
        .execute(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let clock = FakeClock::new("2026-12-01T09:00:00Z".parse().unwrap());
    let entry = |question: &str, answer: &str| FaqInput {
        question: question.to_owned(),
        answer_md: answer.to_owned(),
    };
    let first = faq::create(
        &mut conn,
        &clock,
        &entry("Eerste <vraag>", "**Vet** en *schuin*"),
    )
    .await
    .unwrap();
    let hidden = faq::create(&mut conn, &clock, &entry("Verborgen vraag", "Nog niet af"))
        .await
        .unwrap();
    let last = faq::create(
        &mut conn,
        &clock,
        &entry(
            "Laatste vraag",
            "<script>alert(1)</script>\n\n- [klik](javascript:alert(1))\n- [site](https://example.org/a?b=1&c=2)",
        ),
    )
    .await
    .unwrap();
    faq::set_published(&mut conn, &clock, first.id, true)
        .await
        .unwrap();
    faq::set_published(&mut conn, &clock, last.id, true)
        .await
        .unwrap();
    faq::reorder(&mut conn, &clock, &[last.id, hidden.id, first.id])
        .await
        .unwrap();

    let reply = get(&site(pool).app, "/faq", None).await;
    let html = reply.body;
    let last_at = html.find("Laatste vraag").expect("last");
    let first_at = html.find("Eerste &#60;vraag&#62;").expect("first, escaped");
    assert!(last_at < first_at, "{html}");
    assert!(!html.contains("Verborgen vraag"));
    assert!(
        html.contains("<strong>Vet</strong> en <em>schuin</em>"),
        "{html}"
    );
    assert!(!html.contains("<script>"), "{html}");
    assert!(html.contains("&#60;script&#62;"), "{html}");
    assert!(!html.contains("javascript:"), "{html}");
    assert!(html.contains("<li>klik)</li>"), "{html}");
    assert!(
        html.contains("<li><a href=\"https://example.org/a?b=1&#38;c=2\">site</a></li>"),
        "{html}"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn faq_without_entries_says_so(pool: PgPool) {
    sqlx::query("DELETE FROM faq_entry")
        .execute(&pool)
        .await
        .unwrap();
    let reply = get(&site(pool).app, "/faq", None).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(&dutch("faq-empty-title")));
    assert!(reply.body.contains("href=\"/contact\""));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn contact_page_has_the_form_and_a_hidden_trap(pool: PgPool) {
    let site = site(pool);
    let reply = get(&site.app, "/contact", None).await;
    assert_eq!(reply.status, StatusCode::OK);
    for id in [
        "contact-title",
        "contact-name",
        "contact-email",
        "contact-message",
        "contact-send",
    ] {
        assert!(reply.body.contains(&dutch(id)), "{id}");
    }
    assert!(
        reply
            .body
            .contains("<form class=\"card contact-form\" method=\"post\" action=\"/contact\">")
    );
    assert!(
        reply
            .body
            .contains("<div class=\"field-trap\" aria-hidden=\"true\">\n<label for=\"website\">"),
        "{}",
        reply.body
    );
    assert!(
        reply
            .body
            .contains("name=\"website\" value=\"\" tabindex=\"-1\" autocomplete=\"off\"")
    );
    for expected in [
        "type=\"text\" autocomplete=\"name\" id=\"name\" name=\"name\"",
        "type=\"email\" autocomplete=\"email\" id=\"email\" name=\"email\"",
    ] {
        assert!(reply.body.contains(expected), "{expected}: {}", reply.body);
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_message_queues_one_email_to_the_bakery_with_reply_to(pool: PgPool) {
    let site = site(pool);
    let visitor = open_form(&site).await;
    wait(&site);
    let reply = submit(&site, &visitor, &GOOD).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.body.contains(&dutch("contact-sent-text")));
    assert_eq!(
        queued(&site.pool).await,
        [Queued {
            kind: "contact_message".to_owned(),
            to_address: BAKERY.to_owned(),
            reply_to: Some("sanne@example.org".to_owned()),
        }]
    );

    let sender = FakeEmailSender::new();
    let mut conn = site.pool.acquire().await.unwrap();
    notify::send_pending(&mut conn, &sender, site.clock.as_ref(), 10)
        .await
        .unwrap();
    let sent = sender.sent();
    assert_eq!(sent.len(), 1, "no auto-reply to the sender");
    assert!(
        sent[0]
            .email
            .text
            .contains("Kan ik ook een halfje bestellen?")
    );

    wait(&site);
    let again = submit(&site, &visitor, &GOOD).await;
    assert_eq!(
        again.status,
        StatusCode::OK,
        "a resend of the same form looks sent"
    );
    assert_eq!(queued(&site.pool).await.len(), 1);

    let next = open_form(&site).await;
    wait(&site);
    assert_eq!(submit(&site, &next, &GOOD).await.status, StatusCode::OK);
    assert_eq!(
        queued(&site.pool).await.len(),
        2,
        "a newly shown form is a new message"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_filled_in_trap_looks_sent_but_sends_nothing(pool: PgPool) {
    let site = site(pool);
    let visitor = open_form(&site).await;
    wait(&site);
    let mut fields = GOOD.to_vec();
    fields.push(("website", "https://spam.example"));
    let reply = submit(&site, &visitor, &fields).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(reply.body.contains(&dutch("contact-sent-text")));
    assert!(queued(&site.pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_submit_right_after_opening_the_form_is_refused(pool: PgPool) {
    let site = site(pool);
    let visitor = open_form(&site).await;
    site.clock.advance(SignedDuration::from_secs(2));
    let reply = submit(&site, &visitor, &GOOD).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        reply.body.contains(&dutch("contact-error-too-fast")),
        "{}",
        reply.body
    );
    assert!(
        reply.body.contains("value=\"Sanne de Vries\""),
        "values are kept"
    );
    assert!(queued(&site.pool).await.is_empty());

    site.clock.advance(SignedDuration::from_secs(1));
    let reply = submit(&site, &visitor, &GOOD).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert_eq!(queued(&site.pool).await.len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sending_from_another_site_is_refused(pool: PgPool) {
    let site = site(pool);
    let visitor = open_form(&site).await;
    wait(&site);
    let mut fields = vec![("shown", visitor.shown.as_str())];
    fields.extend_from_slice(&GOOD);
    for elsewhere in [Some("cross-site"), Some("same-site"), None] {
        let reply = post(&site, elsewhere, &fields).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{elsewhere:?}");
    }
    assert!(queued(&site.pool).await.is_empty());
    assert_eq!(submit(&site, &visitor, &GOOD).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sending_is_rate_limited_per_client(pool: PgPool) {
    let site = site(pool);
    let visitor = open_form(&site).await;
    let blank = with("name", "");
    for _ in 0..SEND_BURST {
        let reply = submit(&site, &visitor, &blank).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let reply = submit(&site, &visitor, &blank).await;
    assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(reply.body.contains(&dutch("error-too-many-title")));
    assert_eq!(
        get(&site.app, "/contact", None).await.status,
        StatusCode::OK
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn header_injection_and_bad_fields_are_refused_in_dutch(pool: PgPool) {
    let long_name: &'static str = "a".repeat(NAME_MAX + 1).leak();
    let long_message: &'static str = "a".repeat(MESSAGE_MAX + 1).leak();
    for (fields, error) in [
        (
            with("name", "Sanne\r\nBcc: spam@example.org"),
            "contact-error-name",
        ),
        (with("name", "Sanne\nX"), "contact-error-name"),
        (with("name", "  "), "contact-error-name"),
        (with("name", long_name), "contact-error-name-long"),
        (
            with("email", "sanne@example.org\r\nBcc: spam@example.org"),
            "contact-error-email",
        ),
        (
            with("email", "sanne@example.org\nBcc: spam@example.org"),
            "contact-error-email",
        ),
        (with("email", "sanne"), "contact-error-email"),
        (
            with("email", "Sanne <sanne@example.org>"),
            "contact-error-email",
        ),
        (with("message", " "), "contact-error-message"),
        (with("message", "hoi\u{0}"), "contact-error-message"),
        (with("message", long_message), "contact-error-message-long"),
    ] {
        let site = site(pool.clone());
        let visitor = open_form(&site).await;
        wait(&site);
        let reply = submit(&site, &visitor, &fields).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{error}");
        assert!(reply.body.contains(&field_error(error)), "{error}");
        assert!(reply.body.contains("aria-invalid=\"true\""), "{error}");
    }
    assert!(queued(&pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn without_a_bakery_address_nothing_is_queued(pool: PgPool) {
    let site = site_with(pool, None);
    let visitor = open_form(&site).await;
    wait(&site);
    let reply = submit(&site, &visitor, &GOOD).await;
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(queued(&site.pool).await.is_empty());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_main_router_serves_faq_and_contact(pool: PgPool) {
    let app = server::router(state(pool, Some(BAKERY)));
    for path in ["/faq", "/contact", "/privacy"] {
        assert_eq!(get(&app, path, None).await.status, StatusCode::OK, "{path}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_submit_without_showing_the_form_first_is_refused(pool: PgPool) {
    let site = site(pool);
    let refused = post(&site, Some("same-origin"), &GOOD).await;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(refused.body.contains(&dutch("contact-error-too-fast")));
    assert!(queued(&site.pool).await.is_empty());

    let visitor = Visitor {
        shown: shown_of(&refused.body),
    };
    wait(&site);
    let sent = submit(&site, &visitor, &GOOD).await;
    assert_eq!(sent.status, StatusCode::OK, "the refusal started the timer");
    assert_eq!(queued(&site.pool).await.len(), 1);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn a_double_submit_queues_one_email_and_a_new_form_a_new_one(pool: PgPool) {
    let site = site(pool);
    let first = open_form(&site).await;
    wait(&site);
    let other = with("message", "En nog een vraag over zaterdag.");
    assert_eq!(submit(&site, &first, &GOOD).await.status, StatusCode::OK);
    assert_eq!(submit(&site, &first, &other).await.status, StatusCode::OK);
    assert_eq!(submit(&site, &first, &other).await.status, StatusCode::OK);
    assert_eq!(queued(&site.pool).await.len(), 2);

    let again = open_form(&site).await;
    wait(&site);
    assert_eq!(submit(&site, &again, &GOOD).await.status, StatusCode::OK);
    assert_eq!(
        queued(&site.pool).await.len(),
        3,
        "the same words from a form shown later are a new message"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_privacy_page_states_the_periods_the_code_uses_and_sets_no_cookie(pool: PgPool) {
    use domain::retention::{
        BUSINESS_RECORDS_YEARS, SENT_EMAIL, UNCONFIRMED, UNPAID_ORDER, VOTE_ADDRESS, days,
    };
    let site = site(pool);
    let page = get(&site.app, site::PRIVACY_PATH, None).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert_eq!(page.cookie, None, "reading the page starts no session");
    assert!(
        page.body
            .contains(&format!("<h1>{}</h1>", dutch("privacy-page-title")))
    );
    for expected in [
        format!("<strong>Betaalde bestellingen:</strong> minstens {BUSINESS_RECORDS_YEARS} jaar"),
        format!("</strong> {} dagen nadat ze vervielen", days(UNPAID_ORDER)),
        format!("ongeveer {} minuten", orders::HOLD.as_mins()),
        format!("een kopie blijft {} dagen", days(SENT_EMAIL)),
        format!("wissen we je adres na {} dagen", days(UNCONFIRMED)),
        format!("wissen we na {} dagen", days(UNCONFIRMED)),
        format!("{} dagen nadat de stemming sloot", days(VOTE_ADDRESS)),
        format!("verloopt {} dagen nadat", server::session::IDLE_DAYS),
        "<a href=\"/mijn-bestellingen\">Mijn bestellingen</a>".to_owned(),
        "<a href=\"/contact\">Stuur ons een bericht</a>".to_owned(),
        "<a href=\"https://autoriteitpersoonsgegevens.nl\">Autoriteit Persoonsgegevens</a>"
            .to_owned(),
        format!("<a href=\"/privacy\">{}</a>", dutch("footer-privacy")),
    ] {
        assert!(page.body.contains(&expected), "{expected}: {}", page.body);
    }
    assert!(
        !page.body.contains("KvK"),
        "no KvK number until the owner sets one"
    );

    sqlx::query("UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'")
        .execute(&site.pool)
        .await
        .unwrap();
    let page = get(&site.app, site::PRIVACY_PATH, None).await;
    assert!(page.body.contains("<p>Teststraat 1, 1234 AB Testdorp</p>"));
    assert!(page.body.contains("<p>KvK 12345678</p>"));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_footer_and_the_contact_form_link_to_the_privacy_page(pool: PgPool) {
    let site = site(pool);
    let footer = format!("<a href=\"/privacy\">{}</a>", dutch("footer-privacy"));
    let form = format!("<a href=\"/privacy\">{}</a>", dutch("privacy-page-link"));
    let faq = get(&site.app, "/faq", None).await;
    assert!(faq.body.contains(&footer), "{}", faq.body);
    let contact = get(&site.app, "/contact", None).await;
    assert!(contact.body.contains(&footer));
    assert!(contact.body.contains(&form), "{}", contact.body);
}
