# 0079 Invoice payments and charity transfers

F4b–d, F6, F9, F11a–e, F13 and F25.

An order on account remains a confirmed sale at the agreed price. Its confirmation
names the intended charity. The owner records the day and full amount received for
an invoice containing charity orders. A unique receipt creates one allocation per
charity order in the same transaction. A mixed invoice still includes ordinary
sales in its total. Only charity lines contribute to the payout. The owner records
a bank refund for a whole charity order separately. These records keep the invoice
intact and never call Mollie.

Each charity can have one prepared transfer. It holds the eligible amounts and
refunds per allocation. Before sending the payment manually, the owner refreshes
the screen and checks for changes. Recording the bank reference repeats the check.
If the balance changed, the owner can discard the unsent preparation or confirm
that the original amount was already sent. In the latter case the next transfer
includes any corrections. Preparation never marks a donation as transferred.

The payout and contribution reports use the same refunds. The per-euro figure
requires all fees and ingredient costs. Costs never reduce charity proceeds.
