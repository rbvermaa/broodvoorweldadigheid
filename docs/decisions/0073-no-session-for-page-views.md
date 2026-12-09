# 0073 No session for page views, limits on every route, a cap on confirmation emails

Status: accepted, 2026-12-09. Supersedes in ADR 0007 "the home page starts a session" and
"a 32-byte random token per session" for visitors without a login; in ADR 0018 "the time is
kept in the session", the dedupe key and the clock extension; in ADR 0063 "renders the
sign-in options into the passkey button". Extends ADR 0021 and ADR 0039.

A security review found that an anonymous visitor could fill `http_session` and use up the
database pool with a GET loop, and could make the shop send confirmation emails to hundreds
of strangers per hour.

## Sessions and CSRF

| Choice | Why |
|---|---|
| A GET by a visitor without a session writes nothing and sets no cookie. A session starts at the first thing that needs one: a cart, a login, a passkey challenge, an unpaid order | Rows in `http_session` live 14 days; one per page view let anyone fill the table |
| `csrf::token` gives a token only to a session with a customer or staff login. For anyone else it is empty, pages render no `_csrf` field and no `csrf-token` meta tag, and nothing is stored | The token was the only reason most pages started a session |
| `csrf::verify` still checks every request that is not GET, HEAD, OPTIONS or TRACE. With a login on the session: the session's token, as before. Without: the browser must say the request comes from one of our own pages. `Sec-Fetch-Site` must be `same-origin`; without that header, `Origin` must name the host the request was sent to (`Host`) and be https where `COOKIE_SECURE` is on; with neither, the request is refused | A first-time visitor has no cookie when the first form arrives, so nothing in the form can be tied to the browser. Browsers set these headers themselves and a page cannot change them. `same-origin` is stricter than the session cookie's `SameSite=Lax`, which also lets sibling subdomains through. All current browsers send `Sec-Fetch-Site`; the `Origin` rule covers older ones and plain http on a LAN address |
| A session without a login never gets a stored token, also once it holds a cart | A page opened before the cart existed keeps working (back button, second tab), because the rule for it does not change |
| Not chosen: a signed token in the form for visitors without a session | It needs a server secret and an HMAC dependency, and anyone can fetch a fresh one, so it adds nothing against another site's form |
| Not chosen: a cookie with a random token set on the first GET (double submit) | The goal is no cookie on a plain GET |
| The staff sign-in page carries no passkey challenge. app.js posts to `/staff/login/passkey/options` when the page shows and puts the answer on the button; the challenge is still kept in the session. The route has its own rate limit with the staff login numbers, so a page view costs the page one request as before | The challenge was the last thing that made a GET start a session. The options are on the button before anyone can tap it, so Safari still opens the prompt straight from the tap. Without JavaScript there are no passkeys anyway |
| The compose smoke test proves sessions are stored with that POST instead of `GET /` | `GET /` no longer sets a cookie |

## Bot traps

| Choice | Why |
|---|---|
| `bot_trap::Traps` holds both traps of the contact form: the hidden `website` field and the minimum fill time of 3 seconds. The contact form, the bread vote and the drop-alert sign-up all use it, through the `bot_traps` macro in components/field.html | One implementation. A filled trap gets the usual answer and nothing is stored or sent; a too-fast post gets the form back with its values and the contact form's "too fast" text |
| The time the form was shown is a hidden field `shown` (microseconds, from the injected clock), not a session value. A post without it, or with a time less than 3 seconds ago, is too fast | Keeping it in the session made `GET /contact` start one. The field is not signed: a bot written for this form can lie about the time, but such a bot could also wait 3 seconds. A signed field would need a server secret and an HMAC dependency |
| The contact form's outbox `dedupe_key` is a SHA-256 of `shown` and the three fields | A double click or a reload of the answer still queues one email. The same words from a form shown later are a new message; before, they were dropped for as long as the session lived |
| `site::routes` reads the clock from `AppState` like every other handler | The page and the handler must agree on the time |

## Limits

| Choice | Why |
|---|---|
| Every route but `/health` gets a time limit: 60 seconds, 5 minutes under `/staff` (`REQUEST_TIMEOUT`, `STAFF_REQUEST_TIMEOUT` in apps/server/src/lib.rs). Past it the handler is dropped, which gives back its database connection, and the client gets the 503 page | No request can hold a pool connection for ever. Checkout waits for Mollie for up to two tries of 15 seconds. Staff upload recipe photos from a phone and make PDFs; the recipe import itself runs in the background. `tokio::time::timeout` in a middleware, so no new dependency or feature |
| A back-office request runs as its own task: past the 5 minutes the client gets the 503 page, but the work goes on to its end | A sick-day cancel commits and then sends refunds to Mollie one by one, with nothing that resumes them later |
| A shop request cut off by the time limit does not save its session | Checkout stores the order before it calls Mollie and Mollie's webhook settles the payment, so a cut-off checkout leaves an unpaid order that the hold limit clears, not a lost payment |
| Every route but `/health` shares one rate limit per client: 240 requests at once, then 10 per second (`CLIENT_BURST`, `CLIENT_PERIOD`), outside the stricter limits per route | A customer on the order page polls every 3 seconds (20 a minute) and loads a few pages and, once, about ten assets. A dozen customers behind one address stay below 600 a minute, and thirty can open the shop in the same minute. At 10 requests a second one address cannot keep the 10 pool connections busy |
| `/health` has neither | The container health check must not depend on them; it has its own 3-second ping limit |
| The Mollie webhook gets the shared limit too, on top of its own (120 at once, then 1 per second). The shared limit is looser in both numbers, checked at compile time in apps/server/src/lib.rs | Mollie calls from a few addresses that send nothing else, so only the webhook limit can slow it down |
| At most 100 confirmation emails per hour for the whole shop, drop-alert sign-ups and bread votes together (`notify::outbox::CONFIRMATIONS_PER_WINDOW`, `CONFIRMATION_WINDOW`). It is counted from `email_outbox` in the transaction that would queue the email, under an advisory lock. Over the cap nothing is stored, the visitor sees the usual "check your mail" answer, and a warning is logged without the address | These emails go to any address a visitor types. The limits per address and per client did not bound the total. Counting in the database survives a restart and uses the injected clock. Signed-in customers vote without an email and are not affected |
| One client can ask for 10 confirmation emails at once per form, then one more every 6 minutes (`CONFIRMATION_BURST`, `CONFIRMATION_PERIOD` in apps/server/src/alerts.rs), on top of the existing 5 and one per 12 seconds | Without it one address could use up the hourly cap for everyone in ten minutes. A household or a carrier address still gets 10 sign-ups and 10 votes in a row |

Open: the cap of 100 an hour is a guess. A newsletter that sends many people to a vote in
the same hour could reach it; then later voters get no email until the hour has passed.

Open: a client that fakes `Sec-Fetch-Site` (not a browser) can still start one session per
cart POST, at most 10 a second per address. A tighter limit on the cart routes belongs with
the checkout limits in apps/server/src/shop/mod.rs.
