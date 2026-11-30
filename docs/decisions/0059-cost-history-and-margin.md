# 0059 Cost history and margin health

Status: proposed, 2026-11-30

F16a: per product, the days its standard cost changed and why, its margin with a health
pill, and its cost split by ingredient group. This ADR covers the library
(`recipes::history`, `recipes::margin`, `catalog::company::MarginThreshold`); the screens
follow in a later change. Standard cost is as in ADR 0045.

| Choice | Why |
|---|---|
| No snapshot table. The history is worked out from the price history (`ingredient_price`, append-only) and a new append-only table `recipe_version_use`: one row each time `set_current` puts another version in use, with the time | ADR 0045 noted there was no history of `current_version_id`. Neither `frozen_at` (a version freezes at its first batch or by hand, not when it is put in use) nor `audit_log` (orders only) gives it. A row per switch also keeps a switch back to an older version, which a column on `recipe_version` would lose |
| A recipe without rows has had its current version since the start. Its first switch adds a row without a time for the version it replaces, then the row for the new one | Nothing recorded switches before this table, and the current version is the best we know for that past. `recipes::create` and existing recipes need no rows, so code from before the migration and data from before it keep working |
| A version counts from the day (Europe/Amsterdam) it was put in use, like a price counts from its valid-from day. Switches are kept in the order recorded (they run one at a time under the recipe graph lock); of several on one day the last counts. Taking the version in use again records nothing | The standard cost is a cost per day. The version in use today is then always `current_version_id`, so the history ends at what `prices::standard_costs` shows |
| **Standard cost on a day**: the version in use that day at that day's prices, scaled with the dough per piece, exactly as ADR 0045 (`PieceCost::per_piece`) | One rule for today and the past; a property test checks every event against `PieceCost` on a separate price lookup |
| **An event** is a day D in the period on which a price of an ingredient of the recipe (sub-recipes included, also a version used at some time) starts, or a version is put in use, and the cost per piece in cents on D differs from D − 1. Before = cost on D − 1, after = cost on D, difference = after − before when both are known. Its changes are the version put in use, then each ingredient of the version in use on D or D − 1 whose price differs from the day before (old price `None` when it had none) | Days whose changes leave the shown cost the same (the same price entered again, an ingredient the recipe does not use, a change under half a cent) are noise. A day with several changes is one event, so before and after stay the costing function's figures exactly |
| Unknown counts as a value: from unknown to known (the last missing price entered) is an event without a difference; unknown to unknown is none | It is the day the cost first becomes visible |
| The period is a parameter (`from`, `to`, both included). Events are oldest first | The screen picks the period (e.g. the last 12 months) |
| **Margin** = sale price excluding BTW − standard cost per piece. Price excluding BTW is `VatRate::net_part` of the price including BTW: BTW = price × rate ÷ (100 + rate) rounded half up to cents (no ties, because 100 + rate is odd), and the rest is the price excluding. A pay-what-you-want product uses its suggested price | The same rounding as the sales reports, so a product's figures agree everywhere |
| **Margin %** = margin ÷ price excluding BTW, in tenths of a percent rounded half up; none for a price of 0 | Percentages show with one decimal (ADR 0053) |
| **Health**: onbekend without a standard cost; negatief when margin < 0; gezond when price > 0 and margin × 100 ≥ threshold × price excluding BTW; otherwise dun. Compared exactly, not through the rounded percentage | A margin of 39,96% must not show as 40,0% and gezond. Exactly the threshold is gezond; exactly 0 is dun |
| The threshold is `company.margin_threshold_pct`: whole percent, 0 to 100, default 40 (a CHECK and `MarginThreshold::new`) | Owner: "gezond ≥ 40%" as the default, and adjustable |
| **Breakdown** by ingredient role (flour, water, starter, other, in that order; a role without ingredients is left out), from the standard cost's priced lines: exact millicents for the 1000 standard pieces, and cents per piece split from the rounded cost per piece by largest remainder so they add up to it exactly | A stacked bar must add up to the figure next to it. There is no packaging cost yet; it would become its own group when it exists |

Limits:

- The dough per piece and the product's recipe link are today's; their past values are
  not kept. A changed dough weight moves the whole history.
- A version still a draft can change its lines; the history uses its lines as they are now.
- Switches before this migration are unknown: the version in use then counts from the start.
- A deleted draft version takes its rows with it.
- F11e still uses the version in use now for its standard fallback (ADR 0045); it could
  use `CostTimeline::version_on` later.
