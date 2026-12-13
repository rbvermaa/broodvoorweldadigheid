use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use bakedays::{BakeDay, PickupSlot, days, pickup};
use domain::{BakeDayId, OrderId, PickupSlotId, ProductId};
use i18n::Translator;
use jiff::civil::{Date, Time};
use orders::{OrderNumber, OrderStatus, PaymentMode};
use sqlx::PgConnection;

use crate::{Error, batches::BatchCode, label_check, paper, pdf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupWindow {
    pub day: BakeDayId,
    pub slot: PickupSlotId,
    pub done: u64,
    pub total: u64,
}

/// Slots that overlap the Amsterdam date, including an overnight window.
///
/// # Errors
/// A date outside the representable range or a database error.
pub async fn windows_on(conn: &mut PgConnection, date: Date) -> Result<Vec<PickupWindow>, Error> {
    let start = bakedays::schedule::bakery_timestamp(date, Time::midnight())?;
    let end = bakedays::schedule::shift_days(start, 1)?;
    sqlx::query!(
        r#"SELECT s.bake_day_id, s.id,
            count(o.id) FILTER (WHERE o.status = 'picked_up') AS "done!",
            count(o.id) AS "total!"
        FROM pickup_slot s
        JOIN bake_day d ON d.id = s.bake_day_id
        LEFT JOIN "order" o ON o.pickup_slot_id = s.id AND o.status IN ('paid', 'confirmed', 'picked_up')
        WHERE d.status <> 'cancelled'
          AND s.starts_at < timestamptz 'epoch' + $2::bigint * interval '1 microsecond'
          AND s.ends_at > timestamptz 'epoch' + $1::bigint * interval '1 microsecond'
        GROUP BY s.id
        ORDER BY s.starts_at, s.id"#,
        start.as_microsecond(),
        end.as_microsecond(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| Ok(PickupWindow {
        day: BakeDayId::new(r.bake_day_id),
        slot: PickupSlotId::new(r.id),
        done: u64::try_from(r.done).map_err(|_| Error::Corrupt("pickup count".into()))?,
        total: u64::try_from(r.total).map_err(|_| Error::Corrupt("pickup count".into()))?,
    }))
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupLine {
    pub product_id: ProductId,
    pub name: String,
    pub qty: u32,
    pub sliced: bool,
}

/// An order to hand out, with the name and phone entered for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupOrder {
    pub order_id: OrderId,
    pub number: OrderNumber,
    pub customer_name: String,
    /// The customer was erased (F12); `customer_name` is then a placeholder.
    pub customer_erased: bool,
    pub customer_phone: Option<String>,
    pub status: OrderStatus,
    pub payment_mode: PaymentMode,
    pub picked_up: bool,
    /// The customer's note to the baker.
    pub note: Option<String>,
    pub lines: Vec<PickupLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotPickups {
    pub slot: PickupSlot,
    pub location: String,
    /// By customer name, then order number; erased customers (F12) last.
    pub orders: Vec<PickupOrder>,
}

/// Orders per pickup slot for one bake day (F8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickupList {
    pub day: BakeDay,
    pub checks: PickupChecks,
    /// Every slot of the day by start time, also slots without orders.
    pub slots: Vec<SlotPickups>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchDifference {
    pub code: BatchCode,
    pub computed: Option<catalog::ComputedAllergens>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PickupChecks {
    products: BTreeMap<ProductId, catalog::Product>,
    kitchen: catalog::KitchenMayContain,
    pub pending: BTreeSet<ProductId>,
    pub differences: BTreeMap<ProductId, Vec<BatchDifference>>,
}

impl PickupChecks {
    async fn load(
        conn: &mut PgConnection,
        day: BakeDayId,
        ids: &BTreeSet<ProductId>,
    ) -> Result<Self, Error> {
        let mut checks = Self::default();
        if ids.is_empty() {
            return Ok(checks);
        }
        checks.kitchen = catalog::company::kitchen_may_contain(conn).await?;
        for &id in ids {
            let product = catalog::products::get(conn, id).await?;
            if !product.allergens_approved(&checks.kitchen) {
                checks.pending.insert(id);
            }
            checks.products.insert(id, product);
        }
        for (_, code, check) in label_check::checks_on_day(conn, day).await? {
            let id = check.product.id;
            if ids.contains(&id)
                && (check.computed.is_none() || check.computed != check.product_values)
            {
                checks
                    .differences
                    .entry(id)
                    .or_default()
                    .push(BatchDifference {
                        code,
                        computed: check.computed,
                    });
            }
        }
        Ok(checks)
    }

    /// The approved reference from the same snapshot as the batch comparisons.
    #[must_use]
    pub fn approved(
        &self,
        id: ProductId,
    ) -> Option<(&catalog::Product, &catalog::KitchenMayContain)> {
        let product = self.products.get(&id)?;
        product
            .allergens_approved(&self.kitchen)
            .then_some((product, &self.kitchen))
    }

    /// # Errors
    /// A database or recipe error.
    pub async fn for_order(conn: &mut PgConnection, order: &orders::Order) -> Result<Self, Error> {
        let mut tx = crate::snapshot(conn).await?;
        let ids = order.lines.iter().map(|line| line.product_id).collect();
        let checks = Self::load(&mut tx, order.bake_day_id, &ids).await?;
        tx.commit().await?;
        Ok(checks)
    }

    /// # Errors
    /// [`Error::I18n`] if a warning cannot be translated.
    pub fn warnings(
        &self,
        id: ProductId,
        name: &str,
        t: &Translator,
    ) -> Result<Vec<String>, Error> {
        let mut warnings = Vec::new();
        let mut args = i18n::FluentArgs::new();
        args.set("product", name);
        if self.pending.contains(&id) {
            warnings.push(t.t("pickup-check-pending", Some(&args))?);
        }
        for batch in self.differences.get(&id).into_iter().flatten() {
            args.set("code", batch.code.to_string());
            warnings.push(t.t("pickup-check-batch", Some(&args))?);
        }
        Ok(warnings)
    }
}

/// The pickup list of a bake day: paid, confirmed and picked-up orders. Call it outside a
/// transaction; all reads see one snapshot of the database.
///
/// # Errors
/// [`Error::BakeDays`] with `NotFound` for an unknown day, or a database error.
pub async fn pickup_list(conn: &mut PgConnection, day: BakeDayId) -> Result<PickupList, Error> {
    let mut tx = crate::snapshot(conn).await?;
    let list = load(&mut tx, day).await?;
    tx.commit().await?;
    Ok(list)
}

/// # Errors
/// A date, database or recipe error.
pub async fn pickups_on(conn: &mut PgConnection, date: Date) -> Result<Vec<PickupList>, Error> {
    let mut tx = crate::snapshot(conn).await?;
    let windows = windows_on(&mut tx, date).await?;
    let days: BTreeSet<_> = windows.iter().map(|w| w.day).collect();
    let mut lists = Vec::new();
    for day in days {
        let mut list = load(&mut tx, day).await?;
        list.slots
            .retain(|s| windows.iter().any(|w| w.slot == s.slot.id));
        lists.push(list);
    }
    tx.commit().await?;
    Ok(lists)
}

async fn load(conn: &mut PgConnection, day: BakeDayId) -> Result<PickupList, Error> {
    let day = days::get(conn, day).await?;
    let mut locations: BTreeMap<_, String> = BTreeMap::new();
    let mut slots = Vec::new();
    for slot in days::list_slots(conn, day.id).await? {
        let location = match locations.entry(slot.location_id) {
            Entry::Occupied(known) => known.get().clone(),
            Entry::Vacant(new) => {
                let location = pickup::get_location(conn, slot.location_id).await?;
                new.insert(location.name).clone()
            }
        };
        slots.push(SlotPickups {
            location,
            slot,
            orders: Vec::new(),
        });
    }

    let orders = orders::order::list_firm(conn, day.id).await?;
    let ids = orders
        .iter()
        .flat_map(|order| &order.lines)
        .map(|line| line.product_id)
        .collect();
    let checks = PickupChecks::load(conn, day.id, &ids).await?;
    for order in orders {
        let mut lines = Vec::with_capacity(order.lines.len());
        for line in &order.lines {
            let product = checks
                .products
                .get(&line.product_id)
                .ok_or_else(|| Error::Corrupt("missing pickup product".into()))?;
            lines.push(PickupLine {
                product_id: line.product_id,
                name: product.name_nl.clone(),
                qty: line.qty,
                sliced: line.sliced,
            });
        }
        let slot = slots
            .iter_mut()
            .find(|s| s.slot.id == order.pickup_slot_id)
            .ok_or_else(|| {
                Error::Corrupt(format!(
                    "order {} has a slot of another day",
                    order.id.get()
                ))
            })?;
        slot.orders.push(PickupOrder {
            order_id: order.id,
            number: order.number,
            customer_name: order.customer_name,
            customer_erased: order.customer_erased,
            customer_phone: order.customer_phone,
            status: order.status,
            payment_mode: order.payment_mode,
            picked_up: order.status == OrderStatus::PickedUp,
            note: order.note,
            lines,
        });
    }
    for slot in &mut slots {
        sort_orders(&mut slot.orders);
    }
    Ok(PickupList { day, slots, checks })
}

pub(crate) fn sort_orders(orders: &mut [PickupOrder]) {
    orders.sort_by(|a, b| {
        a.customer_erased
            .cmp(&b.customer_erased)
            .then_with(|| {
                a.customer_name
                    .to_lowercase()
                    .cmp(&b.customer_name.to_lowercase())
            })
            .then(a.number.cmp(&b.number))
    });
}

/// The pickup list as an A4 PDF, with a box to tick per order.
///
/// # Errors
/// [`Error::I18n`] or [`Error::Pdf`].
pub fn pickup_pdf(list: &PickupList, t: &Translator) -> Result<Vec<u8>, Error> {
    let data = paper::pickup(list, t)?;
    pdf::render(&pdf::PICKUP, &data, format!("pickup-{}", list.day.date))
}

/// A line of an order to hand out, as text: `2× Desem`, and `, sliced` when it is.
///
/// # Errors
/// [`Error::I18n`].
pub fn line_text(t: &Translator, line: &PickupLine) -> Result<String, Error> {
    let mut args = i18n::FluentArgs::new();
    args.set("qty", t.decimal(i64::from(line.qty), 0));
    args.set("product", line.name.as_str());
    let id = if line.sliced {
        "pickup-list-line-sliced"
    } else {
        "pickup-list-line"
    };
    Ok(t.t(id, Some(&args))?)
}
