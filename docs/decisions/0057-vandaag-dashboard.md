# 0057 Vandaag: the back-office home

Status: accepted, 2026-11-30

F25. `/staff` becomes "Vandaag": the date and how many things need attention, a row of
tiles, how far the current Bread Drop is, and a quick note for the logboek (F26, ADR 0058).
The layout follows choc-collab's Today page (MIT); only the idea and the tile shape are
taken, no code.

| Tile | Read function | Counts | Link | Who sees it |
|---|---|---|---|---|
| Allergenen | `catalog::products::unapproved_count` | Active products without an allergen approval | `/staff/products` | `EditAllergens` (owner, baker) |
| Etiketten | `production::label_check::blocked_on_day` | Batch products of the current Bread Drop whose label is blocked | Its batches | `Production` (owner, baker) |
| Kostprijs | `recipes::prices::cost_gaps` | Active products without a recipe, and with a recipe but no standard cost today | `/staff/costing` | `Costing` (owner) |
| Bestel-deadline | `bakedays::days::next_deadline` | Time left until the first future deadline of an online drop that is draft or open | That Bread Drop | `ManageBakeDays` (owner, baker) |
| Marge | `recipes::margin::margins` against `catalog::company::margin_threshold` | Active products with a negative or a thin margin today (ADR 0059) | `/staff/costing?marge=negatief#marges`, or `?marge=dun#marges` while none is negative | `Costing` (owner) |
| Te factureren | `reports::invoices::to_invoice` | Confirmed or picked-up on-account orders without an invoice, and their total | `/staff/business-accounts` | `Invoicing` (owner) |

| Choice | Why |
|---|---|
| A tile with nothing to do is dimmed but stays a link | The page behind it still has context; the dimming says nothing is pressing |
| "N dingen vragen aandacht" adds the counts of the visible tiles and 1 for an unapproved kitchen may-contain list. While that list is unapproved it blocks every label, so blocked labels are not counted on top. The deadline is not counted, and of the margin tile only the negative margins count | The deadline is information, not a task. A thin margin is worth a look when prices change, so its tile is not dimmed, but only a negative margin loses money on every piece |
| Current Bread Drop: today's, else the next one that is not cancelled (`bakedays::days::current_or_next`). Everyone with `ViewOrders` sees it; the links follow the role (production list and batches need `Production`, the pickup list `PickupList`) | Counter staff hand out bread and need the pickup list, not the batches |
| Per product one query (`production::progress::for_day`): ordered as on the production list (paid, confirmed, picked up), extras, planned pieces in batches not baked, actual pieces of baked batches (waste included). The bar is "gebakken" then "in een batch", scaled to what is to bake, or to what is made when that is more. The text says "N / M" with N baked and M to bake | One read for the whole card; the same orders the production list counts |
| The bar is an inline SVG with widths in attributes, styled by classes | No inline styles (design rules), like the chart component |
| Quick note: `POST /staff/vandaag/notitie`, `Production` permission, CSRF as every form. It writes `production::journal::add` for today in Europe/Amsterdam (the injected clock) and goes back to `/staff?opgeslagen=1`. The temperature takes one decimal with a comma or a dot. Mistakes come back with 422 and the values as typed | The logboek is a production record; today is the bakery's date, also around the clock change |
| Today's notes are listed under the form; the heading and each note link to today's logboek page (ADR 0058) | The day page shows the notes with the rest of the day |
| The tile markup lives in `templates/staff/home.html` and `design/staff.css` (`.tile`, `.progress-*`), not in a shared macro | Page patterns are being built elsewhere (ADR 0056); this page can adopt `page_header` later |

Deviations and follow-ups:

- Unpaid invoices are not tracked (ADR 0032 has no "sent" or "paid" state), so the tile
  shows what is still to invoice.
- The label tile computes the allergen roll-up of each batch of the day in memory: the
  ingredients, products and batch approvals are read once, but a batch with a sub-recipe
  still loads that sub-recipe's formula. The cost tile reuses `standard_costs`, which loads
  one formula per product with a recipe. Both are small at this bakery's size; batch them
  if the page gets slow.
- A product only in a batch (nothing ordered) shows "N / 0"; baked counts wasted pieces too.
  Revisit if the bakers find it misleading.
- The margin tile reads every product's standard cost a second time (after the cost tile).
  Small at this size; share one `standard_costs` read if the page gets slow.
