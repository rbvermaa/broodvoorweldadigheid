# 0067 Average paid per product

Status: proposed, 2026-12-07

F11: the owner sees what customers paid per piece, per product, on a Bread Drop's page and
in the report `/staff/reports/average-paid` (per product over a period, and per Bread Drop
and product). The Bread Drop's page also shows the drop's money. The numbers come from
`reports::average_paid`.

| Choice | Why |
|---|---|
| The orders are the ones the sales report counts (`facts::orders`: paid, confirmed, picked up, refunded, or cancelled after payment) | One rule for what a sale is (ADR 0017, ADR 0028) |
| **Average** = sum of qty × unit price ÷ sum of qty, per product, rounded half up to a cent with integers (`average_paid::average`) | Weighted by pieces; the pay-what-you-want table of the sales report uses the same rule |
| **An order refunded in full is left out** of the averages, lowest and highest | Nobody paid for it. After a sick-day cancel a drop would otherwise show averages for bread that was never sold |
| **A partly refunded order counts in full, at the prices on its lines** | A refund is an amount on the order, not on a line. The sales report splits it over the lines by estimate (ADR 0017); an estimate would move a product's average without anyone having chosen that price |
| **Orders on account are left out** of the averages | A business pays an agreed price; it says nothing about what customers choose |
| Fixed-price products are listed too, with an empty suggested price. The suggested price is the average over the pay-what-you-want lines only | The owner sees every product sold; a fixed price is not a suggestion |
| The report's period selects **Bread Drops by bake date**, with or without a charity, as the donations report does. The sales report selects by the day an order was paid | The breakdown is per drop: selecting by payment day would cut a drop in two at the edge of a period, and the report would disagree with the drop's own page |
| **The drop's money** on its page: sales including BTW of every counted order (orders on account included, also shown apart), refunds, sales after refunds, and the amount for charities. Refunds are taken off as the sales report does (`OrderFact::net_lines`: never more than the order). The amount for charities is the drop's row of the donations report (`donations::drops`) | The page shows the same numbers as the sales and donations reports; a test compares them |
| The card shows only for staff who may open the reports (`ViewReports`, the owner); for others its queries do not run | Reports are for the owner (F11), and the card shows the same money. The owner can widen it later |

Limits:

- The pay-what-you-want table of the sales report uses the same rules and the same code
  (`average_paid::pay_what_you_want`): orders on account and orders refunded in full are
  left out, a partly refunded order counts in full. It lists only products with a
  pay-what-you-want line, by name; such a product's fixed-price lines count too, as
  they do here. It still selects orders by payment day, as the rest of the
  sales report does, so for the same dates its averages differ from this report when an
  order is paid in one period for a Bread Drop in another. The page says so and links to
  this report.
- The CSV column names are Dutch, like the other report exports.
