# Bread Drop implementation waves

The first four waves cover a complete sale, bake, pickup and payout. Waves 5–7 simplify buying and daily work. The last two give customers more information and control. Requirement IDs refer to [the specification](spec.md).

| Wave | Requirements | Work | Acceptance check |
| --- | --- | --- | --- |
| 1 | F1, F9, F13, F25 | [Readiness and operations](decisions/0076-order-email-recovery.md) | Block an incomplete opening, repair a failed confirmation once and verify the last backup. |
| 2 | F3–F6, F9, F11, F12, F25 | [Payment methods and recovery](decisions/0077-payment-recovery.md) | Recover a missed callback after restart, preserve a valid hold and route late money to the refund queue. |
| 3 | F1, F4a, F7–F8, F10, F14a, F17 | [Production and pickup](decisions/0078-production-and-pickup.md) | Reconcile rejected bread and extras, test overnight pickup and check warnings on screen and paper. |
| 4 | F4b–F4d, F6, F11a–F11e, F13, F25 | [Charity settlement](decisions/0079-charity-settlement.md) | Reconcile invoice receipts, refunds, prepared transfers and later corrections to the cent. |
| 5 | F1a, F3–F5, F10 | [Product photos and checkout](decisions/0080-products-and-checkout.md) | Restore photos from backup and edit a basket after a stock conflict without losing the order details. |
| 6 | F1, F6–F8, F13, F14a, F15, F24–F26 | [Today, navigation and search](decisions/0081-today-and-search.md) | Check overlapping drops, phone pickup, keyboard search and role restrictions. |
| 7 | F6–F8, F11, F12, F14a, F16, F25, F26 | [Closing and planning](decisions/0082-drop-closing.md) | Reconcile a bake including uncollected orders, unknown quantities, rejects and leftovers. Check the next plan. |
| 8 | F4c, F4d, F9, F11b–F11e, F12 | [Results and contribution history](decisions/0083-public-drop-results.md) | Check publication controls, privacy across totals and individual accounts, and export the same history. |
| 9 | F3, F4, F4a, F6, F8, F9, F9a, F12 | [Pickup changes and waitlist](decisions/0084-customer-pickup-and-waitlist.md) | Race for the last slot, then release a hold and verify confirmation, notification limits, unsubscribe and cleanup. |

## Rollout

Run the full checks, browser flows and a throwaway backup restore before release. Rehearse a normal drop and a sick-day cancellation with test data. Follow the [go-live checklist](go-live.md) for live checks. The owner sends transfers through the bank and decides whether to publish a result.

Keep the two customer settings off initially. After three drops, review checkout failures, shortages, pickup exceptions and support requests. Decide separately whether to offer pickup changes and availability emails. After ten drops, compare demand, repeat orders, waste, saved donations and manual corrections. Voting stays optional and built-in marketing stays off by default.

Delivery, subscriptions, till, bookkeeping, forecasting, F23, customer ordering on account and further financial charts stay outside these waves. Defer F22 and a dedicated AI machine.
