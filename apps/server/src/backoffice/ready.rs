//! The "Ready to open?" card of a planned Bread Drop: what must be fixed before it opens
//! and what is worth a look, each with a link to where it is fixed. The lines come from
//! `bakedays::ready`, the same checks the open action refuses with.

use std::collections::BTreeMap;

use bakedays::ready::{MustFix, Readiness, WorthALook};
use bakedays::{BakeDay, BakeDayStatus};
use domain::ProductId;

use super::bake_days::day_path;
use super::{kitchen, t, t_with};
use crate::state::AppState;

/// The heading id of the card, for links that jump to it.
pub const ANCHOR: &str = "klaar";

pub struct Line {
    pub text: String,
    pub href: String,
    pub link: String,
}

pub struct Card {
    /// The calm line when nothing must be fixed; empty otherwise.
    pub fine: String,
    pub must: Vec<Line>,
    pub look: Vec<Line>,
}

impl Card {
    pub const fn ready(&self) -> bool {
        self.must.is_empty()
    }
}

/// Whether the day gets the card: planned (draft) and sold online.
pub fn applies(day: &BakeDay) -> bool {
    day.status == BakeDayStatus::Draft && day.online_ordering
}

fn name(names: &BTreeMap<ProductId, String>, id: ProductId) -> String {
    names
        .get(&id)
        .cloned()
        .unwrap_or_else(|| id.get().to_string())
}

fn product_path(id: ProductId) -> String {
    format!("/staff/products/{}", id.get())
}

/// One "must fix" line.
pub fn must_line(
    state: &AppState,
    day: &BakeDay,
    names: &BTreeMap<ProductId, String>,
    item: MustFix,
) -> Line {
    let on_page = |anchor: &str| format!("{}#{anchor}", day_path(day.id));
    let (text, href, link) = match item {
        MustFix::CompanyDetailsMissing => (
            t(state, "ready-company"),
            format!("{}#veld-address", super::settings::PATH),
            "ready-link-company",
        ),
        MustFix::NoPickupSlot => (
            t(state, "day-error-no-pickup-slot"),
            on_page("ophaalmomenten"),
            "ready-link-slot",
        ),
        MustFix::DeadlinePassed => (
            t(state, "ready-deadline-passed"),
            on_page("planning"),
            "ready-link-deadline",
        ),
        MustFix::NothingToOrder => (
            t(state, "ready-nothing-to-order"),
            on_page("aanbod-titel"),
            "ready-link-range",
        ),
        MustFix::KitchenListNotApproved => (
            t(state, "ready-kitchen-list"),
            kitchen::PATH.to_owned(),
            "ready-link-kitchen",
        ),
        MustFix::AllergensNotApproved(product) => (
            t_with(
                state,
                "ready-allergens",
                &[("product", name(names, product))],
            ),
            format!("{}#goedkeuring", product_path(product)),
            "ready-link-allergens",
        ),
    };
    Line {
        text,
        href,
        link: t(state, link),
    }
}

fn look_line(
    state: &AppState,
    day: &BakeDay,
    names: &BTreeMap<ProductId, String>,
    item: WorthALook,
) -> Line {
    let on_page = |anchor: String| format!("{}#{anchor}", day_path(day.id));
    let range_row = |product: ProductId| on_page(format!("aanbod-{}", product.get()));
    let (text, href, link) = match item {
        WorthALook::DeadlineSoon(at) => {
            let zone = i18n::Amsterdam::new();
            let when = t_with(
                state,
                "day-moment",
                &[
                    ("date", state.staff_i18n.short_date(zone.date(at))),
                    ("time", zone.time(at)),
                ],
            );
            (
                t_with(state, "ready-deadline-soon", &[("when", when)]),
                on_page("planning".to_owned()),
                "ready-link-deadline",
            )
        }
        WorthALook::NoCharity => (
            t(state, "ready-no-charity"),
            on_page("doel".to_owned()),
            "ready-link-charity",
        ),
        WorthALook::NotInShop(product) => (
            t_with(
                state,
                "ready-not-in-shop",
                &[("product", name(names, product))],
            ),
            product_path(product),
            "ready-link-product",
        ),
        WorthALook::NoMaximum(product) => (
            t_with(
                state,
                "ready-no-maximum",
                &[("product", name(names, product))],
            ),
            range_row(product),
            "ready-link-maximum",
        ),
        WorthALook::ZeroMaximum(product) => (
            t_with(
                state,
                "ready-zero-maximum",
                &[("product", name(names, product))],
            ),
            range_row(product),
            "ready-link-maximum",
        ),
        WorthALook::UnusualMaximum { product, max, last } => (
            t_with(
                state,
                "ready-unusual-maximum",
                &[
                    ("product", name(names, product)),
                    ("max", max.to_string()),
                    ("last", last.to_string()),
                ],
            ),
            range_row(product),
            "ready-link-maximum",
        ),
    };
    Line {
        text,
        href,
        link: t(state, link),
    }
}

pub fn card(
    state: &AppState,
    day: &BakeDay,
    names: &BTreeMap<ProductId, String>,
    readiness: &Readiness,
    can_manage_company: bool,
) -> Card {
    let must: Vec<Line> = readiness
        .must_fix
        .iter()
        .map(|&item| {
            let mut line = must_line(state, day, names, item);
            if item == MustFix::CompanyDetailsMissing && !can_manage_company {
                line.href.clear();
            }
            line
        })
        .collect();
    let look: Vec<Line> = readiness
        .worth_a_look
        .iter()
        .map(|&item| look_line(state, day, names, item))
        .collect();
    let fine = match (must.is_empty(), look.is_empty()) {
        (false, _) => String::new(),
        (true, true) => t(state, "ready-fine"),
        (true, false) => t(state, "ready-fine-but"),
    };
    Card { fine, must, look }
}

/// The refusal of the open action: the same lines as the card, in one sentence.
pub fn refusal(
    state: &AppState,
    day: &BakeDay,
    names: &BTreeMap<ProductId, String>,
    must_fix: &[MustFix],
) -> String {
    let lines: Vec<String> = must_fix
        .iter()
        .map(|&item| must_line(state, day, names, item).text)
        .collect();
    t_with(state, "ready-refused", &[("lines", lines.join(" "))])
}
