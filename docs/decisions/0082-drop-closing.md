# 0082 Finishing a Bread Drop

F6–F8, F11, F11c, F12, F14a and F26.

The baker and owner can finish a closed Bread Drop after baking starts
and all active payment holds have been paid, cancelled or expired.
Finish uses the existing done state (ADR 0008). A batch still in production
must have its result recorded first because done locks the batches.
An order stays uncollected until someone records its pickup.

The summary reads current order and batch totals. Usable pieces are baked
minus rejected. Leftovers are usable pieces less collected pieces. A missing
batch result stays unknown. Staff record freezer, counter, giveaway and
discard counts separately from the planned extras and freezer labels.
Saving a correction writes an audit entry. Identical saves and repeat
finishes have no effect. If a late pickup leaves too few pieces, the summary
asks staff to check the counts.

Planning shows the last finished bake of each product with the same ordering
mode, plus the previous finished Bread Drop’s note. Staff leave customer
details out of that note. These figures never set quantities.

Only the owner sees sales and ordering metrics. Sales use the same refunds as
the sales report. Checkout completion counts paid online orders per online
order created. The clock starts at the recorded opening for time to sell out.
Capacity excludes planned extras and excludes temporary holds from sales.
Returning customers are distinct customers with a firm order on an earlier
bake date. Erased customers contribute only to the overall order counts.
Interventions count staff actions on orders, excluding routine pickup ticks.
Saving a donation counts the paid order’s original choice, even after assignment.
