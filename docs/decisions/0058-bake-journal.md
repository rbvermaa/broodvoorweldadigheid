# 0058 Bake journal (logboek): data layer

Status: accepted, 2026-11-30

F26 (the logboek; the spec gets the ID with the back-office docs). Staff write short notes
per day, with the kitchen temperature and humidity, and see them next to what happened
that day. This ADR covers the table and the store in `production::journal`; the screens
and the quick note on Vandaag come later.

| Choice | Why |
|---|---|
| A module in `production`, not a new crate | The day view reads batches, bake days, recipe versions, prices and products. `production` (layer 5) already sits above all of them and owns batches. A crate of its own would add a build unit for one module |
| `journal_entry`: `day` (a date in Europe/Amsterdam, chosen by the writer, not after today), `note` (trimmed, at most 2000 characters), `kitchen_temp_tenths_c` (0–500, so 0.0–50.0 °C), `humidity_pct` (whole percent, 0–100), `staff_user_id`, `created_at`, `updated_at`. The table checks the same limits | Tenths because kitchen thermometers show one decimal; humidity meters show whole percent. A day of its own lets someone write up yesterday. A note may be empty when a measurement is given, so a reading alone is an entry |
| Only the author edits an entry (`Error::NotYours`); nobody deletes one | It is the writer's own record. Removing is not asked for yet |
| A deactivated staff user, or one deleted from the table (`ON DELETE SET NULL`), shows as `Author::Removed`; the entry stays and nobody can edit it | Staff are deactivated, not deleted (`auth::staff::deactivate`). The note is the bakery's history; the name of someone who left is not needed to read it |
| The day view merges entries and activity lines, oldest first; an entry counts at its `created_at`. Activity after "now" (the injected clock) is left out | One timeline. A note written later about the day sorts after what happened |
| Day boundaries are computed in Rust with jiff (Europe/Amsterdam) and passed to SQL as timestamps | The same time zone rules as the rest of the code (ADR 0004); DST days are 23 or 25 hours long |
| `months(before, limit)`: months with activity or entries, newest first, each with its days and counts; `older` is the cursor for the next page | The list page is "days grouped by month"; empty months are skipped |
| Activity lines carry a `Kind`, a typed `Subject` (ids, batch code, recipe, product or ingredient names, piece counts, price) and a link path. No Dutch text | The UI words them through Fluent. They read only production tables and the batch `promote` audit entries, never orders or customers |

Activity kinds and where they come from:

| Kind | Source | Link |
|---|---|---|
| `drop-opened`, `drop-closed`, `drop-cancelled`, `drop-done` | `audit_log` `bake_day` `opened`, `closed`, `cancelled`, `done`; `automatic` when a job made the change (`system:` actor). Fallback for drops changed before this was recorded: `opens_at` when the status is open, closed or done and no `opened` entry exists, `cutoff_at` when closed or done and no `closed` entry exists (online drops), marked `scheduled` | `/staff/bake-days/{id}` |
| `batch-started`, `batch-mixed`, `batch-baked` | `batch.created_at`, `mixed_at`, `baked_at`, with planned, actual and wasted pieces per product | `/staff/bake-days/{day}/batches/{id}` |
| `batch-label-approved` | `batch.allergens_approved_at` | same |
| `recipe-version-frozen` | `recipe_version.frozen_at` | `/staff/recipes/{id}/versions/{version}` |
| `recipe-version-from-batch` | `audit_log` batch `promote` | same, for the new version |
| `recipe-version-in-use` | `audit_log` `recipe` `taken_into_use` (`recipes::recipes::set_current`) | same |
| `ingredient-price-added` | `ingredient_price.created_at` | `/staff/ingredients/{id}` |
| `product-approved` | `audit_log` `product` `allergens_approved`, one per approval, plus the current `product.allergens_approved_at` when it has no entry | `/staff/products/{id}` |
| `kitchen-may-contain-approved` | `audit_log` `company` `may_contain_approved`, plus the current `company.may_contain_approved_at` when it has no entry | `/staff/products/may-contain` |

Recorded events (amended 2026-11-30). Bake day status changes, versions taken into use and
allergen approvals are written to `audit_log` in the same transaction as the change, so a
rolled-back change leaves no entry. The writer moved from `orders::audit` down to
`db::audit` (layer 1); `orders::audit` re-exports it. `bakedays`, `recipes` and `catalog`
sit below `orders` and could not call it there. One table with an index on
`(entity, action, at)` instead of a table per crate: the rows have the same shape, and the
log is already append-only. `bakedays::days::{open, close, finish, cancel}` take the
`Actor`: staff by hand, `system:bake-days` for the jobs tick. Recorded drop lines include production-only
days (closed from draft, cancelled, done): they are real bake-day activity. `recipes::recipes::set_current`
takes the clock and the staff user, and records nothing when the version is already current.
`recipes::recipes::taken_into_use` gives the history per recipe.

Nothing is backfilled: the times were never stored. The current approval of a product or
the kitchen list is read from its own columns when no entry matches it, so it still shows.

Gaps that remain:

- Drops opened or closed before the recording started show at the scheduled time, marked
  `scheduled`; a drop cancelled or done before then has no line.
- Versions taken into use before the recording started have no line, nor has version 1,
  current from the recipe's creation.
- Approvals replaced or cleared before the recording started.
- Corrections of actual pieces after baking: the baked line shows the current numbers at
  the first `baked_at`.

Privacy: journal entries hold staff notes, never customer data, and the activity lines do
not read orders or customers. The F12 export and erase (ADR 0031) do not touch the journal.
Follow-up for the screens: a hint under the note field not to write customer names.

Follow-ups:

- The month list scans the activity tables without time indexes, once per month on a
  page. Fine at this size; add indexes if the page gets slow.
