# 0015 Webshop: pages, cart, checkout and the Mollie webhook

Status: proposed, 2026-11-24

| Choice | Why |
|---|---|
| Routes: `/drops` (12 weeks ahead), `/drops.ics` (a month back to a year ahead), `/drops/{id}`, `POST /drops/{id}/mandje`, `/drops/{id}/afrekenen`, `POST /drops/{id}/bestellen`, `/bestelling/{token}`, `POST /webhooks/mollie` | One page per drop; the drop page holds the menu and the cart |
| The cart is `orders::Cart` in the session, for one drop. Adding from another drop replaces it and says so | The session already exists for CSRF. Checkout prices and checks the cart again, so a tampered cart gains nothing (ADR 0012) |
| Cart changes are one form per product tile and per cart line, posted with htmx; the server answers with the whole cart panel and a Dutch message, also for refusals (200, since htmx does not swap 4xx). Without JavaScript the post redirects back, or shows the page with the message (422) | Server-side validation only; one swap target |
| Stock on the menu and in the cart check is `range::availability`, a display read. Checkout decides under the locks | ADR 0008 |
| Product tiles take `components::ApprovedAllergens`, which only `from_catalog` builds, from `published_allergen_info()`. Without approval the tile says the allergen information follows, shows no allergens or ingredients and cannot be ordered | ADR 0009 open item; spec: never publish unapproved allergen data. `orders::checkout` refuses such products anyway |
| Checkout runs `orders::checkout` (web channel; it checks the deadline itself, ADR 0011), then `create_payment` with all four methods, metadata order id, redirect `PUBLIC_URL/bestelling/<token>`, webhook `PUBLIC_URL/webhooks/mollie` and idempotency key `order-<id>-payment`. The payment is recorded as `open` (`orders::payment_started`) and the customer gets a 303 to Mollie's checkout URL | Mollie replays the first answer for the same key, so a retried create never makes a second payment for one order |
| When the create fails, the order stays pending until its hold runs out and the customer sees "Betalen lukt nu even niet" with the cart restored | No cancel action for a pending order yet; the hold is 15 minutes |
| A cart that costs € 0 (only zero-priced products) is refused by `orders::checkout` with `Error::FreeOrder` before any hold or order exists; the customer sees "Je mandje kost € 0" | Mollie takes no payment of € 0, and every retry would fail the same way. Pay-what-you-want minimums are above zero already |
| Checkout gives its database connection back before `create_payment` and takes a new one to record the payment; the status token is read on its own connection first | A slow Mollie (up to 15 s) would otherwise hold one of the pool's ten connections per checkout and starve the other pages |
| Pages read the session before they take a database connection | The session store takes its own pool connection; holding one while waiting for another can stall every request on a full pool |
| A cart line whose product left the menu (archived, not sold online, unapproved or off the range) stays in the cart panel as "Niet meer beschikbaar", outside the total and with its remove button. Checkout keeps refusing it | The customer sees why checkout refuses and can remove it |
| No Mollie `expiresAt`: Mollie's create-payment API has no request field for it (`expiresAt` is read-only; `dueDate` is a date, not a time). A payment that completes after the hold is recorded as refund due by `mark_paid` | ADR 0012 assumed the field exists |
| The status page uses `order.status_token`, a `uuid` from `gen_random_uuid()` in a new migration, never the order number | Order numbers are sequential |
| The status page polls itself over htmx every 3 s while waiting and stops once final. Every full load (not the polls) asks Mollie through the webhook code while the latest payment is open, pending or authorized, whatever the order shows, in case the webhook is late or cannot reach a local machine. A payment that completed after the hold then goes through `mark_paid` as refund due with its cancellation email, and the page says the money goes back; that text shows for any paid payment on a cancelled or refunded order | One extra GET at Mollie per visit, none per poll. A late payment must not stay recorded as open. A server asks Mollie about one payment at most once per 10 s (`PaymentLookups`, in memory), so a status link cannot be used to hammer Mollie |
| Shown status: paid, confirmed or picked up = paid; pending with the latest payment failed or canceled = failed; expired payment, passed hold or cancelled `hold_expired` = expired; else waiting | |
| The webhook sits outside the session and CSRF layers (merged next to `/health`), takes the body as bytes, uses `payments::parse_webhook_body`, then `get_payment`. Paid goes to `orders::mark_paid`; other statuses go to `orders::record_payment_status`, which updates the payment row and never the order. 400 for a malformed body; 200 for an unknown payment, a payment without order metadata, one recorded for another order (logged as error) and every recorded outcome; 503 when Mollie or the database fails, so Mollie retries | Mollie retries non-2xx answers; a 4xx for unknown ids would only cause retries. Repeats change nothing (ADR 0012) |
| A payment row now exists from the moment the payment is created (`open`), and `mark_paid` turns it into `paid` in place. Reports must count `status = 'paid'` rows only | Keeps every Mollie payment visible to staff, also failed ones |
| Rate limit: the checkout POST only, 5 at once then one per 12 s per client, outermost, with its own session and CSRF layers (ADR 0007 open item) | A blocked client costs no session write. Cart and page views are not limited |
| CSP `form-action 'self' https://www.mollie.com` | Browsers apply form-action to the redirect after the checkout post |
| Config: `PUBLIC_URL` (default `https://broodvoorweldadigheid.nl`, an origin without path; also the iCal UID domain), `MOLLIE_API_KEY_FILE`, `MOLLIE_API_URL`. Without a key file the server runs and checkout answers "Betalen lukt nu even niet" | The stack and tests run without secrets |
| New components: `drop_facts`/`drop_card`, `cart_panel`; the product tile gains the order form, stock and ingredients; the pickup picker allows a slot without limit. All in the gallery | "Design system and UX": pages only combine components |

Not in this slice: choosing another charity or saving the donation (F4d), confirmation emails (F9).

The jobs runner: with apps in layer 7 (ADR 0020) the server starts it next to the web
server (`server::background`). It runs `jobs::setup`, then `jobs::run` with the worker id
`hostname-pid` and the same shutdown signal as axum. After any failure, such as a database
restart, both start again 5 s later with a new worker id. Setup gives way to shutdown, and
the server waits for the runner before it exits.

Known limits, from review:

- When the payment cannot be started, the session remembers the order (`unpaid_order`) and
  saves itself explicitly, since tower-sessions does not save on a 5xx answer. The next
  checkout of that drop pays that order again with the same idempotency key, so Mollie
  returns the same payment when the first create did reach it, as long as the cart and
  the form still match the order (`orders::same_as_order`: lines, quantities, prices,
  email, name, phone, pickup slot and marketing wish). This works while the hold runs,
  also after the deadline (spec: an order counts if checkout started before the deadline
  and payment completes within its hold); only a cancelled or finished bake day or a
  passed hold ends it.
- When the customer changed anything before the retry, what they see wins (decision of
  the owner's coordinator, 2026-11-24). `orders::checkout_replacing` places the new
  order and cancels the held one with reason `replaced_by_customer` in one transaction:
  bake day, the products of both orders, both slots in id order, then the old order row,
  so the usual lock order holds. Any refusal of the new order (deadline, details, stock,
  slot, an unavailable line) rolls the cancel back and the held order stays. After the
  deadline a changed checkout is refused with "je eerdere bestelling kun je nog
  ongewijzigd betalen"; the unchanged one still pays within the hold. When the held
  order was paid meanwhile (another tab) or has a paid or authorized payment, nothing new
  is placed and the customer goes to its status page. The cancel frees the hold at once,
  with an audit entry and no email. A Mollie payment created for the old order stays
  open: its link never reached the customer, and should it be paid anyway, `mark_paid`
  records it as refund due and the cancellation email goes out. A database error while
  reading the remembered order is a 500 and the session keeps it.
  Not chosen: a read-only "Opnieuw betalen" page for the held order (new page state, and
  the customer cannot fix a mistake until the hold ends) and refusing changed edits with
  a message (the customer would be stuck for up to 15 minutes). The charity choice is
  not part of the comparison yet; checkout has no charity choice until F4d.
- Rolling deploy: the migration adds `replaced_by_customer` before the new server starts.
  A server of the previous release that reads such an order fails to parse its cancel
  reason (`Error::Corrupt`, a 500 on that order's pages) until it is replaced. Keep the
  overlap short, or deploy with the old servers stopped first.
- Two checkout posts of one session at the same moment (a double click past the browser)
  both read the cart and make two orders with two holds. A claim per session would need a
  lock or a column; the rate limit and the 303 make it rare. The second order's hold runs
  out unpaid.
- Two cart changes of one session at the same moment: the last session save wins, so one
  change can be lost. The cart panel that comes back shows what was kept.
- `MOLLIE_API_KEY_FILE` in compose names a path inside the container; mount the file with
  a compose override, for example a `secrets:` entry that lands on that path.
- The webhook asks Mollie about any well-formed `tr_` id it receives, without a rate limit.
  Ignoring ids without a payment row would lose a payment whose `open` row failed to save,
  so it stays as is for now.

Follow-ups from the last review (P2, not done yet):

- The pickup picker counts the customer's own unpaid order. When that order took the last
  place of a limited slot and its payment failed, the slot shows as full and disabled, so
  the next submit has no `ophaalmoment` and fails validation instead of retrying. The
  picker should count the session's unpaid order as free for that customer.
- The cart and menu stock reads also count that unpaid order, although checkout cancels it
  before placing the replacement. With two loaves and one held, raising the cart to two is
  refused, and a hold that took the last stock shows the drop as sold out. Those display
  reads should leave out the session's replaceable hold; checkout keeps its locked check.
- The checkout's "Mail me als er een nieuwe drop is" box only stores `marketing_opt_in` on
  the order. Nothing starts the double opt-in of drop alerts (ADR 0021), so it gives no
  alerts. Either start `subscribers::subscribe` once the order is paid, or hide the box
  until that exists.

## Bestel hetzelfde (2026-12-09)

Most customers order the same one or two breads every time. A UX review proposed one tap
that fills the basket of an open drop with what they ordered last time.

| Choice | Why |
|---|---|
| The block "Vorige keer bestelde je: 2 × Landbrood, 1 × Rozijnenbrood" with "Bestel hetzelfde" shows above the menu of an open drop while its basket is empty, if at least one bread of the earlier order can be ordered there now | Nothing to offer otherwise; a filled basket is already the customer's own choice |
| The earlier order is the newest that is paid (paid, confirmed or picked up), paid online, not refunded in full, of a customer who was not erased and has no business account (`orders::again`). Who: a signed-in customer (their own orders), or a guest through the order id the session already keeps for the checkout prefill (`last_order`, PR #143), and only that order. No new cookie and no new identifier. A visitor without a session reads nothing | Anyone can type anyone's email address, so an address in a form never finds an order. On-account orders follow F4b's own price rule and are out of scope |
| "Mijn bestellingen" links each such order to each open drop that bakes one of its breads (`/drops/{id}?opnieuw=<order>`), by date when there are several. The drop page and the POST use that id only after checking it is the signed-in customer's own; otherwise their newest order. A guest's request names no order that counts | The order id in a link or form is not a secret, so it is never trusted alone |
| `POST /drops/{id}/opnieuw` sits next to `/mandje`: same session, CSRF rule (ADR 0073) and shared rate limit. It runs each line through the same check as a normal add (`cart::check_line`: menu, approval, price bounds, stock, 12 per line) and sets the basket only while it is empty for this drop; a basket of another drop is replaced, as an add does. Holds start at checkout as always, and the customer still reviews and presses "Betaal" | One path for stock and limits. A second press or a reload changes nothing |
| A bread not on the range now is left out with "Rozijnenbrood bakken we deze keer niet."; sold out with "… is uitverkocht."; a lower count (stock or the maximum of 12) is named | The customer sees at once what differs from last time |
| **Price: the customer's own price of last time while it lies within today's minimum and maximum, else today's suggested price, with a message that names both amounts.** A fixed price stays fixed; a bread that was fixed and is now pay what you want gets the suggested price. The basket and the card show the price, which can be changed before paying | The own price is the customer's choice of how much to give; silently resetting it would change their donation. A price below a raised minimum cannot be accepted, and the suggestion is the bakery's own answer to "what should this cost now" |
| The pickup slot of last time is preselected at checkout if this drop has one at the same place and local times; another charity or "save it" likewise if that charity is still active and the drop has a charity. They are kept in the session for that drop only and forgotten once an order is placed | Regulars pick up at the same time; a slot id belongs to one bake day, so the match is by place and time |
| With htmx the answer is the cart panel (which takes the focus), every card's form out of band, the emptied block and the basket link, as in PR #148. Without JavaScript the drop page comes back with the message in the cart | Same pattern as the other cart changes |

Not chosen: standing orders, one-click payment, suggestions from anything other than the
last order. A no-JavaScript cart change that fails shows the drop page without the block.
