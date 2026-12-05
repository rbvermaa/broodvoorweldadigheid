# 0062 Staff sign-in by emailed link

Status: accepted, 2026-12-01

The owner decided on 2026-12-01 to move staff sign-in away from Kanidm in two steps. This
is step 1: staff can sign in with a one-time link sent to their email address. Step 2 adds
passkeys to our own server and removes Kanidm. Until then the OIDC code of ADR 0010 stays
and works when `OIDC_ISSUER` is set.

| Choice | Why |
|---|---|
| `/staff/login` is a page: an email field, a "Sign in with Kanidm" button only when OIDC is configured, and the dev login form only where ADR 0010's dev-login rules let it in. The Kanidm redirect moved to `/staff/login/kanidm` | One page for every method. The dev login rules are unchanged |
| Same machinery as the customer links (ADR 0029): 32 random bytes, base64url, only the SHA-256 stored, used once with `UPDATE ... WHERE used_at IS NULL`; a GET page with a button, and a CSRF-protected POST that signs in. The token code is shared (`auth::token`); the table is not: `staff_login_link` | Mail scanners that open links do not use them up. A customer token can never open the back office |
| A link works 15 minutes (`staff_link::LINK_VALID`) | Long enough to open the mail on a phone, half the customer's 30: it opens the back office |
| A link goes to an active staff member whose `email` matches, trimmed and in any case. Two active staff with the same address get no link (logged) | No guessing who signs in |
| Using a link checks the staff member again: still active, and still the same address. Deactivating someone or changing their address voids their open links | ADR 0010: deactivation takes effect at once |
| Every well-formed address gets the same page, also when nothing was sent | No staff enumeration |
| At most 3 links per address per 15 minutes, counted in the database under an advisory lock. The page, the POST and the link share the staff login rate limit of ADR 0010 (10 at once, one more every 6 s per client) | Spec: rate limits on login. Nobody can flood an inbox |
| The POST ends in `staff_session::sign_in`, like every other method | A new session id, no leftover login (ADR 0010) |
| `BVW_BOOTSTRAP_OWNER_EMAIL` gets a link while there is no owner and no staff member has the address. Using it makes that address the owner, under the bootstrap advisory lock, and only if both still hold and the setting still names it | ADR 0010's bootstrap rule; receiving the mail verifies the address |
| Staff added without Kanidm get a random UUID as `oidc_sub` (`identity::random_sub`) | The column stays `NOT NULL UNIQUE`; Kanidm never issues that UUID |
| `make staff-add NAME=… ROLE=… EMAIL=…` (SUB optional), `make staff-list`, `make staff-email ID=… EMAIL=…` | No staff screen yet. A Kanidm login still overwrites the address with Kanidm's verified one |
| The email is English (ADR 0060), composed with the staff translator, with the company name as its only footer. It expires from the outbox with its link (ADR 0029). Emails now carry the translator's `<html lang>` | It goes to the bakery's own people, not customers, so no address or KvK number is needed |
| Sign-ins are logged with tracing, like the other methods. Amended 2026-12-05: a used link also writes an `audit_log` entry (`staff_user` `signed_in`, `{"method": "email-link"}`) in the transaction that uses it up, shown in the logboek (ADR 0058). No address in the entry | The owner wants to see who signed in and how |
| Expired links are deleted by the cleanup job (ADR 0031) and when a new link is asked for | |

The e2e VM signs in through the link: it reads the email from the outbox, like the customer
login flow.

Follow-up: as with the customer links, answering an unknown address is a little faster
than answering a staff address. Queuing the work in the background would hide that.

Amended 2026-12-05: the bootstrap owner's name is their address. A staff name that is an
email address (`domain::shown_staff_name`) shows as "A staff member" on sign-in lines and
note bylines, in the logboek and on Vandaag. Every staff member sets their own name on
"Your name" (`/staff/name`, linked from Vandaag); it refuses an address. Stored names are
not changed by a migration.
