# 0008 Bake day status and capacity locks

Status: proposed, 2026-11-24

**Stored status vs. public status.** The data model stores `draft | open | closed |
cancelled | done` (BakeDay). The public drop calendar (F1a) shows planned, menu
announced, open, sold out and closed. The public status is computed, never stored:

| Stored | Condition | Public |
|---|---|---|
| draft | `menu_publish_at` empty or in the future | planned |
| draft | `menu_publish_at` reached | menu announced |
| draft | `cutoff_at` passed (it never opened) | closed |
| open | before `cutoff_at`, something left | open |
| open | before `cutoff_at`, nothing left | sold out |
| open | `cutoff_at` passed (the closing job has not run yet) | closed |
| closed, done | | closed |
| cancelled | | cancelled |
| any, production-only | | not shown |

"Sold out" depends on orders, so the caller passes it in (`range::sold_out`: the range is
not empty and nothing is left). `opens_at` plays no part in the public status: a day shows
open only once it is stored as open. The jobs crate opens it at `opens_at`; until that
job runs, a draft keeps showing planned or menu announced. "Cancelled" is not in F1a's
list; a sick-day drop (F2) needs some label, so the public page gets its own.

**Transitions.** `draft -> open -> closed -> done`, and any status except done to
cancelled. A production-only day (`online_ordering = false`) goes from draft straight to
closed and can never be open; a CHECK enforces this for every writer. Opening is refused
once the deadline has passed. Done is refused before `bake_starts_at`. Transition
functions take `&dyn Clock`; the jobs crate will call them at the set times.

**Done or cancelled days are frozen.** Schedule, slots, charity, range and extra
production can no longer change. Spec F7a says extras change "until the batch is mixed";
batches arrive in Phase 2, so until then the end is the day being done or cancelled.

**Capacity locks.** Anything that takes capacity (extra production now, checkout later)
runs in one transaction that:

1. locks the `bake_day` row `FOR SHARE`, so the status cannot change underneath it
   (transitions take `FOR UPDATE`);
2. calls `bakedays::range::lock_capacity(conn, day, products)`, which locks the
   `bake_day_product` rows of all products it will touch `ORDER BY product_id FOR UPDATE`
   (guarding each `max_qty`). Capacity pools were removed (ADR 0026, 0048);
3. reads ordered quantities and extra production, checks, writes, commits.

Every writer takes its product rows in id order, so two writers cannot deadlock. Under
READ COMMITTED each statement after the locks sees the other writer's committed rows, so
the reads in step 3 are current. Database tests race two writers for the last piece of a
product, and show that a writer waits for the lower product row without holding the
higher one.
The ordering tests are deterministic: they wait until the second session is blocked
(`pg_blocking_pids`) instead of sleeping.

A checkout must also take step 1 (`bake_day` `FOR SHARE`) before it inserts an order,
so a charity change (`FOR UPDATE` on the same row) waits for it and then counts it.

Update 2026-11-25 (ADR 0038): after its capacity locks a checkout also locks the `product`
rows of its cart `ORDER BY id FOR SHARE` (`catalog::products::lock_for_order`), then the
`company` row `FOR SHARE` (`catalog::company::lock_kitchen_may_contain`), and reads the
allergen approvals only after that. A staff edit that clears an approval (product
allergens, the kitchen may-contain list) waits for the checkout to commit, so no order is
placed against an approval revoked while it ran. These rows are leaves in the lock order:
the staff writes to them are single statements that hold no other lock, so they cannot
close a cycle with a checkout.

**Orders come in through a trait, read after the locks.** The orders table lives in a
higher crate, so bakedays cannot query it. Functions that need orders take
`&impl OrderSource` and call it inside their own transaction (a savepoint when the
caller already holds one), after taking the locks: `ordered` for capacity
(`extras::add/update`), `count` for the charity rule
(`days::set_charity` locks the bake day row `FOR UPDATE` first). Reading orders before
the locks would let a checkout commit in between and oversell. Until the orders slice
exists, callers pass `NoOrders`. `range::availability` also takes an `OrderSource` but no locks: it is a
display read (stock shown in the shop), and no writer may decide on it. A test with a table-backed fake shows a staff extra
waiting for a checkout's locks and then seeing its order lines. The pure rule lives in
`bakedays::capacity` and is property-tested: accepted requests never oversell, and the
remaining count is exactly what still fits.

Smaller choices in the same change:

- Extra production references the product, not the day's range. Extras of a product
  that is not on the range (granola for SumUp, say) are not limited; extras of a product
  on the range count against its maximum.
- Lowering an extra is always allowed, even when the day is already over capacity
  (after lowering a maximum). Only an increase is checked.
- Lowering a product's maximum (`set_product`, `update_product`) is a limit change by
  staff, not a write that takes capacity. It is allowed; the remaining count then shows
  zero.
- A new bake day gets one pickup slot per active window of the location on that weekday.
  The deadline is the earliest of their default deadlines. An online date with no window
  is refused; staff add a window first. A production-only day may have no window: it
  then has no slots and no deadline, and never gets a lead-time warning. The lead-time
  warning itself follows the owner's sourdough rule (ADR 0006, update 2026-11-24).
- A deadline is never after `bake_starts_at`, and `menu_publish_at` never after the
  deadline (CHECKs and validation).
- Copying a day keeps local wall-clock times: every timestamp moves by the same number
  of calendar days in Europe/Amsterdam, so a Saturday 11:00 slot stays 11:00 across a
  clock change. Range and slots are copied; extras, status and cancel message are
  not. An archived charity is dropped from the copy and `CopiedDay.charity_dropped`
  says so. `repeat_weekly` copies all weeks or none.
- One pickup location has at most one bake day (not cancelled) per date. `create`,
  `copy_to` and `add_slot` take `pg_advisory_xact_lock(date, location)` for each target
  location in ascending order, then check, then insert, so two concurrent writers cannot
  both pass the check. Days without slots (production-only, no window) use location 0,
  so there is at most one such day per date. A violation is `DateTaken`.
- Dates travel as days since 1970-01-01 (`db::time`), like the other jiff types.
- `bake_starts_at` is entered per day. The spec has no default rule for it. Replaced by
  ADR 0027: the server derives it (05:00 on the bake date).

**Update 2026-12-09: "Ready to open?"** A planned Bread Drop that sells online shows a
checklist near the top of its page (`bakedays::ready`). Opening (`days::open`, by staff or
by the job at `opens_at`) runs the same `ready::check` on the row it locked and refuses with
`Error::NotReady` and every "must fix" line, so the card and the action cannot disagree.
The job reports such a day as refused and tries again on the next tick.

| Must fix (blocks opening) | Why |
|---|---|
| A pickup slot | Customers could not pick up (already enforced) |
| The order deadline has not passed | Already enforced by the status rule above |
| A product on the range that is active and sold online | Otherwise there is nothing to order |
| The kitchen-wide may-contain list is approved | Checkout refuses every order without it (ADR 0038) |
| Each active product sold online on the range has approved allergens | Checkout refuses it; allergens are never published unapproved (F10, F17) |

Worth a look, never blocking: the deadline less than a calendar day away in Amsterdam, no
charity (a normal sale, F4c), a product on the range that is not in the shop, no maximum,
a maximum of 0, and a maximum under half or over twice the one on the last earlier Bread
Drop that was not cancelled. The data model keeps `max_qty` optional, so a missing maximum
does not block. Labels (F18) are per batch after baking and a recipe is optional (F10), so
neither is checked here. An open Bread Drop is never re-checked: a check that fails after
opening does not close it.

Vandaag lists the planned Bread Drops whose opening time or deadline falls within 7 days
and that have something to fix, with a link to the card; each counts once in "things need
attention".
