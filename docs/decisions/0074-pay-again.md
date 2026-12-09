# 0074 Pay again: several payments per order, no longer hold

Status: proposed, 2026-12-09. Extends ADR 0012 and ADR 0015.

A UX review found a failed or abandoned payment was a dead end. The order page said the
order was off and offered "Opnieuw bestellen" with an empty basket, while the old order
still held its bread for up to 15 minutes, so the last loaf could show as sold out to the
person who had just tried to buy it. A closed Mollie tab left "We wachten op je betaling"
with no way to pay, and asking Mollie again returned the same failed payment because the
idempotency key was one per order.

| Choice | Why |
|---|---|
| The status page offers "Betaal opnieuw" while the order waits for payment, its hold runs, its bake day is not cancelled or done, and none of its payments is `pending` or `authorized`. It shows after a failed, cancelled or expired payment, and for a payment that is still `open` (tab closed) once it was started at least two minutes ago (`orders::OPEN_GRACE`). Before it starts a new payment, the POST asks Mollie about every open payment of the order, and stops with "Betalen lukt nu even niet" when Mollie cannot answer | A pending or authorized payment is money on its way; a second payment then only invites a double charge. iDEAL stays `open` while the customer is in their bank app, and Mollie sends no webhook for `pending`, so only a lookup or some patience tells the two apart. The grace also turns a double click into one payment |
| **The hold is not extended.** A retry works only inside the order's original 15 minutes; a payment of any attempt must complete before `hold_expires_at`, as ADR 0012 already rules. The page says until when: "Je brood ligt nog tot 14:35 voor je klaar" | The spec counts an order whose payment completes within its 15-minute hold. Not extending keeps that rule, the capacity and slot counts, the release job and the hold limits of PR #136 as they are: one order is still one hold, and nothing can keep bread reserved longer than a checkout does. A failed iDEAL payment usually comes back within a minute or two, so most customers have most of the 15 minutes left |
| At most four payments per order (`orders::MAX_PAYMENTS`), counted from the order's `payment` rows. After that the page says paying did not work a few times and that the bread comes free at the end of the hold, after which the customer can order again | Bounds the Mollie payments one order can create; four tries in 15 minutes is more than a customer needs. Linking to a new order earlier would hit the customer's own hold |
| The idempotency key is per attempt: `order-<id>-payment` for the first (unchanged), `order-<id>-payment-<n>` for attempt n, with n = recorded payments + 1 (`NextPayment::idempotency_key`) | A create whose answer was lost is not recorded, so the next try gets the same key and Mollie returns the same payment. Two presses at once read the same count and also share a key. A real retry has one more row and gets a new payment |
| `orders::next_payment` decides under the order row lock and is the only way to start a payment, at checkout as on the status page. After Mollie answers and the payment is recorded, the server reads the order and its payments again; if an earlier payment was paid or started settling meanwhile, or the hold ran out during the call, it sends the customer to the status page, not to Mollie | The lock makes the check wait for a payment being recorded at that moment. The re-read keeps a customer who paid in another tab from being sent to pay again, and nobody is sent to pay a payment that can only be refunded |
| Several payments on one order need no new rule in the webhook: each is recorded and settled by its own id. `mark_paid` takes the first paid one; any later one is `refund_due` with `paid_twice`, the order stays paid once with one donation allocation. A late failed, cancelled or expired report of an older payment changes nothing (ADR 0012) | That path existed; tests now cover it with two payments. The paid page adds "Je hebt twee keer betaald. Het dubbele bedrag betalen we terug." |
| A full load of the status page asks Mollie about every payment of the order that is still open, pending or authorized, not only the latest, each at most once per ten seconds. The page keeps polling while the order waits for payment, also after a failed attempt | The older payment paid in another tab must be found even if its webhook is late; a failed attempt is not the end of the order |
| Who may press it: whoever has the status link, the same rule as for seeing the page. The POST shares the checkout rate limit (`CHECKOUT_BURST`, `CHECKOUT_PERIOD`) and the usual CSRF rule (ADR 0073) | The link is an unguessable token; pressing it only starts a payment for the same amount on the same order |
| The hold-limit message at checkout links to "your" order only when the session placed it (`held_order`, kept for every checkout in this browser) and it still waits within its hold. Never an order found by the email address in the form | Anyone can type anyone's email address |
| The confirmation page says what to do if you cannot come (let us know through the contact form) and where to find the order again (the link in the confirmation email, or Mijn bestellingen). It promises nothing about refunds | Customers cannot cancel in the shop, and the spec has no refund rule for a customer who cannot come |
| The confirmation email subjects carry the pickup: "Bestelling 2026-0042: ophalen za 12 dec 11:00–12:00", and "Bestelling 2026-0043 op rekening: ophalen …" for orders on account | People look for the time in their inbox on the morning of the bake day |

The e2e crate has a flow for it: a failed payment, "Betaal opnieuw" on the status page, the
second payment paid.

Open:

- A retry pressed in the last seconds of the hold, whose payment Mollie creates in time,
  can still be paid after the hold and is then refunded (`hold_expired`), as for a first
  payment. Mollie's `expiresAt` is not sent yet.
- Not checked against Mollie: whether it replays an error answer for an idempotency key.
  If it does, a failed create blocks that attempt until the key expires (one hour), as
  the single key per order did before.
- A `paid_twice` payment is marked refund due and not refunded automatically. Staff refund
  it from the order page, the bakery and the customer get an email, and Today lists it
  until it is done (ADR 0012, "Refunding a payment that has to go back"). The status page
  then says "Het dubbele bedrag hebben we teruggestort."
