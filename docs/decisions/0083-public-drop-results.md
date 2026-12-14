# 0083 Bread Drop results and personal contribution history

F4c–d, F9, F11b–e and F12.

The owner can publish a result for each closed or finished charity Bread Drop
from the donation report. The global publication switch still controls every
public page. A cancelled drop has no public result. The public page uses the
shop's published photo and upcoming calendar. A bread count requires at least
five unrefunded orders containing only products marked sliceable or with a
loaf photo.

The totals and result pages use a single calculation. Apply ADR 0040 to the
actual allocations per drop and recipient, including saved gifts. Check both
the sum for each drop and the sum across drops for each recipient. Hide the
entire breakdown, including recipient names, if any part is unsafe. When a
drop has multiple recipients and a group of fewer than five orders, also
hide the all-time amounts of those recipients. Otherwise combining totals
across several drops could reveal a single redirected gift.
Hide the amount transferred if a payment
group could identify a single gift or a later refund awaits correction.
The Dutch share text uses the same visible amounts. Staff copy it manually.
Figures can still change after publication when customers choose a charity
or receive a refund.

The customer account and privacy download use the same query scoped to the
signed-in customer. They show paid, refunded and transferred amounts and the
chosen charity. Erased accounts cannot read the history. No new personal data
is retained for the result page.
