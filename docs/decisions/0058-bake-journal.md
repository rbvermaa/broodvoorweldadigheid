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
| `drop-opened` | `bake_day.opens_at`, when the status is open, closed or done (online drops) | `/staff/bake-days/{id}` |
| `drop-closed` | `bake_day.cutoff_at`, when the status is closed or done (online drops) | `/staff/bake-days/{id}` |
| `batch-started`, `batch-mixed`, `batch-baked` | `batch.created_at`, `mixed_at`, `baked_at`, with planned, actual and wasted pieces per product | `/staff/bake-days/{day}/batches/{id}` |
| `batch-label-approved` | `batch.allergens_approved_at` | same |
| `recipe-version-frozen` | `recipe_version.frozen_at` | `/staff/recipes/{id}/versions/{version}` |
| `recipe-version-from-batch` | `audit_log` batch `promote` | same, for the new version |
| `ingredient-price-added` | `ingredient_price.created_at` | `/staff/ingredients/{id}` |
| `product-approved` | `product.allergens_approved_at` | `/staff/products/{id}` |

Gaps (nothing records them; we did not add logging for this slice):

- When a Bread Drop opened or closed. The status says it happened, not when. The lines use
  the scheduled `opens_at` and `cutoff_at` and are marked `scheduled`; a drop opened or
  closed by hand early shows at the planned time, and an open drop without `opens_at` shows
  no opening line.
- When a Bread Drop was cancelled. No time is stored, so there is no line.
- When a recipe version was taken into use (`recipe.current_version_id`). No time is
  stored. Freezing is recorded and shown.
- Earlier product approvals. `product.allergens_approved_at` keeps only the current one; a
  cleared approval leaves nothing. The kitchen may-contain approval is not shown.
- Corrections of actual pieces after baking: the baked line shows the current numbers at
  the first `baked_at`.

Privacy: journal entries hold staff notes, never customer data, and the activity lines do
not read orders or customers. The F12 export and erase (ADR 0031) do not touch the journal.
Follow-up for the screens: a hint under the note field not to write customer names.

Follow-ups:

- The month list scans the activity tables without time indexes, once per month on a
  page. Fine at this size; add indexes if the page gets slow.
