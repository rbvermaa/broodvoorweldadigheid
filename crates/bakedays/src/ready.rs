//! "Ready to open?": what must be fixed before a planned Bread Drop opens for orders, and
//! what is worth a look. Opening ([`crate::days::open`]) refuses with the same "must fix"
//! list, so the checklist and the action always agree.

use domain::{BakeDayId, ProductId, in_bakery_time};
use jiff::{Timestamp, ToSpan};
use sqlx::PgConnection;

use crate::Error;
use crate::days::{self, BakeDay};

/// Blocks opening: customers would hit a dead end, or a product would be sold without its
/// approved allergen data (F10, F17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MustFix {
    NoPickupSlot,
    DeadlinePassed,
    /// No product on the range is active and sold online.
    NothingToOrder,
    /// The kitchen-wide may-contain list is not approved, so no checkout goes through.
    KitchenListNotApproved,
    CompanyDetailsMissing,
    AllergensNotApproved(ProductId),
}

/// Does not block opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorthALook {
    /// The order deadline is less than a day away.
    DeadlineSoon(Timestamp),
    /// A normal sale: nothing is earmarked (F4c).
    NoCharity,
    /// On the range but inactive or not sold online, so not in the shop.
    NotInShop(ProductId),
    NoMaximum(ProductId),
    ZeroMaximum(ProductId),
    /// Less than half or more than twice the maximum on the last Bread Drop that had it.
    UnusualMaximum {
        product: ProductId,
        max: u32,
        last: u32,
    },
}

/// What the checks need to know about one product on the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeFacts {
    pub product_id: ProductId,
    pub max_qty: Option<u32>,
    pub active: bool,
    pub sold_online: bool,
    pub allergens_approved: bool,
    /// The maximum on the latest earlier Bread Drop, not cancelled, that had one.
    pub last_max: Option<u32>,
}

impl RangeFacts {
    const fn in_shop(&self) -> bool {
        self.active && self.sold_online
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub cutoff_at: Option<Timestamp>,
    pub has_charity: bool,
    pub has_slots: bool,
    pub kitchen_approved: bool,
    pub company_complete: bool,
    pub range: Vec<RangeFacts>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readiness {
    pub must_fix: Vec<MustFix>,
    pub worth_a_look: Vec<WorthALook>,
}

impl Readiness {
    #[must_use]
    pub const fn ready(&self) -> bool {
        self.must_fix.is_empty()
    }
}

/// The checks, in the order the card shows them.
#[must_use]
pub fn check(facts: &Facts, now: Timestamp) -> Readiness {
    let mut must_fix = Vec::new();
    let mut worth_a_look = Vec::new();
    if !facts.has_slots {
        must_fix.push(MustFix::NoPickupSlot);
    }
    match facts.cutoff_at {
        Some(cutoff) if now < cutoff => {
            let a_day_later = in_bakery_time(now)
                .checked_add(1.day())
                .map_or(Timestamp::MAX, |later| later.timestamp());
            if cutoff < a_day_later {
                worth_a_look.push(WorthALook::DeadlineSoon(cutoff));
            }
        }
        _ => must_fix.push(MustFix::DeadlinePassed),
    }
    if !facts.range.iter().any(RangeFacts::in_shop) {
        must_fix.push(MustFix::NothingToOrder);
    }
    if !facts.kitchen_approved {
        must_fix.push(MustFix::KitchenListNotApproved);
    }
    if !facts.company_complete {
        must_fix.push(MustFix::CompanyDetailsMissing);
    }
    if !facts.has_charity {
        worth_a_look.push(WorthALook::NoCharity);
    }
    for item in &facts.range {
        let product = item.product_id;
        if !item.in_shop() {
            worth_a_look.push(WorthALook::NotInShop(product));
            continue;
        }
        if !item.allergens_approved {
            must_fix.push(MustFix::AllergensNotApproved(product));
        }
        match (item.max_qty, item.last_max) {
            (None, _) => worth_a_look.push(WorthALook::NoMaximum(product)),
            (Some(0), _) => worth_a_look.push(WorthALook::ZeroMaximum(product)),
            (Some(max), Some(last))
                if last > 0 && (max.saturating_mul(2) < last || max > last.saturating_mul(2)) =>
            {
                worth_a_look.push(WorthALook::UnusualMaximum { product, max, last });
            }
            _ => {}
        }
    }
    Readiness {
        must_fix,
        worth_a_look,
    }
}

/// Reads what [`check`] needs about `day`. Inside a transaction the products on the range
/// and the company row stay locked `FOR SHARE` until it ends, so an approval cannot be
/// taken away between the check and an opening that commits (the checkout order of
/// ADR 0008: these rows come after the bake day).
///
/// # Errors
/// [`Error::Db`], [`Error::Catalog`] or [`Error::Corrupt`].
pub async fn facts(conn: &mut PgConnection, day: &BakeDay) -> Result<Facts, Error> {
    let has_slots = days::has_slots(conn, day.id).await?;
    let range = range_facts(conn, day.id).await?;
    let kitchen = catalog::company::lock_kitchen_may_contain(conn).await?;
    let contact = catalog::company::contact(conn).await?;
    Ok(Facts {
        cutoff_at: day.cutoff_at,
        has_charity: day.charity_id.is_some(),
        has_slots,
        kitchen_approved: kitchen.approval.is_some(),
        company_complete: contact.address.is_some()
            && contact
                .kvk
                .as_deref()
                .is_some_and(catalog::company::valid_kvk),
        range,
    })
}

/// The checklist for a Bread Drop at `now`.
///
/// # Errors
/// [`Error::NotFound`], or as for [`facts`].
pub async fn readiness(
    conn: &mut PgConnection,
    id: BakeDayId,
    now: Timestamp,
) -> Result<Readiness, Error> {
    let day = days::get(conn, id).await?;
    Ok(check(&facts(conn, &day).await?, now))
}

fn count(value: Option<i32>) -> Result<Option<u32>, Error> {
    value
        .map(|v| u32::try_from(v).map_err(|_| Error::Corrupt(format!("negative maximum {v}"))))
        .transpose()
}

async fn range_facts(conn: &mut PgConnection, day: BakeDayId) -> Result<Vec<RangeFacts>, Error> {
    sqlx::query!(
        r#"SELECT bdp.product_id, bdp.max_qty, p.active, p.sold_online,
            p.allergens_approved_by IS NOT NULL AS "approved!",
            (SELECT prev.max_qty FROM bake_day_product prev
                JOIN bake_day earlier ON earlier.id = prev.bake_day_id
                WHERE prev.product_id = bdp.product_id AND prev.max_qty IS NOT NULL
                    AND earlier.date < this.date AND earlier.status <> 'cancelled'
                ORDER BY earlier.date DESC, earlier.id DESC
                LIMIT 1) AS last_max
        FROM bake_day_product bdp
        JOIN product p ON p.id = bdp.product_id
        JOIN bake_day this ON this.id = bdp.bake_day_id
        WHERE bdp.bake_day_id = $1
        ORDER BY bdp.product_id
        FOR SHARE OF p"#,
        day.get(),
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(RangeFacts {
            product_id: ProductId::new(row.product_id),
            max_qty: count(row.max_qty)?,
            active: row.active,
            sold_online: row.sold_online,
            allergens_approved: row.approved,
            last_max: count(row.last_max)?,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BREAD: ProductId = ProductId::new(1);
    const ROLLS: ProductId = ProductId::new(2);

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    const NOW: &str = "2026-10-27T12:00:00Z";

    fn bread() -> RangeFacts {
        RangeFacts {
            product_id: BREAD,
            max_qty: Some(20),
            active: true,
            sold_online: true,
            allergens_approved: true,
            last_max: Some(20),
        }
    }

    fn complete() -> Facts {
        Facts {
            cutoff_at: Some(ts("2026-10-29T19:00:00Z")),
            has_charity: true,
            has_slots: true,
            kitchen_approved: true,
            company_complete: true,
            range: vec![bread()],
        }
    }

    fn worth_a_look(facts: &Facts, now: &str) -> Vec<WorthALook> {
        check(facts, ts(now)).worth_a_look
    }

    #[test]
    fn a_complete_drop_is_ready_with_nothing_to_look_at() {
        let readiness = check(&complete(), ts(NOW));
        assert!(readiness.ready());
        assert_eq!(readiness, Readiness::default());
    }

    #[test]
    fn each_must_fix_alone_makes_the_drop_not_ready() {
        let cases: [(Facts, Vec<MustFix>); 6] = [
            (
                Facts {
                    has_slots: false,
                    ..complete()
                },
                vec![MustFix::NoPickupSlot],
            ),
            (
                Facts {
                    cutoff_at: Some(ts(NOW)),
                    ..complete()
                },
                vec![MustFix::DeadlinePassed],
            ),
            (
                Facts {
                    cutoff_at: None,
                    ..complete()
                },
                vec![MustFix::DeadlinePassed],
            ),
            (
                Facts {
                    range: Vec::new(),
                    ..complete()
                },
                vec![MustFix::NothingToOrder],
            ),
            (
                Facts {
                    kitchen_approved: false,
                    ..complete()
                },
                vec![MustFix::KitchenListNotApproved],
            ),
            (
                Facts {
                    range: vec![RangeFacts {
                        allergens_approved: false,
                        ..bread()
                    }],
                    ..complete()
                },
                vec![MustFix::AllergensNotApproved(BREAD)],
            ),
        ];
        for (facts, expected) in cases {
            let readiness = check(&facts, ts(NOW));
            assert!(!readiness.ready(), "{facts:?}");
            assert_eq!(readiness.must_fix, expected, "{facts:?}");
        }
    }

    #[test]
    fn only_products_in_the_shop_count() {
        for hidden in [
            RangeFacts {
                active: false,
                allergens_approved: false,
                ..bread()
            },
            RangeFacts {
                sold_online: false,
                allergens_approved: false,
                max_qty: None,
                ..bread()
            },
        ] {
            let facts = Facts {
                range: vec![hidden],
                ..complete()
            };
            let readiness = check(&facts, ts(NOW));
            assert_eq!(readiness.must_fix, [MustFix::NothingToOrder]);
            assert_eq!(readiness.worth_a_look, [WorthALook::NotInShop(BREAD)]);

            let facts = Facts {
                range: vec![
                    hidden,
                    RangeFacts {
                        product_id: ROLLS,
                        ..bread()
                    },
                ],
                ..complete()
            };
            let readiness = check(&facts, ts(NOW));
            assert!(readiness.ready());
            assert_eq!(readiness.worth_a_look, [WorthALook::NotInShop(BREAD)]);
        }
    }

    #[test]
    fn maxima_and_charity_are_worth_a_look_but_do_not_block() {
        let range = vec![
            RangeFacts {
                max_qty: None,
                ..bread()
            },
            RangeFacts {
                product_id: ROLLS,
                max_qty: Some(0),
                ..bread()
            },
        ];
        let facts = Facts {
            has_charity: false,
            range,
            ..complete()
        };
        let readiness = check(&facts, ts(NOW));
        assert!(readiness.ready());
        assert_eq!(
            readiness.worth_a_look,
            [
                WorthALook::NoCharity,
                WorthALook::NoMaximum(BREAD),
                WorthALook::ZeroMaximum(ROLLS),
            ]
        );
    }

    #[test]
    fn a_maximum_far_from_the_last_drop_is_worth_a_look() {
        let with = |max: u32, last: Option<u32>| Facts {
            range: vec![RangeFacts {
                max_qty: Some(max),
                last_max: last,
                ..bread()
            }],
            ..complete()
        };
        for (max, last) in [(10, Some(20)), (40, Some(20)), (5, None), (9, Some(0))] {
            assert!(
                worth_a_look(&with(max, last), NOW).is_empty(),
                "{max} {last:?}"
            );
        }
        assert_eq!(
            worth_a_look(&with(9, Some(20)), NOW),
            [WorthALook::UnusualMaximum {
                product: BREAD,
                max: 9,
                last: 20
            }]
        );
        assert_eq!(
            worth_a_look(&with(41, Some(20)), NOW),
            [WorthALook::UnusualMaximum {
                product: BREAD,
                max: 41,
                last: 20
            }]
        );
    }

    #[test]
    fn the_deadline_is_soon_within_a_calendar_day_in_amsterdam() {
        let cutoff = ts("2026-10-29T19:00:00Z");
        let facts = complete();
        assert!(worth_a_look(&facts, "2026-10-28T19:00:00Z").is_empty());
        assert_eq!(
            worth_a_look(&facts, "2026-10-28T19:00:01Z"),
            [WorthALook::DeadlineSoon(cutoff)]
        );
        assert_eq!(
            worth_a_look(&facts, "2026-10-29T18:59:59Z"),
            [WorthALook::DeadlineSoon(cutoff)]
        );
        let at_cutoff = check(&facts, cutoff);
        assert_eq!(at_cutoff.must_fix, [MustFix::DeadlinePassed]);
        assert!(at_cutoff.worth_a_look.is_empty());
    }

    #[test]
    fn a_day_across_the_clock_change_is_a_calendar_day() {
        // Autumn: Saturday 20:00 CEST to Sunday 20:00 CET is 25 hours.
        let autumn = Facts {
            cutoff_at: Some(ts("2026-10-25T18:30:00Z")),
            ..complete()
        };
        assert_eq!(
            worth_a_look(&autumn, "2026-10-24T18:00:00Z"),
            [WorthALook::DeadlineSoon(ts("2026-10-25T18:30:00Z"))]
        );
        // Spring: Saturday 20:00 CET to Sunday 20:00 CEST is 23 hours.
        let spring = Facts {
            cutoff_at: Some(ts("2026-03-29T18:30:00Z")),
            ..complete()
        };
        assert!(worth_a_look(&spring, "2026-03-28T19:00:00Z").is_empty());
        assert_eq!(
            worth_a_look(&spring, "2026-03-28T19:30:01Z"),
            [WorthALook::DeadlineSoon(ts("2026-03-29T18:30:00Z"))]
        );
    }
}
