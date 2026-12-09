//! What customers paid per piece, per product and per Bread Drop, and the money of one
//! drop (F11, ADR 0067).

use std::collections::BTreeMap;

use domain::{BakeDayId, Line, Money, ProductId};
use i18n::Translator;
use jiff::civil::Date;
use sqlx::PgConnection;

use crate::csv_out::{self, Csv};
use crate::donations::{self, DropDonations};
use crate::facts::{self, FactLine, OrderFact, Selection};
use crate::{Error, Period};

fn average(total: Money, pieces: u64) -> Money {
    if pieces == 0 {
        return Money::ZERO;
    }
    let total = i128::from(total.cents());
    let pieces = i128::from(pieces);
    let rounded = (2 * total.abs() + pieces) / (2 * pieces) * total.signum();
    Money::from_cents(i64::try_from(rounded).unwrap_or(i64::MAX))
}

/// The lines of one product that customers paid for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductPaid {
    pub product_id: ProductId,
    pub product_name: String,
    pub pieces: u64,
    pub paid: Money,
    /// The lowest and highest price paid for one piece.
    pub lowest: Money,
    pub highest: Money,
    /// Pieces on pay-what-you-want lines, and their suggested prices added up.
    pub suggested_pieces: u64,
    pub suggested: Money,
}

impl ProductPaid {
    fn new(line: &FactLine) -> Self {
        Self {
            product_id: line.product_id,
            product_name: line.product_name.clone(),
            pieces: 0,
            paid: Money::ZERO,
            lowest: line.unit_price,
            highest: line.unit_price,
            suggested_pieces: 0,
            suggested: Money::ZERO,
        }
    }

    fn add(&mut self, line: &FactLine) -> Result<(), Error> {
        self.pieces += u64::from(line.qty);
        self.paid = self.paid.checked_add(line.line().total()?)?;
        self.lowest = self.lowest.min(line.unit_price);
        self.highest = self.highest.max(line.unit_price);
        if let Some(suggested) = line.suggested_price {
            self.suggested_pieces += u64::from(line.qty);
            self.suggested = self
                .suggested
                .checked_add(suggested.checked_mul(line.qty)?)?;
        }
        Ok(())
    }

    /// Paid per piece, weighted by pieces, rounded half-up to whole cents.
    #[must_use]
    pub fn average_paid(&self) -> Money {
        average(self.paid, self.pieces)
    }

    /// Suggested price per pay-what-you-want piece, rounded half-up to whole cents;
    /// `None` for a product sold at a fixed price only.
    #[must_use]
    pub fn average_suggested(&self) -> Option<Money> {
        (self.suggested_pieces > 0).then(|| average(self.suggested, self.suggested_pieces))
    }
}

/// One Bread Drop's products.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropPaid {
    pub bake_day_id: BakeDayId,
    pub date: Date,
    pub products: Vec<ProductPaid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AveragePaidReport {
    pub period: Period,
    /// Over every drop in the period, by product name.
    pub products: Vec<ProductPaid>,
    /// Only drops with something paid, oldest first.
    pub drops: Vec<DropPaid>,
}

/// Whether an order's prices say what a customer chose to pay: not for an order on
/// account, which pays an agreed price, and not for an order refunded in full, which
/// paid nothing. A partly refunded order counts at the prices on its lines, because a
/// refund is an amount on the order, not on a line (ADR 0067).
fn chosen_prices(order: &OrderFact) -> Result<bool, Error> {
    if order.on_account {
        return Ok(false);
    }
    Ok(order.refunded <= Money::ZERO || order.refunded < gross(&order.lines())?)
}

fn gross(lines: &[Line]) -> Result<Money, Error> {
    lines
        .iter()
        .try_fold(Money::ZERO, |sum, line| Ok(sum.checked_add(line.total()?)?))
}

fn sorted(products: BTreeMap<ProductId, ProductPaid>) -> Vec<ProductPaid> {
    let mut products: Vec<ProductPaid> = products.into_values().collect();
    products.sort_by(|a, b| {
        a.product_name
            .cmp(&b.product_name)
            .then(a.product_id.cmp(&b.product_id))
    });
    products
}

fn add_lines(
    products: &mut BTreeMap<ProductId, ProductPaid>,
    order: &OrderFact,
) -> Result<(), Error> {
    for line in order.lines.iter().filter(|line| line.qty > 0) {
        products
            .entry(line.product_id)
            .or_insert_with(|| ProductPaid::new(line))
            .add(line)?;
    }
    Ok(())
}

pub(crate) fn per_product<'a>(
    orders: impl IntoIterator<Item = &'a OrderFact>,
) -> Result<Vec<ProductPaid>, Error> {
    let mut products = BTreeMap::new();
    for order in orders {
        if chosen_prices(order)? {
            add_lines(&mut products, order)?;
        }
    }
    Ok(sorted(products))
}

/// The products of `per_product` with at least one pay-what-you-want line.
pub(crate) fn pay_what_you_want<'a>(
    orders: impl IntoIterator<Item = &'a OrderFact>,
) -> Result<Vec<ProductPaid>, Error> {
    let mut products = per_product(orders)?;
    products.retain(|product| product.suggested_pieces > 0);
    Ok(products)
}

pub(crate) fn build(orders: &[OrderFact], period: Period) -> Result<AveragePaidReport, Error> {
    let in_period: Vec<OrderFact> = orders
        .iter()
        .filter(|order| period.contains(order.drop_date))
        .cloned()
        .collect();
    let mut drops: BTreeMap<(Date, BakeDayId), BTreeMap<ProductId, ProductPaid>> = BTreeMap::new();
    for order in &in_period {
        if chosen_prices(order)? {
            let products = drops
                .entry((order.drop_date, order.bake_day_id))
                .or_default();
            add_lines(products, order)?;
        }
    }
    Ok(AveragePaidReport {
        period,
        products: per_product(&in_period)?,
        drops: drops
            .into_iter()
            .map(|((date, bake_day_id), products)| DropPaid {
                bake_day_id,
                date,
                products: sorted(products),
            })
            .filter(|drop| !drop.products.is_empty())
            .collect(),
    })
}

/// What customers paid per piece on Bread Drops dated in `period`, with or without a
/// charity. The orders are the ones the sales report counts, without orders on account
/// and orders refunded in full.
///
/// # Errors
/// [`Error::Db`], [`Error::Corrupt`] or [`Error::Money`].
pub async fn report(conn: &mut PgConnection, period: Period) -> Result<AveragePaidReport, Error> {
    let orders = facts::orders(
        conn,
        Selection::Drops {
            from: period.from(),
            to: period.to(),
        },
    )
    .await?;
    build(&orders, period)
}

/// The money of one Bread Drop, from the orders the sales report counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropMoney {
    pub orders: u32,
    /// Every order's lines including BTW, before refunds; orders on account included.
    pub sales: Money,
    /// The part of `sales` ordered on account.
    pub on_account: Money,
    /// Refunds as the sales report takes them off: never more than an order's lines.
    pub refunds: Money,
    /// The drop's row in the donations report; `None` for a drop without a charity or
    /// without donations.
    pub donations: Option<DropDonations>,
}

impl DropMoney {
    /// Sales minus refunds: what the sales report shows including BTW.
    ///
    /// # Errors
    /// [`Error::Money`].
    pub fn net(&self) -> Result<Money, Error> {
        Ok(self.sales.checked_sub(self.refunds)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropSummary {
    pub products: Vec<ProductPaid>,
    pub money: DropMoney,
}

pub(crate) fn drop_money(
    orders: &[OrderFact],
    donations: Option<DropDonations>,
) -> Result<DropMoney, Error> {
    let mut money = DropMoney {
        orders: u32::try_from(orders.len()).map_err(|_| Error::Corrupt("orders".into()))?,
        sales: Money::ZERO,
        on_account: Money::ZERO,
        refunds: Money::ZERO,
        donations,
    };
    for order in orders {
        let sold = gross(&order.lines())?;
        let kept = gross(&order.net_lines()?.0)?;
        money.sales = money.sales.checked_add(sold)?;
        money.refunds = money.refunds.checked_add(sold.checked_sub(kept)?)?;
        if order.on_account {
            money.on_account = money.on_account.checked_add(sold)?;
        }
    }
    Ok(money)
}

/// Average paid per product and the money of the Bread Drop `bake_day_id` on `date`.
///
/// # Errors
/// [`Error::Db`], [`Error::Corrupt`] or [`Error::Money`].
pub async fn for_drop(
    conn: &mut PgConnection,
    bake_day_id: BakeDayId,
    date: Date,
) -> Result<DropSummary, Error> {
    let orders = facts::orders(conn, Selection::Drop(bake_day_id)).await?;
    let donations = donations::drops(conn, Period::new(date, date)?)
        .await?
        .into_iter()
        .find(|drop| drop.bake_day_id == bake_day_id);
    Ok(DropSummary {
        products: per_product(&orders)?,
        money: drop_money(&orders, donations)?,
    })
}

const PRODUCT_COLUMNS: [&str; 6] = [
    "report-col-product",
    "report-col-pieces",
    "report-col-average-paid",
    "report-col-average-suggested",
    "report-col-lowest-paid",
    "report-col-highest-paid",
];

fn product_fields(product: &ProductPaid) -> [String; 6] {
    [
        csv_out::text(&product.product_name),
        product.pieces.to_string(),
        csv_out::amount(product.average_paid()),
        product
            .average_suggested()
            .map(csv_out::amount)
            .unwrap_or_default(),
        csv_out::amount(product.lowest),
        csv_out::amount(product.highest),
    ]
}

/// One row per product over the whole period.
///
/// # Errors
/// [`Error::I18n`] for a missing column name, [`Error::Csv`].
pub fn csv(report: &AveragePaidReport, t: &Translator) -> Result<String, Error> {
    let mut out = Csv::new(t, &PRODUCT_COLUMNS)?;
    for product in &report.products {
        out.row(&product_fields(product))?;
    }
    out.finish()
}

/// One row per Bread Drop and product.
///
/// # Errors
/// [`Error::I18n`] for a missing column name, [`Error::Csv`].
pub fn drops_csv(report: &AveragePaidReport, t: &Translator) -> Result<String, Error> {
    let mut columns = vec!["report-col-drop-date"];
    columns.extend(PRODUCT_COLUMNS);
    let mut out = Csv::new(t, &columns)?;
    for drop in &report.drops {
        for product in &drop.products {
            let mut fields = vec![csv_out::date(drop.date)];
            fields.extend(product_fields(product));
            out.row(&fields)?;
        }
    }
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{OrderId, VatRate};
    use jiff::civil::date;
    use orders::OrderNumber;

    fn line(product: i64, price: i64, qty: u32, suggested: Option<i64>) -> FactLine {
        FactLine {
            product_id: ProductId::new(product),
            product_name: match product {
                1 => "Desem",
                2 => "Donatiebrood",
                _ => "Appeltaart",
            }
            .into(),
            qty,
            unit_price: Money::from_cents(price),
            suggested_price: suggested.map(Money::from_cents),
            vat_rate: VatRate::Nine,
            unit_cost: None,
        }
    }

    fn order(id: i64, drop: (i64, Date), lines: Vec<FactLine>, refunded: i64) -> OrderFact {
        OrderFact {
            id: OrderId::new(id),
            number: OrderNumber {
                year: 2026,
                seq: i32::try_from(id).unwrap(),
            },
            bake_day_id: BakeDayId::new(drop.0),
            drop_date: drop.1,
            drop_charity: None,
            sold_at: "2026-10-01T10:00:00Z".parse().unwrap(),
            on_account: false,
            lines,
            refunded: Money::from_cents(refunded),
            fees: Money::ZERO,
            fee_missing: false,
        }
    }

    const FIRST: (i64, Date) = (1, date(2026, 10, 3));
    const SECOND: (i64, Date) = (2, date(2026, 10, 10));

    fn october() -> Period {
        Period::new(date(2026, 10, 1), date(2026, 10, 31)).unwrap()
    }

    #[test]
    fn the_average_is_weighted_by_pieces_and_rounds_half_up() {
        let orders = [
            order(1, FIRST, vec![line(2, 800, 2, Some(600))], 0),
            order(2, FIRST, vec![line(2, 301, 1, Some(600))], 0),
        ];
        let products = per_product(&orders).unwrap();
        assert_eq!(products.len(), 1);
        let loaf = &products[0];
        assert_eq!(loaf.pieces, 3);
        assert_eq!(loaf.paid.cents(), 1901);
        // 1901 / 3 = 633.67
        assert_eq!(loaf.average_paid().cents(), 634);
        assert_eq!(loaf.average_suggested().unwrap().cents(), 600);
        assert_eq!((loaf.lowest.cents(), loaf.highest.cents()), (301, 800));

        // 1001 / 2 = 500.5 goes up; 1000 / 3 = 333.33 goes down.
        let half = per_product(&[order(
            1,
            FIRST,
            vec![line(2, 500, 1, Some(600)), line(2, 501, 1, Some(600))],
            0,
        )])
        .unwrap();
        assert_eq!(half[0].average_paid().cents(), 501);
        let third = per_product(&[order(
            1,
            FIRST,
            vec![line(2, 400, 1, Some(600)), line(2, 300, 2, Some(600))],
            0,
        )])
        .unwrap();
        assert_eq!(third[0].average_paid().cents(), 333);
        assert_eq!(average(Money::from_cents(-5), 2).cents(), -3);
        assert_eq!(average(Money::from_cents(5), 0), Money::ZERO);
    }

    #[test]
    fn a_fixed_price_product_has_no_suggested_price() {
        let orders = [
            order(1, FIRST, vec![line(1, 545, 2, None)], 0),
            order(2, FIRST, vec![line(1, 595, 1, None)], 0),
        ];
        let bread = &per_product(&orders).unwrap()[0];
        assert_eq!(bread.average_suggested(), None);
        // 1685 / 3 = 561.67
        assert_eq!(bread.average_paid().cents(), 562);
        assert_eq!((bread.lowest.cents(), bread.highest.cents()), (545, 595));
    }

    #[test]
    fn the_suggested_price_only_averages_pay_what_you_want_lines() {
        let orders = [
            order(1, FIRST, vec![line(2, 600, 3, None)], 0),
            order(2, FIRST, vec![line(2, 900, 1, Some(700))], 0),
        ];
        let loaf = &per_product(&orders).unwrap()[0];
        assert_eq!(loaf.pieces, 4);
        assert_eq!(loaf.average_suggested().unwrap().cents(), 700);
    }

    #[test]
    fn full_refunds_and_orders_on_account_are_left_out_partial_refunds_stay() {
        let mut business = order(4, FIRST, vec![line(2, 300, 10, Some(600))], 0);
        business.on_account = true;
        let orders = [
            order(1, FIRST, vec![line(2, 900, 1, Some(600))], 900),
            order(2, FIRST, vec![line(2, 1500, 1, Some(600))], 1600),
            order(3, FIRST, vec![line(2, 700, 2, Some(600))], 100),
            business,
        ];
        let products = per_product(&orders).unwrap();
        assert_eq!(products.len(), 1);
        assert_eq!(products[0].pieces, 2);
        assert_eq!(products[0].average_paid().cents(), 700);
        assert_eq!(
            (products[0].lowest.cents(), products[0].highest.cents()),
            (700, 700)
        );
    }

    #[test]
    fn a_free_piece_counts_and_nothing_sold_gives_no_rows() {
        let free = per_product(&[order(1, FIRST, vec![line(2, 0, 1, Some(600))], 0)]).unwrap();
        assert_eq!(free[0].pieces, 1);
        assert_eq!(free[0].average_paid(), Money::ZERO);
        assert!(per_product(&[]).unwrap().is_empty());
        assert!(
            per_product(&[order(1, FIRST, vec![line(2, 900, 1, Some(600))], 900)])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn the_report_has_products_by_name_and_drops_oldest_first() {
        let orders = [
            order(1, SECOND, vec![line(2, 1000, 1, Some(600))], 0),
            order(
                2,
                FIRST,
                vec![line(2, 500, 1, Some(600)), line(1, 545, 2, None)],
                0,
            ),
            order(3, FIRST, vec![line(3, 400, 1, None)], 0),
            order(
                4,
                (3, date(2026, 11, 7)),
                vec![line(2, 100, 1, Some(600))],
                0,
            ),
            order(5, (4, date(2026, 10, 17)), vec![line(1, 545, 1, None)], 545),
        ];
        let report = build(&orders, october()).unwrap();
        let names: Vec<_> = report
            .products
            .iter()
            .map(|p| p.product_name.as_str())
            .collect();
        assert_eq!(names, ["Appeltaart", "Desem", "Donatiebrood"]);
        assert_eq!(report.products[2].pieces, 2);
        assert_eq!(report.products[2].average_paid().cents(), 750);
        let drops: Vec<_> = report
            .drops
            .iter()
            .map(|d| (d.date, d.products.len()))
            .collect();
        assert_eq!(drops, [(FIRST.1, 3), (SECOND.1, 1)]);
        assert_eq!(report.drops[0].products[2].average_paid().cents(), 500);
        assert_eq!(report.drops[1].products[0].average_paid().cents(), 1000);
    }

    #[test]
    fn drop_money_adds_sales_refunds_and_orders_on_account() {
        let mut business = order(3, FIRST, vec![line(1, 545, 4, None)], 0);
        business.on_account = true;
        let orders = [
            order(1, FIRST, vec![line(2, 900, 2, Some(600))], 100),
            order(2, FIRST, vec![line(1, 545, 1, None)], 600),
            business,
        ];
        let money = drop_money(&orders, None).unwrap();
        assert_eq!(money.orders, 3);
        assert_eq!(money.sales.cents(), 1800 + 545 + 2180);
        assert_eq!(money.on_account.cents(), 2180);
        // A refund of more than the order takes off the order, as in the sales report.
        assert_eq!(money.refunds.cents(), 100 + 545);
        assert_eq!(money.net().unwrap().cents(), 1700 + 2180);
        assert_eq!(money.donations, None);
    }

    #[test]
    fn csv_has_a_row_per_product_and_per_drop() {
        let t = Translator::dutch().unwrap();
        let orders = [
            order(1, FIRST, vec![line(2, 800, 2, Some(600))], 0),
            order(2, SECOND, vec![line(1, 545, 1, None)], 0),
        ];
        let report = build(&orders, october()).unwrap();
        let text = csv(&report, &t).unwrap();
        let lines: Vec<_> = text.trim_start_matches('\u{feff}').lines().collect();
        assert_eq!(
            lines,
            [
                "Product;Aantal;Gemiddeld betaald;Gemiddeld voorgesteld;Laagst betaald;Hoogst betaald",
                "Desem;1;5,45;;5,45;5,45",
                "Donatiebrood;2;8,00;6,00;8,00;8,00",
            ]
        );
        let text = drops_csv(&report, &t).unwrap();
        let lines: Vec<_> = text.trim_start_matches('\u{feff}').lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("Bakdatum;Product;Aantal;"), "{text}");
        assert_eq!(lines[1], "03-10-2026;Donatiebrood;2;8,00;6,00;8,00;8,00");
        assert_eq!(lines[2], "10-10-2026;Desem;1;5,45;;5,45;5,45");

        let mut report = report;
        report.products[0].product_name = "+Desem".to_owned();
        let text = csv(&report, &t).unwrap();
        assert!(text.contains("\r\n'+Desem;1;5,45;;5,45;5,45\r\n"), "{text}");
    }
}
