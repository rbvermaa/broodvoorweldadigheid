#![forbid(unsafe_code)]
//! Every back-office POST route and where it goes after a save (ADR 0052, and ADR 0056
//! for detail pages that save as you go). A new form fails this test until it is added
//! here, with the list it returns to or why it stays.

use std::collections::BTreeSet;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    /// An object's own create or edit form: back to this list, row named and highlighted.
    List(&'static str),
    /// A section of a hub page (Bread Drop, batch, order, recipe, version, product), or an
    /// action on a detail page that returns to it (archiving a charity).
    Hub,
    /// An inline htmx edit in a table, or a live check or preview of one field.
    Inline,
    /// A settings page: it stays and says "Opgeslagen".
    Settings,
    /// A search or a one-off action with its own result page.
    Action,
    /// One field of a detail page that saves on its own: stays in place, answers with the
    /// field (ADR 0056).
    Autosave,
    /// A Nieuw form: creates the object and opens its detail page (ADR 0056).
    Detail,
}

use After::{Action, Autosave, Detail, Hub, Inline, List, Settings};

/// Creates a recipe from the review of a photo import (F20) and opens it, like Nieuw.
const IMPORT_CREATE: &str = "/staff/recipes/import/{task}/create";

/// (file, route, handler, after). Sorted by file, then as the router lists them.
const ROUTES: &[(&str, &str, &str, After)] = &[
    (
        "bake_days.rs",
        "/staff/bake-days/new",
        "create",
        List("/staff/bake-days"),
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/schedule",
        "schedule",
        Hub,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/charity",
        "charity",
        Hub,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/range",
        "set_product",
        Hub,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/range/{product}",
        "update_product",
        Inline,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/range/{product}/remove",
        "remove_product",
        Inline,
    ),
    ("bake_days.rs", "/staff/bake-days/{id}/copy", "copy", Hub),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/repeat",
        "repeat",
        Hub,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/slots",
        "add_slot",
        Hub,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/slots/{slot}",
        "update_slot",
        Hub,
    ),
    (
        "bake_days.rs",
        "/staff/bake-days/{id}/slots/{slot}/remove",
        "remove_slot",
        Hub,
    ),
    ("bake_days.rs", "/staff/bake-days/{id}/open", "open", Hub),
    ("bake_days.rs", "/staff/bake-days/{id}/close", "close", Hub),
    (
        "batch_labels.rs",
        "/staff/bake-days/{id}/batches/{batch}/etiket/{product}/approve",
        "approve",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/new",
        "start",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/mix",
        "start_mix",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}",
        "save",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/preview",
        "preview",
        Inline,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/lines",
        "add_line",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/flour",
        "flour",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/mixed",
        "mixed",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/actuals",
        "actuals",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/promote",
        "promote",
        Hub,
    ),
    (
        "batches.rs",
        "/staff/bake-days/{id}/batches/{batch}/veld/{field}",
        "record::save_field",
        Autosave,
    ),
    (
        "business.rs",
        "/staff/business-accounts/new",
        "create",
        Detail,
    ),
    (
        "business.rs",
        "/staff/business-accounts/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "business.rs",
        "/staff/business-accounts/{id}/verwijderen",
        "delete",
        List("/staff/business-accounts"),
    ),
    (
        "business.rs",
        "/staff/business-accounts/{id}/invoices",
        "mark_invoiced",
        Action,
    ),
    (
        "business.rs",
        "/staff/business-accounts/{id}/payments",
        "settle",
        Action,
    ),
    (
        "business.rs",
        "/staff/business-accounts/{id}/order",
        "place_order",
        Action,
    ),
    ("charities.rs", "/staff/charities/new", "create", Detail),
    (
        "charities.rs",
        "/staff/charities/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "charities.rs",
        "/staff/charities/{id}/archive",
        "archive",
        Hub,
    ),
    (
        "charities.rs",
        "/staff/charities/{id}/restore",
        "restore",
        Hub,
    ),
    (
        "costing.rs",
        "/staff/costing/ingredients/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "costing.rs",
        "/staff/costing/ingredients/{id}/preview",
        "preview_price",
        Inline,
    ),
    ("customers.rs", "PATH", "search", Action),
    (
        "customers.rs",
        "/staff/customers/{id}/erase",
        "erase",
        Action,
    ),
    ("extras.rs", "/staff/bake-days/{id}/extras", "add", Inline),
    (
        "extras.rs",
        "/staff/bake-days/{id}/extras/{extra}",
        "update",
        Inline,
    ),
    (
        "extras.rs",
        "/staff/bake-days/{id}/extras/{extra}/remove",
        "remove",
        Inline,
    ),
    ("ingredients.rs", "/staff/ingredients/new", "create", Detail),
    (
        "ingredients.rs",
        "/staff/ingredients/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "ingredients.rs",
        "/staff/ingredients/{id}/verwijderen",
        "delete",
        List("/staff/ingredients"),
    ),
    (
        "instagram.rs",
        "/staff/bake-days/{id}/instagram",
        "write",
        Hub,
    ),
    ("drop_summary.rs", "PATH", "save", Hub),
    ("drop_summary.rs", "FINISH", "finish", Hub),
    ("operations.rs", "/staff/operations/mail/{id}", "retry", Hub),
    (
        "operations.rs",
        "/staff/operations/payment/{id}",
        "recheck",
        Hub,
    ),
    ("journal.rs", "DAY_ROUTE", "add_note", Hub),
    ("journal.rs", "EDIT_ROUTE", "edit_note", Hub),
    ("kitchen.rs", "PATH", "save", Settings),
    ("kitchen.rs", "APPROVE_PATH", "approve", Settings),
    (
        "label_files.rs",
        "/staff/bake-days/{id}/batches/{batch}/etiketten/{product}/vriezer",
        "freeze",
        Hub,
    ),
    (
        "lists.rs",
        "/staff/bake-days/{id}/pickup-list/{order}/picked-up",
        "picked_up",
        Inline,
    ),
    (
        "lists.rs",
        "/staff/bake-days/{id}/pickup-list/{order}/undo",
        "undo",
        Inline,
    ),
    ("locations.rs", "/staff/locations/new", "create", Detail),
    (
        "locations.rs",
        "/staff/locations/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "locations.rs",
        "/staff/locations/{id}/verwijderen",
        "delete",
        List("/staff/locations"),
    ),
    (
        "locations.rs",
        "/staff/locations/{id}/windows/new",
        "create_window",
        List("/staff/locations/{id}"),
    ),
    (
        "locations.rs",
        "/staff/locations/windows/check",
        "check_window",
        Inline,
    ),
    (
        "locations.rs",
        "/staff/locations/{id}/windows/{window}",
        "update_window",
        List("/staff/locations/{id}"),
    ),
    ("orders.rs", "/staff/orders/{id}/pickup", "move_pickup", Hub),
    (
        "orders.rs",
        "/staff/orders/{id}/picked-up",
        "picked_up",
        Hub,
    ),
    ("orders.rs", "/staff/orders/{id}/cancel", "cancel", Hub),
    (
        "orders.rs",
        "/staff/orders/{id}/refunds/{refund}/retry",
        "retry_refund",
        Hub,
    ),
    (
        "orders.rs",
        "/staff/orders/{id}/payments/{payment}/refund",
        "refund_payment",
        Hub,
    ),
    ("own_name.rs", "PATH", "save", Settings),
    (
        "payouts.rs",
        "/staff/reports/payouts/{id}/transfers",
        "record",
        Hub,
    ),
    (
        "reports.rs",
        "/staff/reports/donations/{id}/publish",
        "publish",
        Hub,
    ),
    ("polls.rs", "/staff/polls/new", "create", Detail),
    (
        "polls.rs",
        "/staff/polls/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "polls.rs",
        "/staff/polls/{id}/verwijderen",
        "delete",
        List("/staff/polls"),
    ),
    ("polls.rs", "/staff/polls/{id}/close", "close", Hub),
    (
        "product_labels.rs",
        "/staff/products/{id}/etiket/veld/{field}",
        "save_field",
        Autosave,
    ),
    ("products.rs", "/staff/products/new", "create", Detail),
    (
        "products/photos.rs",
        "/staff/products/{id}/notes",
        "notes",
        Hub,
    ),
    (
        "products/photos.rs",
        "/staff/products/{id}/photos/{kind}",
        "upload",
        Hub,
    ),
    (
        "products/photos.rs",
        "/staff/products/{id}/photos/{kind}/crop",
        "recrop",
        Hub,
    ),
    (
        "products/photos.rs",
        "/staff/products/{id}/photos/{kind}/remove",
        "remove",
        Hub,
    ),
    ("quick_search.rs", "PATH", "private_search", Action),
    (
        "products.rs",
        "/staff/products/{id}/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "products.rs",
        "/staff/products/{id}/verwijderen",
        "delete",
        List("/staff/products"),
    ),
    (
        "products.rs",
        "/staff/products/{id}/approve",
        "approve",
        Hub,
    ),
    (
        "products.rs",
        "/staff/products/{id}/approve-computed",
        "approve_computed",
        Hub,
    ),
    ("recipes.rs", "/staff/recipes/new", "create", Detail),
    (
        "recipes.rs",
        "/staff/recipes/{id}/veld/{field}",
        "fields::save_field",
        Autosave,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/verwijderen",
        "delete",
        List("/staff/recipes"),
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions",
        "new_version",
        Hub,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/products",
        "link_product",
        Hub,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/products/{product}/remove",
        "unlink_product",
        Hub,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/lines",
        "editor::add_line",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/lines/{position}",
        "editor::set_line",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/lines/{position}/remove",
        "editor::remove_line",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/lines/{position}/swap",
        "editor::swap_line",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/method",
        "method::set_kind",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/steps",
        "method::add_step",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/steps/{position}",
        "method::set_step",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/steps/{position}/remove",
        "method::remove_step",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/steps/{position}/up",
        "method::step_up",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/steps/{position}/down",
        "method::step_down",
        Inline,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/freeze",
        "editor::freeze",
        Hub,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/flour",
        "editor::rebalance_flour",
        Hub,
    ),
    (
        "recipes.rs",
        "/staff/recipes/{id}/versions/{version}/current",
        "make_current",
        Hub,
    ),
    ("recipes/import.rs", "UPLOAD", "upload", Hub),
    (
        "recipes/import.rs",
        "/staff/recipes/import/{task}/create",
        "create",
        Detail,
    ),
    (
        "recipes/import.rs",
        "/staff/recipes/import/{task}/retry",
        "retry",
        Action,
    ),
    (
        "recipes/import.rs",
        "/staff/recipes/import/{task}/paste",
        "paste",
        Action,
    ),
    (
        "recipes/import.rs",
        "/staff/recipes/import/{task}/switch",
        "switch",
        Action,
    ),
    (
        "reports.rs",
        "/staff/reports/contribution/costs",
        "add_cost",
        Hub,
    ),
    (
        "settings.rs",
        "/staff/settings/veld/{field}",
        "save_field",
        Autosave,
    ),
    (
        "sick_day.rs",
        "/staff/bake-days/{id}/cancel",
        "cancel",
        Action,
    ),
    ("today.rs", "NOTE_PATH", "add_note", Settings),
];

/// (file, route, handler) of every `.route(...)` with a `post(handler)` in the back office.
/// A route is its string literal, or the name of the const it uses.
fn post_routes() -> BTreeSet<(String, String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/backoffice");
    let mut files = Vec::new();
    let mut todo = vec![dir.clone()];
    while let Some(next) = todo.pop() {
        for entry in std::fs::read_dir(&next).expect("readable directory") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                todo.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }
    let mut found = BTreeSet::new();
    for path in files {
        let file = path
            .strip_prefix(&dir)
            .expect("under backoffice")
            .to_str()
            .expect("utf-8")
            .to_owned();
        let source = std::fs::read_to_string(&path).expect("readable source");
        for (at, _) in source.match_indices(".route(") {
            let rest = &source[at + ".route(".len()..];
            let mut depth = 1;
            let end = rest
                .char_indices()
                .find(|&(_, c)| {
                    depth += match c {
                        '(' => 1,
                        ')' => -1,
                        _ => 0,
                    };
                    depth == 0
                })
                .map(|(i, _)| i)
                .expect("closing parenthesis");
            let call = &rest[..end];
            let Some(handler) = call.split("post(").nth(1) else {
                continue;
            };
            let handler = handler.split(')').next().expect("handler").trim();
            let first = call.trim_start();
            let route = match first.strip_prefix('"') {
                Some(literal) => literal.split('"').next().expect("literal"),
                None => first.split(',').next().expect("const").trim(),
            };
            found.insert((file.clone(), route.to_owned(), handler.to_owned()));
        }
    }
    found
}

#[test]
fn every_post_route_says_where_it_goes_after_a_save() {
    let listed: BTreeSet<(String, String, String)> = ROUTES
        .iter()
        .map(|(file, route, handler, _)| {
            (
                (*file).to_owned(),
                (*route).to_owned(),
                (*handler).to_owned(),
            )
        })
        .collect();
    assert_eq!(listed.len(), ROUTES.len(), "a route is listed twice");
    let found = post_routes();
    let missing: Vec<_> = found.difference(&listed).collect();
    let gone: Vec<_> = listed.difference(&found).collect();
    assert!(
        missing.is_empty() && gone.is_empty(),
        "add new POST routes to ROUTES with where they go (ADR 0052): {missing:#?}\n\
         remove routes that no longer exist: {gone:#?}"
    );
}

#[test]
fn every_object_form_goes_back_to_a_list_it_belongs_under() {
    for (file, route, handler, after) in ROUTES {
        if let List(list) = after {
            assert!(
                route.starts_with(list),
                "{file} {handler}: {route} should go back to a list above it, not {list}"
            );
        }
    }
}

#[test]
fn autosave_and_nieuw_routes_follow_the_detail_page_pattern() {
    for (file, route, handler, after) in ROUTES {
        match after {
            Autosave => assert!(
                route.ends_with("/veld/{field}")
                    && (route.contains("/{id}/") || *route == "/staff/settings/veld/{field}"),
                "{file} {handler}: an autosave route is /staff/<area>/{{id}}/…/veld/{{field}}, \
                 or /staff/settings/veld/{{field}} on the one settings page"
            ),
            Detail => assert!(
                route.ends_with("/new") || *route == IMPORT_CREATE,
                "{file} {handler}: a Nieuw route ends in /new; only an import creates its \
                 recipe from the review page"
            ),
            _ => {}
        }
    }
}

#[test]
fn approve_and_lock_actions_never_autosave() {
    let decisions = [
        "approve", "freeze", "current", "flour", "open", "close", "cancel",
    ];
    let mut seen = 0;
    for (file, route, handler, after) in ROUTES {
        let last = route.rsplit('/').next().unwrap_or_default();
        if decisions.iter().any(|d| last.starts_with(d)) {
            seen += 1;
            assert_ne!(
                *after, Autosave,
                "{file} {handler}: {route} is a decision with its own button (ADR 0056)"
            );
        }
        if *after == Autosave {
            assert!(
                !handler.contains("approve") && !handler.contains("freeze"),
                "{file} {handler}: an autosave handler never approves or locks"
            );
        }
    }
    assert!(seen >= 3, "the approve routes are listed");
}

#[test]
fn locking_a_recipe_version_putting_it_in_use_and_rebalancing_stay_buttons() {
    for action in ["freeze", "current", "flour"] {
        let route = format!("/staff/recipes/{{id}}/versions/{{version}}/{action}");
        let listed = ROUTES
            .iter()
            .find(|(file, r, _, _)| *file == "recipes.rs" && *r == route)
            .unwrap_or_else(|| panic!("{route} is listed"));
        assert_eq!(
            listed.3, Hub,
            "{route} is a decision with its own button (ADR 0056)"
        );
    }
}

#[test]
fn invoicing_ordering_on_account_and_closing_a_poll_never_autosave() {
    for (file, route, handler) in [
        (
            "business.rs",
            "/staff/business-accounts/{id}/invoices",
            "mark_invoiced",
        ),
        (
            "business.rs",
            "/staff/business-accounts/{id}/order",
            "place_order",
        ),
        ("polls.rs", "/staff/polls/{id}/close", "close"),
    ] {
        let listed = ROUTES
            .iter()
            .find(|(f, r, h, _)| *f == file && *r == route && *h == handler)
            .unwrap_or_else(|| panic!("{file} {route} is listed"));
        assert_ne!(
            listed.3, Autosave,
            "{file} {handler}: {route} is a decision with its own button (ADR 0056)"
        );
    }
}

#[test]
fn allergen_label_and_may_contain_approvals_never_autosave() {
    for (file, route, handler) in [
        ("products.rs", "/staff/products/{id}/approve", "approve"),
        (
            "products.rs",
            "/staff/products/{id}/approve-computed",
            "approve_computed",
        ),
        (
            "batch_labels.rs",
            "/staff/bake-days/{id}/batches/{batch}/etiket/{product}/approve",
            "approve",
        ),
        ("kitchen.rs", "APPROVE_PATH", "approve"),
    ] {
        let listed = ROUTES
            .iter()
            .find(|(f, r, h, _)| *f == file && *r == route && *h == handler)
            .unwrap_or_else(|| panic!("{file} {route} is listed"));
        assert_ne!(
            listed.3, Autosave,
            "{file} {handler}: {route} is a decision with its own button (ADR 0056)"
        );
    }
    let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../templates/staff");
    for page in [
        "product_approve.html",
        "batch_label.html",
        "kitchen_may_contain.html",
    ] {
        let source = std::fs::read_to_string(templates.join(page)).expect("template");
        assert!(
            !source.contains("autosave"),
            "{page}: an approval page has no fields that save on their own (ADR 0056)"
        );
    }
}
