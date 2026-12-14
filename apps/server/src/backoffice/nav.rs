//! The staff menu in templates/staff/layout.html.

use auth::{Permission, Role};

/// The muted colour of a back-office section (ADR 0055). The layout sets it as
/// `data-accent` on the staff shell; `design/staff.css` colours primary buttons, the
/// current menu entry, tabs and chips with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    /// Black, for sections without a colour of their own.
    None,
    Blue,
    Butter,
    Cocoa,
    Lilac,
    Mint,
    Peach,
    Sage,
    Taupe,
    Terracotta,
}

impl Accent {
    pub const ALL: [Self; 10] = [
        Self::None,
        Self::Blue,
        Self::Butter,
        Self::Cocoa,
        Self::Lilac,
        Self::Mint,
        Self::Peach,
        Self::Sage,
        Self::Taupe,
        Self::Terracotta,
    ];

    /// The `data-accent` value; `section-{name}-bg` and `-text` in design/tokens.toml.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Blue => "blue",
            Self::Butter => "butter",
            Self::Cocoa => "cocoa",
            Self::Lilac => "lilac",
            Self::Mint => "mint",
            Self::Peach => "peach",
            Self::Sage => "sage",
            Self::Taupe => "taupe",
            Self::Terracotta => "terracotta",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub group: &'static str,
    /// Where the entry shows; the lowest comes first.
    pub order: u16,
    pub path: &'static str,
    /// Fluent message id.
    pub label: &'static str,
    /// A Lucide icon from design/icons.toml.
    pub icon: &'static str,
    pub accent: Accent,
    /// Shown only to roles with this permission; `None` for everyone.
    pub permission: Option<Permission>,
}

const fn entry(
    order: u16,
    path: &'static str,
    label: &'static str,
    icon: &'static str,
    accent: Accent,
) -> Entry {
    Entry {
        group: "",
        order,
        path,
        label,
        icon,
        accent,
        permission: None,
    }
}

const fn only_for(permission: Permission, entry: Entry) -> Entry {
    Entry {
        permission: Some(permission),
        ..entry
    }
}

use Accent::{Blue, Butter, Cocoa, Lilac, Mint, Peach, Sage, Taupe, Terracotta};
use Permission::{
    Costing, EditAllergens, EditOrders, ManageBakeDays, ManageCharities, Polls, Privacy,
    Production, Settings, ViewOrders, ViewReports,
};

// One line per entry, sorted by path; `order` sets the menu order (ADR 0044). The permission
// is the one the section's own page requires, so no one sees a link to a page they cannot open.
#[rustfmt::skip]
const ENTRIES: &[Entry] = &[
    entry(0, "/staff", "vandaag-title", "house", Accent::None),
    only_for(ManageBakeDays, entry(10, "/staff/bake-days", "staff-nav-bake-days", "calendar-days", Terracotta)),
    only_for(EditOrders, entry(100, "/staff/business-accounts", "staff-nav-b2b", "building-2", Lilac)),
    only_for(ManageCharities, entry(80, "/staff/charities", "staff-nav-charities", "heart-handshake", Butter)),
    only_for(Costing, entry(105, "/staff/costing", "staff-nav-costing", "calculator", Sage)),
    only_for(Privacy, entry(30, "/staff/customers", "staff-nav-customers", "users", Lilac)),
    only_for(EditAllergens, entry(50, "/staff/ingredients", "staff-nav-ingredients", "package", Sage)),
    only_for(ManageBakeDays, entry(70, "/staff/locations", "staff-nav-locations", "map-pin", Mint)),
    only_for(Production, entry(15, "/staff/logboek", "logboek-title", "notebook-text", Taupe)),
    only_for(Settings, entry(115, "/staff/operations", "ops-title", "inbox", Accent::None)),
    only_for(ViewOrders, entry(20, "/staff/orders", "staff-nav-orders", "receipt", Blue)),
    only_for(Permission::PickupList, entry(21, "/staff/pickups", "vandaag-pickups", "clipboard-list", Blue)),
    only_for(Polls, entry(90, "/staff/polls", "staff-nav-polls", "vote", Butter)),
    only_for(EditAllergens, entry(40, "/staff/products", "staff-nav-products", "croissant", Cocoa)),
    only_for(Production, entry(60, "/staff/recipes", "staff-nav-recipes", "book-open", Peach)),
    only_for(ViewReports, entry(110, "/staff/reports", "reports-title", "chart-column", Accent::None)),
    only_for(Settings, entry(120, "/staff/settings", "staff-nav-settings", "settings", Accent::None)),
];

/// The entries in menu order.
pub fn grouped(mut entries: Vec<Entry>) -> Vec<Entry> {
    let group = |entry: &Entry| match entry.path {
        "/staff" => 0,
        "/staff/bake-days" | "/staff/orders" | "/staff/pickups" => 1,
        "/staff/products" | "/staff/ingredients" | "/staff/recipes" | "/staff/logboek" => 2,
        "/staff/customers" | "/staff/business-accounts" => 3,
        "/staff/charities" | "/staff/reports" => 4,
        _ => 5,
    };
    entries.sort_by_key(group);
    let headings = [
        "",
        "staff-nav-bake-days",
        "staff-group-bakery",
        "staff-nav-customers",
        "staff-group-impact",
        "staff-more",
    ];
    let mut previous = None;
    for entry in &mut entries {
        let index = group(entry);
        if previous != Some(index) {
            entry.group = headings[index];
            previous = Some(index);
        }
    }
    entries
}

pub fn entries() -> Vec<Entry> {
    let mut entries = ENTRIES.to_vec();
    entries.sort_by_key(|entry| entry.order);
    entries
}

/// The entries in menu order that `role` may open; without a role, those open to all.
pub fn entries_for(role: Option<Role>) -> Vec<Entry> {
    let mut entries = entries();
    entries.retain(|entry| {
        entry
            .permission
            .is_none_or(|permission| role.is_some_and(|role| role.can(permission)))
    });
    entries
}

/// The "More" page: on a phone, the sections that are not in the bottom bar.
pub const MORE_PATH: &str = "/staff/menu";

/// The sections in the bottom bar on a phone, which a baker opens on a bake or pickup day.
const BAR: [&str; 4] = [
    "/staff",
    "/staff/bake-days",
    "/staff/orders",
    "/staff/recipes",
];

fn in_bar(role: Option<Role>, path: &str) -> bool {
    BAR.contains(&path) || (role == Some(Role::Counter) && path == "/staff/pickups")
}

pub fn bar_for(role: Option<Role>) -> Vec<Entry> {
    let mut entries = entries_for(role);
    entries.retain(|entry| in_bar(role, entry.path));
    entries
}

/// The entries `role` may open that are not in the bottom bar, in menu order.
pub fn more_for(role: Option<Role>) -> Vec<Entry> {
    let mut entries = entries_for(role);
    entries.retain(|entry| !in_bar(role, entry.path));
    entries
}

/// The pages outside the menu that a phone reaches through "More".
const MORE_PAGES: [&str; 3] = ["/staff/name", "/staff/passkeys", "/staff/zoeken"];

/// Whether `path` is "More", a page it links to, or in a section the bottom bar leaves to it.
#[cfg(test)]
fn under_more(path: &str) -> bool {
    under_more_for(None, path)
}

pub fn under_more_for(role: Option<Role>, path: &str) -> bool {
    path == MORE_PATH
        || MORE_PAGES.iter().any(|page| {
            path.strip_prefix(page)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        || current(path).is_some_and(|entry| !in_bar(role, entry))
}

/// The entry whose section holds `path`: the longest entry path that equals it or is a
/// parent of it, so `/staff` marks only the staff home.
pub fn current(path: &str) -> Option<&'static str> {
    section(path).map(|entry| entry.path)
}

/// The accent of the section that holds `path`; black outside the menu.
pub fn accent(path: &str) -> Accent {
    section(path).map_or(Accent::None, |entry| entry.accent)
}

fn section(path: &str) -> Option<&'static Entry> {
    ENTRIES
        .iter()
        .filter(|entry| {
            path == entry.path
                || (entry.path != "/staff"
                    && path
                        .strip_prefix(entry.path)
                        .is_some_and(|rest| rest.starts_with('/')))
        })
        .max_by_key(|entry| entry.path.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_is_sorted_by_path_and_orders_are_unique() {
        assert!(ENTRIES.is_sorted_by_key(|entry| entry.path));
        let orders: Vec<u16> = entries().iter().map(|entry| entry.order).collect();
        assert!(
            orders.windows(2).all(|pair| pair[0] < pair[1]),
            "{orders:?}"
        );
    }

    #[test]
    fn the_current_entry_is_the_section_of_the_path() {
        assert_eq!(current("/staff"), Some("/staff"));
        assert_eq!(current("/staff/bake-days"), Some("/staff/bake-days"));
        assert_eq!(
            current("/staff/bake-days/7/batches/2"),
            Some("/staff/bake-days")
        );
        assert_eq!(current("/staff/reports/donations"), Some("/staff/reports"));
        assert_eq!(current("/staff/bake-daysx"), None);
        assert_eq!(current("/staff/login"), None);
        assert_eq!(current("/drops/1"), None);
    }

    #[test]
    fn every_entry_has_a_known_icon_of_its_own() {
        let mut icons: Vec<&str> = ENTRIES.iter().map(|entry| entry.icon).collect();
        for icon in &icons {
            assert!(crate::icons::Icon::named(icon).is_ok(), "{icon}");
        }
        icons.sort_unstable();
        icons.dedup();
        assert_eq!(icons.len(), ENTRIES.len(), "two entries share an icon");
    }

    #[test]
    fn entries_with_a_permission_show_only_to_roles_that_have_it() {
        let paths =
            |role| -> Vec<&str> { entries_for(role).iter().map(|entry| entry.path).collect() };
        assert!(paths(Some(Role::Owner)).contains(&"/staff/logboek"));
        assert!(paths(Some(Role::Baker)).contains(&"/staff/logboek"));
        assert!(!paths(Some(Role::Counter)).contains(&"/staff/logboek"));
        assert!(!paths(None).contains(&"/staff/logboek"));
        assert_eq!(paths(Some(Role::Owner)).len(), ENTRIES.len());
        assert!(!paths(Some(Role::Counter)).contains(&"/staff/recipes"));
    }

    /// The map in ADR 0055.
    #[test]
    fn sections_have_the_accents_of_the_adr() {
        for (path, expected) in [
            ("/staff", "none"),
            ("/staff/bake-days", "terracotta"),
            ("/staff/bake-days/3/batches/1", "terracotta"),
            ("/staff/bake-days/3/production", "terracotta"),
            ("/staff/recipes/2/versions/1/edit", "peach"),
            ("/staff/ingredients/4", "sage"),
            ("/staff/costing/products/1", "sage"),
            ("/staff/products/new", "cocoa"),
            ("/staff/orders/9", "blue"),
            ("/staff/customers", "lilac"),
            ("/staff/business-accounts/1/invoice", "lilac"),
            ("/staff/charities/1", "butter"),
            ("/staff/polls/new", "butter"),
            ("/staff/locations/2", "mint"),
            ("/staff/logboek/2026-11-30", "taupe"),
            ("/staff/reports/sales", "none"),
            ("/staff/settings", "none"),
            ("/staff/login", "none"),
        ] {
            assert_eq!(accent(path).name(), expected, "{path}");
        }
    }

    #[test]
    fn every_accent_has_a_unique_name_and_its_tokens() {
        let tokens = crate::assets::TOKENS_CSS;
        for accent in Accent::ALL {
            let name = accent.name();
            let same = Accent::ALL.iter().filter(|a| a.name() == name).count();
            assert_eq!(same, 1, "{name}");
            if accent != Accent::None {
                for part in ["bg", "text"] {
                    let token = format!("--color-section-{name}-{part}:");
                    assert!(tokens.contains(&token), "{token} missing");
                }
            }
        }
    }

    #[test]
    fn the_bar_and_more_split_the_menu_of_every_role() {
        let paths =
            |entries: Vec<Entry>| -> Vec<&str> { entries.iter().map(|entry| entry.path).collect() };
        assert_eq!(
            paths(bar_for(Some(Role::Owner))),
            [
                "/staff",
                "/staff/bake-days",
                "/staff/orders",
                "/staff/recipes"
            ]
        );
        for role in [
            None,
            Some(Role::Owner),
            Some(Role::Baker),
            Some(Role::Counter),
        ] {
            let bar = paths(bar_for(role));
            let more = paths(more_for(role));
            assert!(
                bar.iter().all(|path| BAR.contains(path)
                    || (role == Some(Role::Counter) && *path == "/staff/pickups")),
                "{role:?}"
            );
            assert!(bar.iter().all(|path| !more.contains(path)), "{role:?}");
            let mut both = [bar, more].concat();
            both.sort_unstable();
            let mut all = paths(entries_for(role));
            all.sort_unstable();
            assert_eq!(both, all, "{role:?}");
        }
        assert!(!paths(more_for(Some(Role::Counter))).contains(&"/staff/logboek"));
    }

    #[test]
    fn more_is_current_on_its_page_and_the_sections_it_lists() {
        assert!(under_more(MORE_PATH));
        assert!(under_more("/staff/settings"));
        assert!(under_more("/staff/logboek/2026-11-30"));
        assert!(!under_more("/staff"));
        assert!(!under_more("/staff/bake-days/3/pickup-list"));
        assert!(!under_more("/staff/recipes/2"));
        assert!(under_more("/staff/name"));
        assert!(under_more("/staff/passkeys"));
        assert!(!under_more("/staff/named"));
    }
}
