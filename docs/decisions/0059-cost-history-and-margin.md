# 0059 Cost history and margin health

Status: proposed, 2026-11-30

F16a: per product, the days its standard cost changed and why, its margin with a health
pill, and its cost split by ingredient group. This ADR covers the library
(`recipes::history`, `recipes::margin`, `catalog::company::MarginThreshold`) and the screens
(below). Standard cost is as in ADR 0045.

| Choice | Why |
|---|---|
| No snapshot table. The history is worked out from the price history (`ingredient_price`, append-only) and the recipe's versions | Everything needed is already stored, except when a version was put in use (below) |
| **Versions in use** (amended 2026-11-30): `recipes::recipes::set_current` records each switch in `audit_log` (ADR 0058), and `history::version_uses` uses those switches, each from when it was made. **Approximation** for what was in use before the first recorded switch (switches made before recording started on 2026-11-30, and recipes never switched since): `history::version_uses` takes the frozen versions up to the number of the version current then (the version the first recorded switch replaced, or else the current one), in version order, each in use from when it froze; the first counts from the start. A version that is still a draft when it is the one current then counts from the start on its own, so making a draft current without a recorded switch collapses the history to that draft from the start. Versions after it are left out. A version the first recorded switch replaced but that froze only after that switch counts from the start on its own | `frozen_at` is the best existing source: a version freezes at its first batch or by hand, which is usually when it starts being baked. Nothing stored the switch times before. Both rules end at the current version, so the history ends at what `prices::standard_costs` shows |
| A version counts from the day (Europe/Amsterdam) it froze, like a price counts from its valid-from day | The standard cost is a cost per day |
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
- Before the first recorded switch the version history is approximate (see above): a
  switch back to an older version, a version frozen long before it was put in use or out
  of version order, or a version that was never in use but lies between two that were,
  all show wrongly there. Recorded switches show them as they happened; several switches
  on one day count as one change to the last version of that day.
- F11e still uses the version in use now for its standard fallback (ADR 0045); it could
  use `CostTimeline::version_on` later.

## Screens

| Choice | Why |
|---|---|
| Health shows as a pill and a row edge in one tone: gezond ok, dun warn, negatief alert, onbekend neutral without an edge (ADR 0055). The pill always carries the word | Colour is never the only cue |
| Products list (only with `Costing`) and Kostprijzen get two columns, Marge (percentage) and Gezondheid (pill). Kostprijzen filters with chips per health on `?marge=gezond\|dun\|negatief\|onbekend` (and `#marges` to land on the list), each with its count; a health filter lists active products only, like the Vandaag tile, and an unknown value shows all | The owner sees the problem products in one click; Vandaag links to the same filter (ADR 0057) |
| The product cost page uses the detail layout (ADR 0056): the health as a chip, the cost lines and the history in the main column; a Berekend card (price excl. BTW, cost, margin per piece and %) and the breakdown in the aside | Same pattern as the other detail pages; nothing on it is edited |
| The breakdown is a stacked SVG bar (`components::StackedBar`, `chart.html`) with widths in attributes and a legend listing each group with its cents per piece. The bar is `aria-hidden`; the legend is the text | No inline styles; the legend adds up to the cost per piece shown next to it |
| Kostprijsgeschiedenis covers the last 12 months: from the day after today a year ago, up to today, newest first: date, what changed (versie n, or ingredient old → new price per kg), before, after and the difference. Unknown shows as "onbekend"; a margin % without a price shows "–". A note says version dates are approximate, only when a listed version event comes from before the first recorded switch (`CostChange::Version { approximate }`, from `VersionUse::approximate`) | A recorded switch has its real date; only the approximation (Limits above) is a guess |
| The threshold is a field on Instellingen that saves on its own (`POST /staff/settings/veld/margin_threshold`, `Settings` permission, CSRF), whole numbers 0 to 100, 422 with the value as typed otherwise | Instellingen saves as you go (ADR 0056) |
