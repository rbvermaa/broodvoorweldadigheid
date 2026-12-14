//! What the component macros in templates/components/ take. Text fields hold display text
//! (already translated, or user data); the templates escape it.

pub struct SelectOption {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

pub struct Product {
    pub details: Option<ProductDetails>,
    /// The catalog id: the tile's anchor and the ids htmx swaps.
    pub id: i64,
    pub name: String,
    pub description: String,
    pub price_cents: i64,
    /// The customer chooses the price (F4b); `price_cents` is then the suggested price.
    pub pay_what_you_want: bool,
    /// `None` until the baker has approved the allergen data; the tile then says so.
    pub allergens: Option<ApprovedAllergens>,
    pub sold_out: bool,
    /// Pieces left, shown when the product has a limit.
    pub remaining: Option<i64>,
    /// The add-to-cart form; `None` shows the button disabled.
    pub order: Option<ProductOrder>,
    /// What the last change to this product in the cart did, shown next to its button.
    pub feedback: Option<Message>,
}

pub struct ProductDetails {
    pub style: catalog::showcase::Showcase,
    pub variant: bool,
    pub weight: i64,
    pub photos: String,
    pub order_href: String,
    pub waitlist_href: Option<String>,
}

/// Allergen data the baker approved (spec: allergen approval flow): the product's own
/// and the kitchen-wide may-contain list. Only [`ApprovedAllergens::from_catalog`] builds
/// it for the shop, so an unapproved declaration can never reach a tile.
pub struct ApprovedAllergens {
    contains: Vec<&'static str>,
    may_contain: Vec<&'static str>,
    ingredients: Vec<ListedIngredient>,
}

/// One entry of an ingredient list; an `emphasised` one holds an allergen and is bold.
/// A compound ingredient has its own ingredients in `parts`, shown in brackets.
pub struct ListedIngredient {
    pub name: String,
    pub emphasised: bool,
    pub parts: Vec<ListedIngredient>,
}

fn listed_one(item: &catalog::ListedIngredient) -> ListedIngredient {
    ListedIngredient {
        name: item.name.clone(),
        emphasised: item.emphasised,
        parts: item.parts.iter().map(listed_one).collect(),
    }
}

pub fn listed(list: &catalog::IngredientList) -> Vec<ListedIngredient> {
    list.0.iter().map(listed_one).collect()
}

/// Hand-entered text as one plain entry; nothing when it is empty.
fn plain(text: String) -> Vec<ListedIngredient> {
    if text.is_empty() {
        return Vec::new();
    }
    vec![ListedIngredient {
        name: text,
        emphasised: false,
        parts: Vec::new(),
    }]
}

impl ApprovedAllergens {
    pub fn from_catalog(
        product: &catalog::Product,
        kitchen: &catalog::KitchenMayContain,
    ) -> Option<Self> {
        product.published_allergens(kitchen).map(|shown| Self {
            contains: shown.contains.iter().map(|a| a.code()).collect(),
            may_contain: shown.may_contain.iter().map(|a| a.code()).collect(),
            ingredients: product
                .ingredient_list
                .as_ref()
                .map_or_else(|| plain(shown.ingredient_text), listed),
        })
    }

    /// Example data for the component gallery.
    pub(crate) fn example(
        contains: Vec<&'static str>,
        may_contain: Vec<&'static str>,
        ingredients: String,
    ) -> Self {
        Self {
            contains,
            may_contain,
            ingredients: plain(ingredients),
        }
    }

    pub fn contains(&self) -> &[&'static str] {
        &self.contains
    }

    pub fn may_contain(&self) -> &[&'static str] {
        &self.may_contain
    }

    pub fn ingredients(&self) -> &[ListedIngredient] {
        &self.ingredients
    }
}

/// The add-to-cart form of a product tile. Field names carry the product id, so every
/// tile on a page has its own field ids.
pub struct ProductOrder {
    pub action: String,
    pub product_id: i64,
    pub qty: String,
    /// For pay what you want (F4b): the chosen price field.
    pub price: Option<PriceChoice>,
    pub error: String,
    /// The pieces of it in the cart; the button then updates the amount.
    pub in_cart: Option<i64>,
    /// The "Gesneden" checkbox, ticked or not; `None` for a product the baker does not
    /// slice.
    pub sliced: Option<bool>,
}

pub struct PriceChoice {
    pub value: String,
    /// Suggested price, minimum and maximum, as display text.
    pub hint: String,
}

pub struct PickupWindow {
    pub value: String,
    pub day: String,
    pub time: String,
    pub place: String,
    /// `None` when the window has no order limit.
    pub places_left: Option<i64>,
    pub selected: bool,
}

impl PickupWindow {
    pub fn is_full(&self) -> bool {
        self.places_left.is_some_and(|n| n <= 0)
    }
}

/// A chip in a detail page's header (ADR 0056); `tone` as in the `pill` macro.
pub struct Pill {
    pub text: String,
    pub tone: &'static str,
}

/// The `inline_delete` macro (ADR 0056): a link that asks first, in place.
pub struct InlineDelete {
    pub label: String,
    /// Where "Ja" posts.
    pub action: String,
    /// The page with the question open, and without it.
    pub ask_href: String,
    pub cancel_href: String,
    pub confirming: bool,
    /// Why it cannot be deleted; shown instead of the link.
    pub refused: Vec<String>,
}

pub struct Table {
    /// Unique on the page; the caption gets the id `{id}-caption`.
    pub id: String,
    pub caption: String,
    pub head: Vec<Cell>,
    pub rows: Vec<Vec<Cell>>,
}

impl Table {
    /// Whether a cell in `row` links to `href`: the row a save came from (ADR 0052).
    pub fn links_to(&self, row: &[Cell], href: &str) -> bool {
        !href.is_empty() && row.iter().any(|cell| cell.href.as_deref() == Some(href))
    }

    /// The text of the first cell in a row that links to `href`.
    pub fn name_of(&self, href: &str) -> Option<&str> {
        self.rows
            .iter()
            .flatten()
            .find(|cell| cell.href.as_deref() == Some(href))
            .map(|cell| cell.text.as_str())
    }

    /// Whether the column at `index` hides on a phone: its head cell is secondary.
    pub fn secondary(&self, index: &usize) -> bool {
        self.head.get(*index).is_some_and(|cell| cell.secondary)
    }
}

pub struct Cell {
    pub text: String,
    /// Right-aligned with tabular figures: amounts and counts.
    pub numeric: bool,
    /// Makes the text a link to this path.
    pub href: Option<String>,
    /// Shown in the muted style: a placeholder, not data.
    pub muted: bool,
    /// A 2px status line on the left of the row (back office, ADR 0055). Set it on the
    /// first cell, which must not be numeric.
    pub edge: Option<Tone>,
    /// Shown as a pill in this tone; `None`: neutral. Only with `pill`.
    pub tone: Option<Tone>,
    pub pill: bool,
    /// Kept on one line, for dates.
    pub nowrap: bool,
    /// On a head cell: the column hides on a phone, so the key columns fit.
    pub secondary: bool,
}

/// The status colours of the back office: pills, table row edges and alerts (ADR 0055).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Alert,
}

impl Tone {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Alert => "alert",
        }
    }
}

impl Cell {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            numeric: false,
            href: None,
            muted: false,
            edge: None,
            tone: None,
            pill: false,
            nowrap: false,
            secondary: false,
        }
    }

    pub fn number(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            numeric: true,
            href: None,
            muted: false,
            edge: None,
            tone: None,
            pill: false,
            nowrap: false,
            secondary: false,
        }
    }

    pub fn link(text: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            numeric: false,
            href: Some(href.into()),
            muted: false,
            edge: None,
            tone: None,
            pill: false,
            nowrap: false,
            secondary: false,
        }
    }

    pub fn muted(text: impl Into<String>) -> Self {
        Self {
            muted: true,
            ..Self::text(text)
        }
    }

    /// A date in a table cell, such as `5 Dec 2026` (ADR 0060); it does not wrap.
    pub fn date(text: impl Into<String>) -> Self {
        Self {
            nowrap: true,
            ..Self::text(text)
        }
    }

    /// For a head cell: the column hides on a phone.
    #[must_use]
    pub fn secondary(self) -> Self {
        Self {
            secondary: true,
            ..self
        }
    }

    #[must_use]
    pub fn with_edge(self, tone: Tone) -> Self {
        Self {
            edge: Some(tone),
            ..self
        }
    }

    /// The tone of the edge, or empty.
    pub fn edge_name(&self) -> &'static str {
        self.edge.map_or("", Tone::name)
    }

    /// A small status label (ADR 0055); `None` for a neutral one.
    pub fn pill(text: impl Into<String>, tone: Option<Tone>) -> Self {
        Self {
            tone,
            pill: true,
            ..Self::text(text)
        }
    }

    /// The tone of the pill, or empty.
    pub fn tone_name(&self) -> &'static str {
        self.tone.map_or("", Tone::name)
    }
}

impl Product {
    #[must_use]
    pub fn waitlist_href(&self) -> Option<&str> {
        self.details.as_ref()?.waitlist_href.as_deref()
    }

    /// The `max` of the amount field: the pieces left, up to the most one order can take.
    pub fn max_qty(&self) -> String {
        let most = i64::from(orders::limits::SHOP_MAX_QTY);
        self.remaining.map_or(most, |n| n.min(most)).to_string()
    }
}

impl ProductOrder {
    pub fn qty_name(&self) -> String {
        format!("aantal-{}", self.product_id)
    }

    pub fn price_name(&self) -> String {
        format!("prijs-{}", self.product_id)
    }

    pub fn sliced_name(&self) -> String {
        format!("gesneden-{}", self.product_id)
    }

    pub fn button_id(&self) -> String {
        format!("knop-{}", self.product_id)
    }
}

/// One drop on the calendar (F1a). Text fields are display text; `datetime` fields are
/// for `<time datetime>`.
#[derive(Default)]
pub struct Drop {
    /// The day of the first pickup moment, for the list: `za 12 dec`, with the year when it
    /// is not this year.
    pub date: String,
    /// `Bread Drop zaterdag 12 december 2026`
    pub heading: String,
    /// `zaterdag 12 december 2026`
    pub day: String,
    pub datetime: String,
    /// Only a status the customer can act on; a planned drop has none.
    pub status: Option<DropStatus>,
    /// By start time; never empty for a drop on the calendar.
    pub pickups: Vec<DropPickup>,
    /// Until when, or from when, ordering is possible; `None` once it is over.
    pub ordering: Option<DropOrdering>,
    /// The bestel-deadline, for the list; `None` once ordering is over.
    pub deadline: Option<DropMoment>,
    /// `Bestellen tot` for an open drop, `Bestel-deadline` before it opens; for the list.
    pub deadline_label: String,
    /// `bestellen kan vanaf ma 2 nov 09:00` when ordering opens later, for the list; else empty.
    pub opens: String,
    /// `None` for a normal sale (F4c).
    pub charity: Option<DropCharity>,
    /// The drop's page; empty for none.
    pub link: String,
}

pub struct DropStatus {
    pub text: String,
    /// Open for orders: the status is highlighted.
    pub open: bool,
}

pub struct DropPickup {
    /// `za 12 dec 11:00–12:00`, with the year when it is not this year.
    pub when: String,
    pub datetime: String,
    pub location: String,
    pub address: String,
}

pub struct DropOrdering {
    /// `Bestellen tot`, for the drop page.
    pub label: String,
    /// `do 10 dec 20:00`
    pub when: String,
    pub datetime: String,
}

pub struct DropMoment {
    /// `do 10 dec 20:00`
    pub when: String,
    pub datetime: String,
}

pub struct DropCharity {
    pub name: String,
    pub description: String,
    /// An http(s) link to the charity; empty for none.
    pub url: String,
}

pub struct Cart {
    /// Where the remove buttons post.
    pub action: String,
    pub lines: Table,
    /// The same lines for the checkout summary.
    pub summary: Vec<SummaryLine>,
    pub total_cents: i64,
    pub removes: Vec<CartRemove>,
    pub slices: Vec<CartSlice>,
    /// The checkout page; empty hides the button.
    pub checkout: String,
    pub message: Option<Message>,
}

/// One line of an order summary, as display text: `2 × Landbrood` and its amount.
pub struct SummaryLine {
    pub text: String,
    pub amount: String,
}

/// A charity on the public donation page with what was raised for it, as display text.
pub struct CharityCard {
    pub name: String,
    pub description: String,
    pub amount: String,
}

/// One of the customer's own orders in "Mijn bestellingen", as display text.
pub struct OrderRow {
    pub number: String,
    /// The order's status page.
    pub href: String,
    pub date: String,
    pub status: String,
    /// As in the `pill` macro.
    pub tone: &'static str,
    pub total: String,
    /// "Bestel opnieuw" on each open drop that bakes one of its breads.
    pub again: Vec<AgainLink>,
}

pub struct AgainLink {
    pub href: String,
    pub text: String,
}

/// "Bestel hetzelfde" above the menu of an open drop: the last order, and the form that
/// fills the basket with it.
pub struct Again {
    pub action: String,
    /// The earlier order's id; the server checks again whose it is.
    pub order: i64,
    pub summary: String,
    pub hint: String,
}

pub struct CartRemove {
    pub product_id: i64,
    pub label: String,
}

/// The "gesneden" box of a basket line whose product the baker slices.
pub struct CartSlice {
    pub product_id: i64,
    pub sliced: bool,
    pub label: String,
}

impl CartSlice {
    /// Not `gesneden-N`: the product's card on the same page has that box.
    pub fn name(&self) -> String {
        format!("mandje-gesneden-{}", self.product_id)
    }
}

pub struct Message {
    /// info, success, warning or error, as in the alert component.
    pub kind: &'static str,
    pub text: String,
}

/// A horizontal bar chart drawn as SVG on the server, each label above its bar so long
/// Dutch names have the full width. Coordinates are in the SVG's own units; the
/// stylesheet scales it to the page width.
pub struct BarChart {
    /// Unique on the page; the title gets the id `{id}-title`.
    pub id: String,
    pub caption: String,
    pub height: u32,
    pub bars: Vec<Bar>,
}

pub struct Bar {
    pub label: String,
    pub value: String,
    /// Baseline of the label.
    pub label_y: u32,
    /// Top of the bar.
    pub y: u32,
    /// Baseline of the value text beside the bar.
    pub value_y: u32,
    pub width: u32,
    pub value_x: u32,
}

impl BarChart {
    const MAX_BAR: u32 = 480;
    const ROW: u32 = 60;
    const GAP: u32 = 8;

    /// One bar per `(label, amount, value text)`. The longest bar is the largest amount;
    /// a negative amount draws no bar.
    pub fn new(
        id: impl Into<String>,
        caption: impl Into<String>,
        items: Vec<(String, i64, String)>,
    ) -> Self {
        let max = items.iter().map(|(_, n, _)| *n).max().unwrap_or(0).max(1);
        let bars = (0_u32..)
            .zip(items)
            .map(|(i, (label, amount, value))| {
                let scaled =
                    i128::from(amount.max(0)) * i128::from(Self::MAX_BAR) / i128::from(max);
                let width = u32::try_from(scaled).unwrap_or(Self::MAX_BAR);
                let top = i * Self::ROW;
                Bar {
                    label,
                    value,
                    label_y: top + 18,
                    y: top + 26,
                    value_y: top + 44,
                    width,
                    value_x: width + Self::GAP,
                }
            })
            .collect::<Vec<_>>();
        let rows = u32::try_from(bars.len()).unwrap_or(u32::MAX).max(1);
        Self {
            id: id.into(),
            caption: caption.into(),
            height: rows.saturating_mul(Self::ROW),
            bars,
        }
    }
}

/// One bar split into parts of a whole, such as a cost by ingredient group, drawn as SVG on
/// the server. The legend gives each part as text, so colour is not the only cue.
pub struct StackedBar {
    pub parts: Vec<StackPart>,
}

pub struct StackPart {
    /// Picks the colour: flour, water, starter or other.
    pub key: &'static str,
    /// The legend line, with the value.
    pub text: String,
    /// Left edge and width in percent of the bar, with one decimal (`37.5`).
    pub x: String,
    pub width: String,
}

impl StackedBar {
    /// One part per `(key, amount, legend text)`, as wide as its share of the total; a
    /// negative amount counts as 0. The parts end exactly at 100.
    pub fn new(items: Vec<(&'static str, i64, String)>) -> Self {
        let total: i128 = items.iter().map(|(_, n, _)| i128::from((*n).max(0))).sum();
        let mut sum = 0_i128;
        let mut end = 0_i128;
        let parts = items
            .into_iter()
            .map(|(key, amount, text)| {
                let start = end;
                sum += i128::from(amount.max(0));
                end = if total == 0 {
                    0
                } else {
                    (sum * 2000 + total) / (2 * total)
                };
                StackPart {
                    key,
                    text,
                    x: tenths(start),
                    width: tenths(end - start),
                }
            })
            .collect();
        Self { parts }
    }
}

fn tenths(value: i128) -> String {
    format!("{}.{}", value / 10, value % 10)
}

/// A customer's note to the baker as lines, for the `note` macro; empty for no note.
pub fn note_lines(note: Option<&str>) -> Vec<String> {
    note.map(|note| note.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{BarChart, StackedBar};

    #[test]
    fn stacked_parts_end_at_a_hundred() {
        let bar = StackedBar::new(vec![
            ("flour", 50, "Bloem".into()),
            ("water", 15, "Water".into()),
            ("other", 0, "Overig".into()),
            ("starter", -3, "Desem".into()),
        ]);
        let spans: Vec<(&str, &str)> = bar
            .parts
            .iter()
            .map(|p| (p.x.as_str(), p.width.as_str()))
            .collect();
        assert_eq!(
            spans,
            [
                ("0.0", "76.9"),
                ("76.9", "23.1"),
                ("100.0", "0.0"),
                ("100.0", "0.0")
            ]
        );
        let none = StackedBar::new(vec![("flour", 0, "Bloem".into())]);
        assert_eq!(
            (none.parts[0].x.as_str(), none.parts[0].width.as_str()),
            ("0.0", "0.0")
        );
    }

    #[test]
    fn bars_scale_to_the_largest_amount() {
        let chart = BarChart::new(
            "c",
            "Giften",
            vec![
                ("jan".into(), 400, "€ 4".into()),
                ("feb".into(), 100, "€ 1".into()),
                ("mrt".into(), -50, "€ -0,50".into()),
            ],
        );
        let widths: Vec<u32> = chart.bars.iter().map(|b| b.width).collect();
        assert_eq!(widths, [480, 120, 0]);
        assert_eq!(chart.height, 180);
        let second = &chart.bars[1];
        assert_eq!((second.label_y, second.y, second.value_y), (78, 86, 104));
        assert_eq!(chart.bars[0].value_x, 488);
    }

    #[test]
    fn an_empty_chart_keeps_one_row() {
        let chart = BarChart::new("c", "Giften", Vec::new());
        assert!(chart.bars.is_empty());
        assert_eq!(chart.height, 60);
    }
}
