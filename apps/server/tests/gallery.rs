//! The component gallery and the component macros ("Design system and UX").
#![forbid(unsafe_code)]

use askama::Template;
use i18n::Translator;
use server::AppState;
use server::components::{Product, SelectOption};
use server::config::Config;
use server::gallery::Gallery;
use server::pages::Layout;

fn state() -> AppState {
    let pool = db::connect_lazy(
        "postgres://unused@127.0.0.1:1/db",
        std::time::Duration::ZERO,
    )
    .expect("lazy pool");
    let config = Config::from_lookup(|key| match key {
        "DATABASE_URL" => Some("postgres://unused/db".to_string()),
        "GALLERY" => Some("true".to_string()),
        _ => None,
    })
    .expect("config");
    AppState::new(pool, Translator::dutch().expect("Dutch texts"), config)
}

fn dutch(id: &str) -> String {
    Translator::dutch()
        .expect("Dutch texts")
        .t(id, None)
        .expect("message")
}

/// Asset hashes change with every CSS edit; the snapshot is about the markup.
fn without_asset_hashes(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find("?v=") {
        out.push_str(&rest[..at]);
        let hash = &rest[at + 3..];
        let len = hash.chars().take_while(char::is_ascii_hexdigit).count();
        assert_eq!(len, 16, "asset hash");
        out.push_str("?v=HASH");
        rest = &hash[len..];
    }
    out.push_str(rest);
    out
}

fn gallery_html(state: &AppState) -> String {
    Gallery::new(
        Layout::new(state).with_csrf_token("test-token".to_string()),
        &state.i18n,
    )
    .expect("gallery texts")
    .render()
    .expect("render")
}

#[tokio::test]
async fn gallery_markup_matches_the_approved_snapshot() {
    let state = state();
    insta::assert_snapshot!("gallery", without_asset_hashes(&gallery_html(&state)));
}

#[tokio::test]
async fn gallery_shows_every_component_and_state() {
    let html = without_asset_hashes(&gallery_html(&state()));
    for accent in server::backoffice::nav::Accent::ALL {
        let needle = format!(
            "<li class=\"staff-shell\" data-accent=\"{}\">",
            accent.name()
        );
        assert!(html.contains(&needle), "{needle} missing");
    }
    for needle in [
        "<body class=\"shop-page\">",
        "<div class=\"shop\">",
        "<span class=\"logo-disc\">",
        "<span class=\"logo-disc logo-disc-hero\">",
        "class=\"site-nav-basket\"",
        "<section class=\"panel\" data-tone=\"peach\"",
        "<section class=\"panel\" data-tone=\"sky\"",
        "<section class=\"panel\" data-tone=\"sage\"",
        "<section class=\"panel\" data-tone=\"lilac\"",
        "<section class=\"panel\" data-tone=\"butter\"",
        "<span class=\"pill pill-warn\"><span class=\"pill-dot\" aria-hidden=\"true\"></span>",
        "class=\"stepper-button\" data-step=\"down\"",
        "class=\"choice-pill-input visually-hidden\" type=\"radio\"",
        "class=\"button button-primary\"",
        "class=\"button button-secondary\"",
        "class=\"button button-danger\"",
        " disabled",
        "aria-busy=\"true\"",
        "aria-invalid=\"true\"",
        "type=\"email\"",
        "type=\"number\"",
        "inputmode=\"decimal\"",
        "<textarea",
        "<select",
        "type=\"checkbox\"",
        "class=\"product-tile product-tile-sold-out\"",
        "class=\"allergen-badge allergen-badge-may\"",
        "class=\"price\"",
        "type=\"radio\"",
        "<table class=\"table\">",
        "class=\"alert alert-info\" role=\"status\"",
        "class=\"alert alert-success\"",
        "class=\"alert alert-warning\"",
        "class=\"alert alert-error\" role=\"alert\"",
        "class=\"empty-state\"",
        "<dialog class=\"dialog\" id=\"bakdag-annuleren\"",
        "data-dialog-open=\"bakdag-annuleren\"",
        "<input type=\"hidden\" name=\"_csrf\" value=\"test-token\">",
        "<div id=\"bakdag-annuleren-result\" role=\"status\"></div>",
        "<p class=\"saved\">",
        "€\u{a0}1.234,56",
        "<div class=\"form-grid\">",
        "<div class=\"choice-grid\">",
        "<div class=\"card-grid\">",
        "<div class=\"split\">",
        "<div class=\"cluster\">",
        "<nav class=\"link-row\"",
        "class=\"button button-secondary button-small\"",
        "<div class=\"field-inline\">",
        "<div class=\"field-inline field-invalid\">",
        "/static/staff.css?v=HASH\">",
        "<div class=\"staff-shell\" data-accent=\"terracotta\">",
        "<nav class=\"staff-rail\" aria-label=",
        "<nav class=\"staff-rail staff-rail-compact\" aria-label=",
        "<nav class=\"staff-bar\" aria-label=",
        "<span class=\"mono-label\">",
        "<span class=\"pill\">",
        "<span class=\"pill pill-ok\">",
        "<span class=\"pill pill-warn\">",
        "<span class=\"pill pill-alert\">",
        "<a class=\"segmented-item\" href=\"#gallery-staff\" aria-current=\"page\">",
        "<span class=\"segmented-count\">",
        "<a class=\"chip\" href=\"#gallery-staff\" aria-current=\"true\">",
        "<a class=\"chip\" href=\"#gallery-staff\">",
        "<tr class=\"table-row-saved\"><td class=\"table-edge-ok\">",
        "<td class=\"table-edge-warn\">",
        "<td class=\"table-edge-alert\">",
        "<div class=\"card\">",
        "<details class=\"disclosure\">\n<summary class=\"disclosure-summary\">",
    ] {
        assert!(html.contains(needle), "{needle} missing");
    }
    for id in [
        "gallery-long-word",
        "gallery-dialog-text",
        "saved",
        "pickup-full",
        "product-sold-out",
        "allergen-sulphur_dioxide_and_sulphites",
    ] {
        assert!(html.contains(&dutch(id)), "{id} missing");
    }
}

#[derive(Template)]
#[template(
    source = "{% import \"components/product.html\" as p %}{% call p::product_tile(product) %}{% endcall %}",
    ext = "html"
)]
struct Tile<'a> {
    layout: Layout<'a>,
    product: Product,
}

#[tokio::test]
async fn components_escape_user_text() {
    let state = state();
    let tile = Tile {
        layout: Layout::new(&state),
        product: Product {
            id: 1,
            details: None,
            name: "<script>alert(\"x\")</script>".to_string(),
            description: "Brood & \"boter\"".to_string(),
            price_cents: 450,
            pay_what_you_want: false,
            allergens: None,
            sold_out: false,
            remaining: None,
            order: None,
            feedback: None,
        },
    }
    .render()
    .expect("render");
    assert!(!tile.contains("<script>"), "{tile}");
    assert!(tile.contains("&#60;script&#62;"), "{tile}");
    assert!(tile.contains("Brood &#38; &#34;boter&#34;"), "{tile}");
    assert!(tile.contains(&dutch("product-allergens-pending")), "{tile}");
}

#[derive(Template)]
#[template(
    source = "{% import \"components/field.html\" as f %}{% call f::select(\"keuze\", \"Keuze\", options, required = required, choose_only = choose_only) %}{% endcall %}",
    ext = "html"
)]
struct Select<'a> {
    layout: Layout<'a>,
    options: Vec<SelectOption>,
    required: bool,
    choose_only: bool,
}

fn option(value: &str, selected: bool) -> SelectOption {
    SelectOption {
        value: value.to_string(),
        label: value.to_string(),
        selected,
    }
}

fn select_html(options: Vec<SelectOption>, required: bool, choose_only: bool) -> String {
    let state = state();
    Select {
        layout: Layout::new(&state),
        options,
        required,
        choose_only,
    }
    .render()
    .expect("render")
}

fn placeholder() -> String {
    format!(
        "<option value=\"\">{}</option>",
        dutch("select-placeholder")
    )
}

#[tokio::test]
async fn a_select_without_options_keeps_the_placeholder() {
    let html = select_html(vec![], true, false);
    assert!(html.contains(&placeholder()), "{html}");
    assert!(!html.contains(" selected"), "{html}");
}

#[tokio::test]
async fn a_required_select_with_one_option_chooses_it() {
    let html = select_html(vec![option("proef", false)], true, false);
    assert!(!html.contains(&placeholder()), "{html}");
    assert!(html.contains("<option value=\"proef\" selected>"), "{html}");
}

#[tokio::test]
async fn an_optional_select_with_one_option_keeps_a_stored_empty_choice() {
    let html = select_html(vec![option("voedselbank", false)], false, false);
    assert!(html.contains(&placeholder()), "{html}");
    assert!(!html.contains(" selected"), "{html}");
}

#[tokio::test]
async fn an_optional_select_asked_to_choose_its_only_option_can_still_be_cleared() {
    let html = select_html(vec![option("voedselbank", false)], false, true);
    assert!(html.contains(&placeholder()), "{html}");
    assert!(
        html.contains("<option value=\"voedselbank\" selected>"),
        "{html}"
    );
}

#[tokio::test]
async fn a_select_with_two_options_waits_for_a_choice() {
    let html = select_html(vec![option("a", false), option("b", false)], true, true);
    assert!(html.contains(&placeholder()), "{html}");
    assert!(!html.contains(" selected"), "{html}");
}

#[tokio::test]
async fn a_select_keeps_the_stored_value() {
    let html = select_html(vec![option("a", false), option("b", true)], true, false);
    assert!(html.contains(&placeholder()), "{html}");
    assert!(html.contains("<option value=\"a\">"), "{html}");
    assert!(html.contains("<option value=\"b\" selected>"), "{html}");

    let one = select_html(vec![option("a", true)], true, false);
    assert_eq!(one.matches(" selected").count(), 1, "{one}");
}
