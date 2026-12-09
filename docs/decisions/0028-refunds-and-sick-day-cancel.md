# 0028 Refunds, cancelling paid orders and the sick-day cancel

Status: proposed, 2026-11-24

Second slice of F6 and the first of F2, in `orders::refunds` and the back office.

| Choice | Why |
|---|---|
| A refund is its own row in the new `refund` table: payment, amount in cents, what was refunded on the payment before it, status `requested`, `done` or `failed`, the provider's refund id, attempts, the last error, who asked and when. A trigger refuses deleting a refund, a refund on a payment that is not paid or was refused (`refund_due`), and refunds that add up to more than the payment | Paid orders and payments change only through new rows (spec, "Data model"). `refund_due` means "refused payment, never a sale", and reports skip those payments (ADR 0017), so reusing it would hide the refund from the payout |
| Cancelling a paid or confirmed order (`cancel_paid`) sets it `cancelled` with reason `staff`, adds a `requested` refund for what is left of each accepted payment, and writes one `cancelled` audit entry with the refunds in it. The server queues the cancellation email with the refund amount and drops an unsent pickup reminder in the same transaction. An on-account order gets no refund. A second click finds the order cancelled and changes nothing | One transaction for the order, the refund rows, the audit entry and the email; the Mollie call comes after the commit, so a failed call never undoes the cancel |
| `issue` sends one refund to the provider while it holds the refund row `FOR UPDATE`, with `idle_in_transaction_session_timeout` off for that transaction. The idempotency key is `refund-<refund id>-<attempt>`. Before every call it reads the payment from the provider: if the provider already reports what was refunded before plus this refund, the row becomes `done` without a new call; if the payment cannot be read, nothing is sent and the attempt fails. Mollie accepted (queued, pending, processing, refunded) is `done`; refused, failed or no answer is `failed` with the error. A `done` row is never sent again | Two clicks wait for each other on the row lock. A refund that reached Mollie but whose answer was lost is found on the retry instead of paid twice; a full refund is also refused by Mollie when nothing is left to refund |
| Reports count a refund as soon as its row exists, whatever its status. Per accepted payment the refund is `payment_refunded_cents()`: the larger of `payment.refunded_cents` and the highest "refunded before plus amount" of its rows, never more than was paid. Sales also count a cancelled order that was paid (`paid_at` set): the sale and its refund lines cancel out to the cent | The order is cancelled, so the money is owed to the customer even while a refund failed; the charity never gets money that goes back. A failed refund keeps its row and is retried in place, so it is never subtracted twice |
| Permissions (ADR 0010): cancelling a paid order and retrying its refund need `Refund`, now owner and baker. The sick-day cancel needs `CloseBakeDay`, now owner only | Decided with the owner: a baker may cancel a single paid order, only the owner cancels a whole bake day |
| Sick-day cancel (`cancel_day`): the owner writes the message on `/staff/bake-days/{id}/cancel` (linked from the day's order list), which says how many orders are cancelled and refunded, the total, and that every customer gets an email. It is a page with a danger button, not the confirm dialog, because the dialog component has no field for the message. One transaction cancels the bake day (`bake_day.cancel_message`), cancels every pending, paid or confirmed order with reason `day_cancelled`, adds refunds for the paid ones and queues one email per order (`sick-day:<order>`). After the commit every open refund of the day is sent. Running it again on a cancelled day keeps the first message, cancels nothing twice, queues no email twice and sends only the refunds that are not `done` | Safe after a partial failure: some refunds failed, Mollie was down, or the server stopped halfway |
| An invoiced on-account order is left as it is on a cancelled day; the page lists it before and after the cancel, and its customer gets the sick-day email too. Retrying the open refunds of the day asks for confirmation first | Invoiced orders cannot change (ADR 0017); the correction is a credit by hand, but the customer must still hear the day is off |
| Moving an order to another pickup slot, or cancelling it, deletes its unsent `pickup-reminder:<order>` email. The reminder job queues a new one with the new time and place when it is due | One place builds the reminder; a cancelled order never gets one |

## Refunds left unsent and temporary errors (added 2026-12-09)

Until now the refunds were sent only by the request that asked for them, after its commit.
A restart or deploy in the middle of a sick-day cancel left the rest `requested` for good:
the customers who paid got no money back, and only the Today card showed it.

| Choice | Why |
|---|---|
| The every-minute tick sends every refund still `requested` two minutes after its last change (`orders::RESUME_AFTER`), and every failed refund whose retry is due, at most 20 per tick, after the outbox is drained, stopping at the first temporary error and after 30 seconds, also in the middle of a Mollie call (counted as a temporary error). It goes through the same send path as the button (`orders::resume`, then the code of `issue`): read the payment at Mollie first, then send with key `refund-<id>-<attempt>` | The tick already runs on every server and survives restarts, and it also finds refunds left before this change. A job on the apalis queue cannot be added in the transaction of the cancel: apalis pushes on its own connection |
| The tick locks the row `FOR UPDATE SKIP LOCKED` and checks again under the lock that it is still due. A request sending the refund holds that lock during its Mollie call, so the tick skips it; a press while the tick sends waits on the lock and then finds the refund done | One refund at Mollie whoever comes first, without the tick waiting on a slow call |
| A temporary provider error (`PaymentError::is_temporary`: unavailable, including network errors and 5xx, rate limited, or still processing) sets `refund.retry_at`: 1, 5, 15 and 60 minutes after attempts 1 to 4. After the fifth attempt, or after any other error or a refund Mollie failed, `retry_at` stays empty and only a person retries | Mollie being down for a while sorts itself out; a refusal does not change by asking again |
| Today lists a failed refund only when no retry is due, or the retry is more than ten minutes late | A refund the tick will retry needs nobody yet, but a tick that stopped working still shows |
| The "refund done" email of a refund due payment is queued in the transaction that marks the refund done, in a savepoint (`orders::AfterRefund`, `jobs::order_emails::RefundDoneEmail`), by the button and the tick alike. The cancellation and sick-day emails stay where they were: in the cancel's own transaction | Exactly one email whoever sends the refund, also when the server stops right after; an email that cannot be built never undoes a refund Mollie accepted |
| Reports do not change: a resumed refund is the same row, counted from the moment it was asked for | The charity never gets money that goes back, whenever it goes back |

Follow-ups:

- A server without Mollie credentials fails an open refund on its first tick (not
  configured is not temporary); it then waits on Today like any refused refund.
- Any stack that runs the tick sends open refunds by itself, so a restored copy of the
  database must never run with live Mollie keys.
- Staff presses count as attempts too, so they use up automatic retries.
- A timeout after Mollie took a refund gets a new idempotency key on the retry; only the
  read of the payment first protects it. Mollie refuses a second full refund, so the worst
  case is a refund shown failed that was paid; the next retry finds it done.
- Refunds stay `done` once Mollie accepts them. Mollie's refund webhook and a refund that
  fails later at the bank are not read yet.
- Payments refused with `refund_due` (for example a payment that completes after the day
  is cancelled) are not refunded automatically; staff refund them from the order page
  (ADR 0012, 2026-12-09).
- Changing quantities and partial refunds.
- A pickup reminder that was already sent before a move is not sent again with the new
  time.
- Nothing writes `payment.refunded_cents` yet (the webhook ignores `amountRefunded`). A
  refund made in Mollie's dashboard is unknown here: the cancel then asks for the full
  remainder, Mollie refuses it and the row stays `failed`. Read `amountRefunded` before a
  send and shrink the request, or sync it from the webhook. It never refunds twice.
- `cancel_day` shows a 500 page when the bake day refuses the cancel for a reason other
  than done; today no status does.
