//! "Bestel hetzelfde": a customer's last paid order as the basket of an open drop (F4,
//! F4b; ADR 0015). Which order may be read is decided here, never by the request.

use std::collections::BTreeMap;

use bakedays::capacity::Remaining;
use bakedays::{Availability, PickupSlot};
use catalog::{KitchenMayContain, Pricing, Product};
use domain::{BakeDayId, CharityId, CustomerId, Money, OrderId, PickupSlotId, ProductId};
use sqlx::PgConnection;

use crate::donations::{DonationChoice, checkout_choice};
use crate::order::{self, Order, OrderLine};
use crate::{Error, OrderStatus, PaymentMode};

/// What became of the price of one line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Price {
    /// The product has a fixed price.
    Fixed,
    /// The price the customer chose last time, which still lies within the bounds.
    Own(Money),
    /// The suggested price: the product was not pay what you want last time.
    Suggested(Money),
    /// The suggested price, because the price of last time (`was`) is now outside the
    /// minimum and maximum.
    Changed { was: Money, now: Money },
}

impl Price {
    /// The price to put in the cart: `None` for a fixed price.
    #[must_use]
    pub const fn chosen(self) -> Option<Money> {
        match self {
            Self::Fixed => None,
            Self::Own(price) | Self::Suggested(price) | Self::Changed { now: price, .. } => {
                Some(price)
            }
        }
    }
}

/// One line for the basket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub product_id: ProductId,
    pub qty: u32,
    pub price: Price,
    /// Sliced last time, and the baker still slices it.
    pub sliced: bool,
}

/// Why a product of the earlier order is left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skipped {
    /// Not on this drop's range, not sold online, archived or without approved allergens.
    NotBaked(ProductId),
    SoldOut(ProductId),
}

/// A line with fewer pieces than last time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lowered {
    pub product_id: ProductId,
    pub wanted: u32,
    pub qty: u32,
}

/// The earlier order mapped onto a drop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub lines: Vec<Line>,
    pub skipped: Vec<Skipped>,
    pub lowered: Vec<Lowered>,
}

/// What a drop offers right now.
pub struct Offer<'a> {
    /// The catalog products of the earlier lines; unknown ids are missing.
    pub products: &'a [Product],
    pub kitchen: &'a KitchenMayContain,
    /// The products on the drop's public menu.
    pub menu: &'a [ProductId],
    pub stock: &'a [Availability],
    /// Most pieces of one product in one order.
    pub max_qty: u32,
}

impl Offer<'_> {
    /// The catalog product, if it can be ordered on this drop now, stock aside.
    fn product(&self, id: ProductId) -> Option<&Product> {
        self.products
            .iter()
            .find(|p| p.id == id)
            .filter(|p| p.active && p.sold_online && p.allergens_approved(self.kitchen))
            .filter(|_| self.menu.contains(&id))
    }

    /// Most pieces of `id` one order can take now.
    fn cap(&self, id: ProductId) -> u32 {
        let left = self
            .stock
            .iter()
            .find(|a| a.product_id == id)
            .map_or(Remaining::Unlimited, |a| a.remaining);
        match left {
            Remaining::Pieces(n) => n.min(self.max_qty),
            Remaining::Unlimited => self.max_qty,
        }
    }

    /// The products of the menu that [`plan`] would put in a basket now.
    #[must_use]
    pub fn orderable(&self) -> Vec<ProductId> {
        self.menu
            .iter()
            .copied()
            .filter(|id| self.product(*id).is_some() && self.cap(*id) > 0)
            .collect()
    }
}

/// Maps the lines of an earlier order onto `offer`, in the order of the earlier lines.
/// A product that cannot be ordered now is skipped; the pieces are capped by the stock
/// and `max_qty`. A pay-what-you-want line keeps the price the customer chose last time
/// while it lies within today's minimum and maximum, else it gets today's suggested price.
#[must_use]
pub fn plan(earlier: &[OrderLine], offer: &Offer<'_>) -> Plan {
    let mut wanted: Vec<(ProductId, u32, &OrderLine)> = Vec::new();
    for line in earlier {
        match wanted.iter_mut().find(|(id, _, _)| *id == line.product_id) {
            Some((_, qty, _)) => *qty = qty.saturating_add(line.qty),
            None => wanted.push((line.product_id, line.qty, line)),
        }
    }
    let mut plan = Plan::default();
    for (product_id, wanted, line) in wanted {
        let Some(product) = offer.product(product_id) else {
            plan.skipped.push(Skipped::NotBaked(product_id));
            continue;
        };
        let cap = offer.cap(product_id);
        if cap == 0 {
            plan.skipped.push(Skipped::SoldOut(product_id));
            continue;
        }
        let qty = wanted.min(cap);
        if qty < wanted {
            plan.lowered.push(Lowered {
                product_id,
                wanted,
                qty,
            });
        }
        let price = match product.pricing {
            Pricing::Fixed(_) => Price::Fixed,
            Pricing::PayWhatYouWant(pwyw) if line.suggested_price.is_some() => {
                match pwyw.check(line.unit_price) {
                    Ok(own) => Price::Own(own),
                    Err(_) => Price::Changed {
                        was: line.unit_price,
                        now: pwyw.suggested(),
                    },
                }
            }
            Pricing::PayWhatYouWant(pwyw) => Price::Suggested(pwyw.suggested()),
        };
        plan.lines.push(Line {
            product_id,
            qty,
            price,
            sliced: line.sliced && product.sliceable,
        });
    }
    plan
}

/// The pickup slot of `offered` at the same place and the same local times as `earlier`.
#[must_use]
pub fn same_slot(earlier: &PickupSlot, offered: &[PickupSlot]) -> Option<PickupSlotId> {
    let times = |slot: &PickupSlot| {
        (
            domain::in_bakery_time(slot.starts_at).time(),
            domain::in_bakery_time(slot.ends_at).time(),
        )
    };
    offered
        .iter()
        .find(|slot| slot.location_id == earlier.location_id && times(slot) == times(earlier))
        .map(|slot| slot.id)
}

/// The order statuses that count as bought: paid and not cancelled or refunded.
const BOUGHT: [OrderStatus; 3] = [
    OrderStatus::Paid,
    OrderStatus::Confirmed,
    OrderStatus::PickedUp,
];

/// Whether `order` can be ordered again: paid online, not cancelled, not refunded in full,
/// of a customer who was not erased and has no business account.
async fn orderable_again(conn: &mut PgConnection, order: &Order) -> Result<bool, Error> {
    if !BOUGHT.contains(&order.status)
        || order.payment_mode != PaymentMode::Online
        || order.customer_erased
    {
        return Ok(false);
    }
    let row = sqlx::query!(
        r#"SELECT EXISTS (SELECT 1 FROM business_account WHERE customer_id = $2) AS "business!",
            COALESCE((SELECT sum(payment_refunded_cents(p.id)) FROM payment p
                WHERE p.order_id = $1 AND p.status = 'paid' AND NOT p.refund_due), 0)::bigint
                AS "refunded!""#,
        order.id.get(),
        order.customer_id.get(),
    )
    .fetch_one(conn)
    .await?;
    Ok(!row.business && row.refunded < order.total.cents())
}

/// The order `id` if it belongs to `customer` and can be ordered again.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn own_order(
    conn: &mut PgConnection,
    customer: CustomerId,
    id: OrderId,
) -> Result<Option<Order>, Error> {
    let order = match order::get(conn, id).await {
        Ok(order) if order.customer_id == customer => order,
        Ok(_) | Err(Error::NotFound) => return Ok(None),
        Err(err) => return Err(err),
    };
    Ok(orderable_again(conn, &order).await?.then_some(order))
}

/// The order a guest's browser remembers, if it can be ordered again.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn remembered(conn: &mut PgConnection, id: OrderId) -> Result<Option<Order>, Error> {
    let order = match order::get(conn, id).await {
        Ok(order) => order,
        Err(Error::NotFound) => return Ok(None),
        Err(err) => return Err(err),
    };
    Ok(orderable_again(conn, &order).await?.then_some(order))
}

/// The orders of `customer` that can be ordered again, newest first, with the products
/// in each. Empty for a business customer.
///
/// # Errors
/// [`Error::Db`].
pub async fn candidates(
    conn: &mut PgConnection,
    customer: CustomerId,
) -> Result<Vec<(OrderId, Vec<ProductId>)>, Error> {
    let rows = sqlx::query!(
        r#"SELECT o.id, array_agg(l.product_id ORDER BY l.id) AS "products!"
        FROM "order" o JOIN order_line l ON l.order_id = o.id
        JOIN customer c ON c.id = o.customer_id
        WHERE o.customer_id = $1
            AND o.status IN ('paid', 'confirmed', 'picked_up')
            AND o.payment_mode = 'online'
            AND c.erased_at IS NULL
            AND NOT EXISTS (SELECT 1 FROM business_account b WHERE b.customer_id = $1)
            AND COALESCE((SELECT sum(payment_refunded_cents(p.id)) FROM payment p
                WHERE p.order_id = o.id AND p.status = 'paid' AND NOT p.refund_due), 0)
                < o.total_cents
        GROUP BY o.id
        ORDER BY max(o.created_at) DESC, o.id DESC"#,
        customer.get(),
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                OrderId::new(row.id),
                row.products.into_iter().map(ProductId::new).collect(),
            )
        })
        .collect())
}

/// The newest order of `customer` that can be ordered again.
///
/// # Errors
/// [`Error::Db`] or [`Error::Corrupt`].
pub async fn last_of_customer(
    conn: &mut PgConnection,
    customer: CustomerId,
) -> Result<Option<Order>, Error> {
    match candidates(conn, customer).await?.first() {
        Some((id, _)) => own_order(conn, customer, *id).await,
        None => Ok(None),
    }
}

/// The checkout choices of an earlier order that `day` still offers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Defaults {
    pub slot: Option<PickupSlotId>,
    /// Another charity than the drop's own, or saving the donation; `None` for the drop's
    /// own charity, which is the default anyway.
    pub donation: Option<DonationChoice>,
}

/// The pickup slot and donation choice of `earlier`, where `day` still has them: a slot
/// at the same place and times, and an active charity or saving on a drop with a charity.
///
/// # Errors
/// [`Error::Db`], [`Error::BakeDays`] or [`Error::Corrupt`].
pub async fn defaults(
    conn: &mut PgConnection,
    earlier: &Order,
    day: BakeDayId,
) -> Result<Defaults, Error> {
    let before = bakedays::days::list_slots(conn, earlier.bake_day_id).await?;
    let now = bakedays::days::list_slots(conn, day).await?;
    let slot = before
        .iter()
        .find(|slot| slot.id == earlier.pickup_slot_id)
        .and_then(|slot| same_slot(slot, &now));
    let drop_charity = bakedays::days::get(conn, day).await?.charity_id;
    let (chosen, saved) = checkout_choice(conn, earlier.id).await?;
    let donation = match (drop_charity, chosen, saved) {
        (None, _, _) => None,
        (Some(_), _, true) => Some(DonationChoice::Save),
        (Some(own), Some(other), false) if other != own && active(conn, other).await? => {
            Some(DonationChoice::Charity(other))
        }
        _ => None,
    };
    Ok(Defaults { slot, donation })
}

async fn active(conn: &mut PgConnection, charity: CharityId) -> Result<bool, Error> {
    Ok(sqlx::query_scalar!(
        r#"SELECT archived_at IS NULL AS "active!" FROM charity WHERE id = $1"#,
        charity.get(),
    )
    .fetch_optional(conn)
    .await?
    .unwrap_or(false))
}

/// The pieces of each product in `lines`, for the sentence "Vorige keer bestelde je".
#[must_use]
pub fn summary(lines: &[OrderLine]) -> Vec<(ProductId, u32)> {
    let mut pieces: BTreeMap<ProductId, u32> = BTreeMap::new();
    let mut order = Vec::new();
    for line in lines {
        let entry = pieces.entry(line.product_id).or_insert_with(|| {
            order.push(line.product_id);
            0
        });
        *entry = entry.saturating_add(line.qty);
    }
    order
        .into_iter()
        .map(|id| (id, pieces.get(&id).copied().unwrap_or_default()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use catalog::{AllergenInfo, Approval};
    use domain::{OrderLineId, PayWhatYouWant, PickupLocationId, StaffUserId, VatRate};

    const LANDBROOD: ProductId = ProductId::new(1);
    const ROZIJNEN: ProductId = ProductId::new(2);
    const SPELT: ProductId = ProductId::new(3);

    fn eur(cents: i64) -> Money {
        Money::from_cents(cents)
    }

    fn approval() -> Option<Approval> {
        Some(Approval {
            by: StaffUserId::new(1),
            at: "2026-10-01T10:00:00Z".parse().unwrap(),
        })
    }

    fn product(id: ProductId, pricing: Pricing) -> Product {
        Product {
            id,
            name_nl: format!("Brood {}", id.get()),
            description_nl: String::new(),
            photo_path: None,
            pricing,
            vat_rate: VatRate::Nine,
            unit_weight_g: 800,
            dough_g_per_piece: 900,
            freezer_days: None,
            allergen_info: AllergenInfo::default(),
            ingredient_list: None,
            has_recipe: false,
            approval: approval(),
            approval_cleared: None,
            allergen_revision: 0,
            packaged: false,
            sold_online: true,
            estimated_cost: None,
            active: true,
            sliceable: false,
        }
    }

    fn pwyw(suggested: i64, min: i64, max: i64) -> Pricing {
        Pricing::PayWhatYouWant(PayWhatYouWant::new(eur(suggested), eur(min), eur(max)).unwrap())
    }

    fn kitchen() -> KitchenMayContain {
        KitchenMayContain {
            allergens: Default::default(),
            approval: approval(),
        }
    }

    fn line(product_id: ProductId, qty: u32, paid: i64, suggested: Option<i64>) -> OrderLine {
        OrderLine {
            id: OrderLineId::new(product_id.get()),
            product_id,
            qty,
            unit_price: eur(paid),
            suggested_price: suggested.map(eur),
            vat_rate: VatRate::Nine,
            sliced: false,
        }
    }

    fn unlimited(product_id: ProductId) -> Availability {
        Availability {
            product_id,
            remaining: Remaining::Unlimited,
        }
    }

    fn left(product_id: ProductId, n: u32) -> Availability {
        Availability {
            product_id,
            remaining: Remaining::Pieces(n),
        }
    }

    struct Shop {
        products: Vec<Product>,
        kitchen: KitchenMayContain,
        menu: Vec<ProductId>,
        stock: Vec<Availability>,
    }

    impl Shop {
        fn new() -> Self {
            Self {
                products: vec![
                    product(LANDBROOD, pwyw(600, 400, 1500)),
                    product(ROZIJNEN, Pricing::Fixed(eur(450))),
                    product(SPELT, pwyw(700, 500, 1500)),
                ],
                kitchen: kitchen(),
                menu: vec![LANDBROOD, ROZIJNEN, SPELT],
                stock: vec![unlimited(LANDBROOD), unlimited(ROZIJNEN), unlimited(SPELT)],
            }
        }

        fn plan(&self, earlier: &[OrderLine]) -> Plan {
            plan(
                earlier,
                &Offer {
                    products: &self.products,
                    kitchen: &self.kitchen,
                    menu: &self.menu,
                    stock: &self.stock,
                    max_qty: 12,
                },
            )
        }
    }

    #[test]
    fn the_same_breads_come_back_with_the_customers_own_price() {
        let plan = Shop::new().plan(&[
            line(LANDBROOD, 2, 800, Some(600)),
            line(ROZIJNEN, 1, 450, None),
        ]);
        assert_eq!(
            plan,
            Plan {
                lines: vec![
                    Line {
                        product_id: LANDBROOD,
                        qty: 2,
                        price: Price::Own(eur(800)),
                        sliced: false,
                    },
                    Line {
                        product_id: ROZIJNEN,
                        qty: 1,
                        price: Price::Fixed,
                        sliced: false,
                    },
                ],
                skipped: vec![],
                lowered: vec![],
            }
        );
        assert_eq!(plan.lines[0].price.chosen(), Some(eur(800)));
        assert_eq!(plan.lines[1].price.chosen(), None);
    }

    #[test]
    fn sliced_comes_back_only_while_the_baker_still_slices_it() {
        let mut shop = Shop::new();
        shop.products[0].sliceable = true;
        let sliced = |product_id, paid, suggested| OrderLine {
            sliced: true,
            ..line(product_id, 1, paid, suggested)
        };
        let plan = shop.plan(&[
            sliced(LANDBROOD, 600, Some(600)),
            sliced(ROZIJNEN, 450, None),
        ]);
        let slicing: Vec<_> = plan
            .lines
            .iter()
            .map(|l| (l.product_id, l.sliced))
            .collect();
        assert_eq!(slicing, [(LANDBROOD, true), (ROZIJNEN, false)]);
    }

    #[test]
    fn a_bread_that_is_not_baked_this_time_is_skipped() {
        let mut shop = Shop::new();
        shop.menu = vec![LANDBROOD];
        shop.products[2].sold_online = false;
        shop.menu.push(SPELT);
        let plan = shop.plan(&[
            line(LANDBROOD, 1, 600, Some(600)),
            line(ROZIJNEN, 1, 450, None),
            line(SPELT, 1, 700, Some(700)),
            line(ProductId::new(99), 1, 450, None),
        ]);
        assert_eq!(plan.lines.len(), 1);
        assert_eq!(
            plan.skipped,
            [
                Skipped::NotBaked(ROZIJNEN),
                Skipped::NotBaked(SPELT),
                Skipped::NotBaked(ProductId::new(99))
            ]
        );
    }

    #[test]
    fn unapproved_or_archived_breads_are_skipped() {
        let mut shop = Shop::new();
        shop.products[0].approval = None;
        shop.products[1].active = false;
        let plan = shop.plan(&[
            line(LANDBROOD, 1, 600, Some(600)),
            line(ROZIJNEN, 1, 450, None),
        ]);
        assert!(plan.lines.is_empty());
        assert_eq!(
            plan.skipped,
            [Skipped::NotBaked(LANDBROOD), Skipped::NotBaked(ROZIJNEN)]
        );
        let mut shop = Shop::new();
        shop.kitchen.approval = None;
        assert!(shop.plan(&[line(ROZIJNEN, 1, 450, None)]).lines.is_empty());
    }

    #[test]
    fn a_sold_out_bread_is_skipped() {
        let mut shop = Shop::new();
        shop.stock = vec![left(LANDBROOD, 0), unlimited(ROZIJNEN)];
        let plan = shop.plan(&[
            line(LANDBROOD, 2, 600, Some(600)),
            line(ROZIJNEN, 1, 450, None),
        ]);
        assert_eq!(plan.skipped, [Skipped::SoldOut(LANDBROOD)]);
        assert_eq!(plan.lines.len(), 1);
        assert!(plan.lowered.is_empty());
    }

    #[test]
    fn pieces_are_capped_by_the_stock_and_the_order_maximum() {
        let mut shop = Shop::new();
        shop.stock = vec![left(LANDBROOD, 3), unlimited(ROZIJNEN)];
        let plan = shop.plan(&[
            line(LANDBROOD, 5, 600, Some(600)),
            line(ROZIJNEN, 20, 450, None),
        ]);
        assert_eq!(
            plan.lowered,
            [
                Lowered {
                    product_id: LANDBROOD,
                    wanted: 5,
                    qty: 3
                },
                Lowered {
                    product_id: ROZIJNEN,
                    wanted: 20,
                    qty: 12
                }
            ]
        );
        assert_eq!(
            plan.lines.iter().map(|l| l.qty).collect::<Vec<_>>(),
            [3, 12]
        );
    }

    #[test]
    fn orderable_is_what_a_plan_would_take() {
        let mut shop = Shop::new();
        shop.products[1].approval = None;
        shop.stock = vec![left(LANDBROOD, 0), unlimited(ROZIJNEN), left(SPELT, 2)];
        let offer = Offer {
            products: &shop.products,
            kitchen: &shop.kitchen,
            menu: &shop.menu,
            stock: &shop.stock,
            max_qty: 12,
        };
        assert_eq!(offer.orderable(), [SPELT]);
    }

    #[test]
    fn lines_of_one_product_count_together() {
        let plan = Shop::new().plan(&[line(ROZIJNEN, 1, 450, None), line(ROZIJNEN, 2, 450, None)]);
        assert_eq!(plan.lines.len(), 1);
        assert_eq!(plan.lines[0].qty, 3);
    }

    #[test]
    fn a_price_below_a_raised_minimum_becomes_the_suggested_price() {
        let mut shop = Shop::new();
        shop.products[0] = product(LANDBROOD, pwyw(650, 500, 1500));
        let plan = shop.plan(&[line(LANDBROOD, 1, 450, Some(600))]);
        assert_eq!(
            plan.lines[0].price,
            Price::Changed {
                was: eur(450),
                now: eur(650)
            }
        );
        assert_eq!(plan.lines[0].price.chosen(), Some(eur(650)));
    }

    #[test]
    fn a_price_above_a_lowered_maximum_becomes_the_suggested_price() {
        let mut shop = Shop::new();
        shop.products[0] = product(LANDBROOD, pwyw(600, 400, 1000));
        let plan = shop.plan(&[line(LANDBROOD, 1, 1200, Some(600))]);
        assert_eq!(
            plan.lines[0].price,
            Price::Changed {
                was: eur(1200),
                now: eur(600)
            }
        );
    }

    #[test]
    fn a_price_at_the_minimum_is_kept() {
        let plan = Shop::new().plan(&[line(LANDBROOD, 1, 400, Some(600))]);
        assert_eq!(plan.lines[0].price, Price::Own(eur(400)));
    }

    #[test]
    fn a_bread_that_became_pay_what_you_want_gets_the_suggested_price() {
        let plan = Shop::new().plan(&[line(SPELT, 1, 450, None)]);
        assert_eq!(plan.lines[0].price, Price::Suggested(eur(700)));
    }

    #[test]
    fn a_bread_that_got_a_fixed_price_keeps_no_chosen_price() {
        let plan = Shop::new().plan(&[line(ROZIJNEN, 1, 900, Some(600))]);
        assert_eq!(plan.lines[0].price, Price::Fixed);
    }

    #[test]
    fn the_summary_adds_up_lines_of_one_product() {
        assert_eq!(
            summary(&[
                line(ROZIJNEN, 1, 450, None),
                line(LANDBROOD, 2, 600, Some(600)),
                line(ROZIJNEN, 1, 450, None),
            ]),
            [(ROZIJNEN, 2), (LANDBROOD, 2)]
        );
    }

    fn slot(id: i64, location: i64, starts: &str, ends: &str) -> PickupSlot {
        PickupSlot {
            id: PickupSlotId::new(id),
            bake_day_id: BakeDayId::new(id),
            location_id: PickupLocationId::new(location),
            starts_at: starts.parse().unwrap(),
            ends_at: ends.parse().unwrap(),
            max_orders: None,
        }
    }

    #[test]
    fn the_same_slot_is_the_same_place_and_local_times() {
        let earlier = slot(1, 1, "2026-10-24T09:00:00Z", "2026-10-24T10:00:00Z");
        let after_the_clock_change = [
            slot(2, 2, "2026-10-31T10:00:00Z", "2026-10-31T11:00:00Z"),
            slot(3, 1, "2026-10-31T09:00:00Z", "2026-10-31T10:00:00Z"),
            slot(4, 1, "2026-10-31T10:00:00Z", "2026-10-31T11:00:00Z"),
        ];
        assert_eq!(
            same_slot(&earlier, &after_the_clock_change),
            Some(PickupSlotId::new(4))
        );
        assert_eq!(same_slot(&earlier, &after_the_clock_change[..2]), None);
    }
}
