# 0031 Privacy tools: export, consent and erasing a customer

Status: proposed, 2026-11-24

F12 and the GDPR (AVG) row of the spec's Compliance table. Logic in `orders::privacy`,
`notify::subscribers`, `notify::outbox`, `auth::customer` and `jobs::cleanup`; pages in
`apps/server` (`privacy`, `backoffice::customers`).

| Choice | Why |
|---|---|
| A signed-in customer gets three things on "Mijn bestellingen": a download of their data, a drop-alert checkbox, and a delete button behind a confirm dialog. The owner (new `Permission::Privacy`, owner only; added to the ADR 0010 table test) gets the same export and delete in `/staff/customers`, for requests by email or phone | The spec asks for export, deletion and marketing consent. A customer without a login can ask the bakery; the owner handles it |
| The export is one JSON file: profile, business details if any, orders with lines, payments and donations, logins, login links, and the drop-alert subscription of the same address. Emails in the outbox are left out: they are copies of what the customer received or sent Amounts in cents, times in UTC (RFC 3339). Sent `private, no-store` as an attachment | The spec does not name a format. Nested JSON holds orders with their lines in one file; CSV would need several |
| Orders, payments, refunds and donation allocations are kept (spec: business records 7 years). Erasing blanks what identifies the customer instead: `customer.name` and every `order.customer_name` become `-`, phone numbers and `marketing_opt_in` are cleared, `customer.email` becomes `erased-<id>@erased.invalid`, `erased_at` is set. Status links get a new random token | Amounts, dates, products and BTW stay, so sales, payouts, donation reports and the contribution report do not change. The columns cannot be empty, and `.invalid` can never receive mail. Old status links in old emails stop working |
| Saved donations stay saved with their amount and date; the choose link is replaced by the hash of a random value nobody holds. On its date the job moves it to the next drop's charity, without an email for an erased customer | The money still goes to a charity, and the charity reports keep it. Nobody can reach the customer any more |
| Login links and logins are deleted, which signs every browser out; the session that asked also gets a new id. The subscriber row of the address and its unsubscribe tokens are deleted, and so is every outbox email to or from the address | Nothing that holds the address stays. The audit log keeps only `customer:<id>`, `erased`, no data |
| Erasing locks the customer, then its donation allocations, then its orders, before it checks for open orders. Checkout refuses `.invalid` addresses | The same order as choosing a charity (allocation, then order), so the two cannot deadlock; a pickup undone at the same moment is seen. Nobody can take an erased address, or block an erase by holding it |
| Checkout locks the customer row (a no-op `ON CONFLICT DO UPDATE`), and erasing takes it `FOR UPDATE`, so an erase waits for a checkout of the same address and then sees its order. A link redeemed or a login read for an erased customer gives nothing | A checkout could otherwise attach a new order, with a new name, to an erased customer; a login started in the gap between redeeming a link and signing in would otherwise still work |
| One account-deleted email is queued in the same transaction, before the address is wiped. The cleanup deletes that outbox row once it is sent or failed. If the email cannot be composed (company details missing) the account is erased anyway, with a warning in the log | The customer hears it is done. The right to erasure does not wait for company details |
| Refused, with a message, while an order still waits for payment or pickup (pending, or paid or confirmed with its pickup window not yet over), and for business customers | The counter needs the name at pickup. A business customer's details are on hand-made invoices (F11a), and invoiced orders cannot change |
| The drop-alert checkbox writes `customer.marketing_consent` and signs the address up as confirmed, or takes it off like an unsubscribe link. No confirmation email | Drop alerts are the only marketing mail, so the subscription is the consent; the export reports it from there, because an unsubscribe link or a sign-up on `/meldingen` does not touch `customer.marketing_consent`. The customer proved the address by signing in with a link sent to it |
| `jobs::cleanup` runs every tick: expired login links (used or not), logins past their idle or absolute timeout, and finished account-deleted emails. `jobs` now depends on `auth` | The follow-up of ADR 0029. Links count against the rate limit only within 15 minutes and live 30, so deleting expired ones never lifts the limit |
| Outbox retention (owner, 2026-11-25): the cleanup also deletes every email, body and addresses included, 90 days (`notify::outbox::RETENTION`) after it was sent or failed for good. A new `failed_at` column records the failure; rows that failed before it existed count from their last attempt. Pending emails stay, however old. Login links and other secret-carrying emails are still blanked once sent, and account-deleted emails still go as soon as they are finished | Long enough for questions about an order or a payout; nothing that identifies a customer stays in the outbox longer |
| Erasing also deletes outbox emails that were copied (Cc) to the address | A business invoice email can be a person's own address |
| The owner searches by email with a POST | The address never lands in a URL, a browser history or an access log. Handlers log no address or name |
| Staff screens (order list, order page, pickup list) and the pickup list PDF show an erased customer as "verwijderd", in the muted hint style; the order page does the same for the address. They read `customer.erased_at`, not the stored `-` | A `-` reads like a missing value. A name that happens to be `-` stays as typed |

Follow-ups:

- Old unsubscribe tokens (ADR 0021), and the address of someone who unsubscribed, are not
  cleaned up yet.
- The processing register and the processor agreements (spec, Compliance) are paperwork
  outside the system.
- A paid order not collected in its pickup window no longer blocks erasing. A late pickup
  at the counter then shows "verwijderd" as the name.
- The JSON keys are English and the export has no Dutch explanation next to it.

## Amendment 2026-12-09: unpaid orders, unconfirmed sign-ups and the privacy page

| Choice | Why |
|---|---|
| The retention periods live in `domain::retention`: unpaid orders 30 days, unconfirmed sign-ups and votes 7 days (also the life of their confirmation links), outbox emails 90 days, vote addresses 30 days after the poll closed, business records 7 years. `notify` points its old constants at them | One place, which the job and the privacy page both read, so the page cannot state a period the code does not keep |
| An online order that was never paid (cancelled, no `paid_at`, no paid or authorised payment, no refund due, no donation, not invoiced), whose hold ran out 30 days ago, is blanked like an erase: name `-`, no phone, no marketing wish, a new status token, an audit entry `unpaid_blanked` by `system:retention`. At most 200 per tick | The row is not deleted: its number, lines, payment attempts and audit entries point at it, and a payment that still completes must find it to be refunded. Order numbers are not invoice numbers (invoices are made by hand, F11a), so gaps would be allowed, but blanking needs no new rules for any of these |
| A customer whose every order is such an order is erased with `orders::privacy::erase` (actor `system:retention`, no account-deleted email), unless signed in, holding an unexpired sign-in link (also a just used one), subscribed to drop alerts, or a business customer. Checked again under the customer row lock. At most 50 per tick, one transaction each | Otherwise their email address would stay for ever. The outbox is left to its own 90 days, so a sign-up confirmation sent in the same minute is not lost |
| A guest's remembered last order no longer fills in the checkout once that order is blanked | It would show `-` as the name |
| Drop-alert sign-ups never confirmed are deleted once their confirmation link ran out, or at once when it was withdrawn, at most 500 per tick. A sign-up takes or creates its row in one statement, so the cleanup cannot delete it in between | The follow-up of ADR 0021 |
| `/privacy` states, in Dutch, what is collected per form, who receives it (Mollie, the email relay), the cookie, the periods above and what the customer can do. The footer of every shop page (which had no privacy link, ADR 0064) and the checkout, contact, alert and vote forms link to it. The trade name, address and KvK number come from the company settings and show only once filled in | Visitors must be told (GDPR art. 13). The session cookie is functional only and set only from the first cart, checkout or login (ADR 0073), so there is nothing to ask consent for and no cookie banner |

Follow-ups of the amendment:

- A customer kept because they are signed in, wait for a sign-in link or get drop alerts
  keeps the name and phone of their first checkout on the `customer` row.
- A payment that still completes for a blanked or erased order is refunded as usual, but
  the order shows no name; this is the same as after a manual erase.
- Nothing deletes paid orders or backups after 7 years, and staff cannot wipe an address
  without a customer row (an unsubscribed one, a vote) in the app. docs/open-questions.md.
- Recipe photos and AI task data have no retention period yet.
