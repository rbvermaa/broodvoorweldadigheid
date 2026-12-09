# Go-live checklist

What must be true before the first Bread Drop is sold online. Each item is "done" with a
date, or "to do".

## Email

Shop mail (order mails, sign-in links, alerts) goes through Lettermint. The newsletter
stays on MailerLite (ADR 0065). Design choices: ADR 0068.

### DNS for broodvoorweldadigheid.nl

| Record | Should be | Status |
|---|---|---|
| DKIM `lm1._domainkey`, `lm2._domainkey` | CNAME to `*.dkim.lmta.net`; the key resolves | done 2026-12-07 |
| Return-path `lm-bounces` | CNAME to `bounces.lmta.net`, which carries the SPF record `include:spf.lmta.net` | done 2026-12-07 |
| Root SPF | `v=spf1 include:_spf.mlsend.com -all` (MailerLite only). Lettermint needs no include here: SPF is checked on the return-path, `lm-bounces.…`, and that aligns with the From domain in relaxed mode | done 2026-12-07 |
| DMARC `_dmarc` | `v=DMARC1;p=quarantine` | done 2026-12-07 |
| DMARC reports | Optional: add `rua=mailto:<a mailbox or report service>` to get reports on who sends as the domain | to do (optional) |
| MX | `bounce.argewebhosting.nl`. No mailbox on the domain is read | nothing to do; see "Replies" |

Check them again after any DNS change:

    dig +short CNAME lm1._domainkey.broodvoorweldadigheid.nl
    dig +short CNAME lm2._domainkey.broodvoorweldadigheid.nl
    dig +short TXT lm1._domainkey.broodvoorweldadigheid.nl      # ends in a p=... key
    dig +short CNAME lm-bounces.broodvoorweldadigheid.nl
    dig +short TXT lm-bounces.broodvoorweldadigheid.nl          # v=spf1 include:spf.lmta.net ...
    dig +short TXT broodvoorweldadigheid.nl                     # the root SPF
    dig +short TXT _dmarc.broodvoorweldadigheid.nl
    dig +short MX broodvoorweldadigheid.nl

### Point the stack at Lettermint

- [ ] **to do** Put these lines in `deploy/.env` (Compose reads it; git ignores it).
  Values exported in the shell win over the file. `make` itself does not read the file, so
  `BVW_SECRETS_DIR`, `BVW_HTTP_PORT`, `BVW_HTTPS_PORT` and `BVW_IMAGE_TAG` do not belong in it:
  set those in the shell or on the `make` command line.

      BVW_SMTP_HOST=smtp.lettermint.co
      BVW_SMTP_PORT=587
      BVW_SMTP_TLS=starttls
      BVW_SMTP_USERNAME=<as shown in Lettermint under SMTP credentials>
      BVW_MAIL_FROM=Brood voor Weldadigheid <no-reply@broodvoorweldadigheid.nl>
      BVW_CONTACT_EMAIL=<the mailbox that should receive replies>

  Port 465 with `BVW_SMTP_TLS=tls` also works.
- [ ] **to do** Put the password, as shown in Lettermint under SMTP credentials, in
  `deploy/secrets/smtp-password` (one line). Keep it out of git; `deploy/secrets/` is
  ignored.

      (umask 022; cat > deploy/secrets/smtp-password)    # paste, Enter, Ctrl-D

  The file switches the login on: `make` then adds `deploy/compose.smtp.yaml`. The
  password reaches the server only as a file; it is never an environment variable, in the
  database or in a log.
- [ ] **to do** `make up`, then check the server took the settings:

      docker compose --file deploy/compose.yaml --project-name bvw logs server | grep "email via SMTP"

  The line shows the host, the port, `login=true` and the reply address in `reply_to`. If the server does
  not start, its log says which setting is wrong.

Going back to Mailpit: remove `deploy/secrets/smtp-password` and the `BVW_SMTP_*` lines,
then `make up`.

Mailpit still starts with a plain `make up`, but gets no mail once a relay is set. To stop
it: `docker compose --file deploy/compose.yaml --project-name bvw stop mailpit` (the next
`make up` starts it again). In production mode (`PROD=1`, "Proxy and TLS" below) Mailpit
does not exist.

### Send a test mail

`make mail-test` sends one short Dutch message through the same code and settings as real
mail. It prints the relay, the From address, the recipient and whether a login was used.
When the relay refuses, it prints the relay's reply.

- [ ] **to do** `make mail-test TO=<a Gmail address>`
- [ ] **to do** `make mail-test TO=<an Outlook address>`
- [ ] **to do** In each received message, open the headers (Gmail: "Show original";
  Outlook: "View message source") and check:

  | Header | Should show |
  |---|---|
  | `Authentication-Results` | `spf=pass`, `dkim=pass` with `header.d=broodvoorweldadigheid.nl`, `dmarc=pass` |
  | `Return-Path` | an address at `lm-bounces.broodvoorweldadigheid.nl` |
  | `From` | `Brood voor Weldadigheid <no-reply@broodvoorweldadigheid.nl>` |
  | `Reply-To` | the address in `BVW_CONTACT_EMAIL` |

- [ ] **to do** The message is in the inbox, not in spam.

### Replies

No mailbox on the domain is read, and the From address is `no-reply@…`. Mails to
customers (orders, reminders, cancellations, sign-in links, alerts) carry a `Reply-To`
with the bakery's contact address, `BVW_CONTACT_EMAIL`. The order mails say "Vragen?
Beantwoord deze mail", so this address must be read. Staff mails carry no `Reply-To`.
A contact-form mail goes to the same address, with the sender as its `Reply-To`.

- [x] Reply-To on customer mails: done 2026-12-07 (ADR 0068).
- [ ] **to do** Set `BVW_CONTACT_EMAIL` to the mailbox that should receive replies (above).
  Without it the stack uses the placeholder `bakkerij@example.org`, and replies are lost.
- [ ] **to do** Answer the test mail and check the reply arrives in that mailbox.

### Unsubscribe

The shop's own Bread Drop alerts are off (ADR 0065), so the shop sends no bulk mail. The
newsletter and its unsubscribe link are MailerLite's.

- [x] Nothing to check while the alerts are off: done 2026-12-07.
- [ ] **to do, only when the alerts are switched on** Each alert carries
  `List-Unsubscribe: <https://…/meldingen/afmelden/<token>>` and
  `List-Unsubscribe-Post: List-Unsubscribe=One-Click`, plus an unsubscribe link in the
  footer. Sign up with your own Gmail address, wait for an alert, and check that Gmail
  shows "Unsubscribe" next to the sender and that it works. The link uses
  public address, which in production mode is `https://$BVW_DOMAIN` ("Proxy and TLS").

### The first weeks

- [ ] **to do** Look at the Lettermint dashboard every few days: bounces and spam
  complaints should stay near zero.
- [ ] **to do** Check that no mail is stuck. The back office has no outbox page yet, so ask
  the database:

      docker compose --file deploy/compose.yaml --project-name bvw exec postgres \
        psql -U postgres -c "SELECT status, kind, count(*) FROM email_outbox GROUP BY status, kind ORDER BY 1, 2"

  `pending` rows that stay, or `failed` rows, need a look. The server log says why:
  "the SMTP relay refuses our emails" means a wrong setting (the mails stay queued and go
  out once it is fixed); "email failed for good" means one recipient's address was refused.

## Proxy and TLS

The live shop runs in production mode: `make … PROD=1` (ADR 0070). It serves
`https://$BVW_DOMAIN` on ports 80 and 443 with a public certificate, redirects http to
https, sends HSTS, and has no Mailpit. Without `PROD=1` the stack is the local one:
`localhost` only, Caddy's own certificate, and Mailpit, which shows every mail without a
login. Never put that one on a public address.

### Before the first start

- [ ] **to do** DNS: an A record for the domain to the host's IPv4 address. An AAAA
  record only after the IPv6 check below passes; that check works without the record.

      dig +short A broodvoorweldadigheid.nl
      dig +short AAAA broodvoorweldadigheid.nl

- [ ] **to do** HSTS covers every name under the domain (`includeSubDomains`), and
  browsers remember it for a year. List every name under the domain that people open in a
  browser and check each one serves https. Names that only carry mail records (`lm1._domainkey`, `lm-bounces`,
  `_dmarc`) are not affected.
- [ ] **to do** Firewall: TCP 80 and 443 open from everywhere, for IPv4 and IPv6. The
  stack publishes nothing else. Port 80 stays open for the redirect and for the certificate.
- [ ] **to do** On the host, in every shell that runs `make` for the stack:

      export PROD=1

  `make` needs it for every stack target: `up`, `down`, `backup`, `staff-*`, `mail-test`.
  A `make up` without it starts the local stack instead: the shop is then gone from the
  public address (it listens on 127.0.0.1 only) until `make up PROD=1`.
- [ ] **to do** Add the domain to `deploy/.env`, next to the mail lines from "Email":

      BVW_DOMAIN=broodvoorweldadigheid.nl

  `BVW_SMTP_HOST` and `BVW_CONTACT_EMAIL` have no default in production mode. Compose
  stops and names the one that is missing.
- [ ] **to do** Put the `live_` API key from the Mollie dashboard
  in `deploy/secrets/mollie-api-key` (one line):

      (umask 022; cat > deploy/secrets/mollie-api-key)    # paste, Enter, Ctrl-D

  `make` then adds `deploy/compose.mollie.yaml`, which mounts it into the server as a
  secret (deploy/README.md, "Payments"). Without the file `make up PROD=1` stops and names
  it; a server started another way refuses to start on a live address without a key.

### Start

- [ ] **to do** `make up PROD=1`. Caddy asks for the certificate on the first start; this
  takes up to a minute and needs the DNS record and port 80.

The server refuses to start when a local setting reaches the live address. Its log says
which one (`docker compose --file deploy/compose.yaml --project-name bvw logs server`):

| Log says | Fix |
|---|---|
| `SMTP_HOST is mailpit, the local mail catcher, but PUBLIC_URL … is not a local address` | Set `BVW_SMTP_HOST` to the relay |
| `BAKERY_CONTACT_EMAIL … is a placeholder` | Set `BVW_CONTACT_EMAIL` to the mailbox that receives replies |
| `MOLLIE_API_KEY_FILE holds a test_ key` | Put the `live_` key in the file |
| `MOLLIE_API_KEY_FILE is not set, but PUBLIC_URL … is not a local address` | Put the `live_` key in `deploy/secrets/mollie-api-key` |

### Checks on the live host

Run these from another machine, with `D` the domain and `IP4` the host's IPv4 address:

    D=broodvoorweldadigheid.nl
    IP4=<the host's IPv4 address>

- [ ] **to do** http redirects to https: `curl -sI http://$D/` shows `308` and
  `Location: https://…`.
- [ ] **to do** The certificate is public: `curl -sI https://$D/` works without `-k`.
- [ ] **to do** HSTS: `curl -sI https://$D/ | grep -i strict-transport-security` shows
  `max-age=31536000; includeSubDomains`.
- [ ] **to do** Mailpit is not there:

      docker compose --file deploy/compose.yaml --project-name bvw ps --all | grep -i mailpit   # on the host: prints nothing
      curl -sI --resolve mail.$D:443:$IP4 https://mail.$D/            # fails: no certificate for this name
      curl -sI --resolve mail.localhost:443:$IP4 https://mail.localhost/   # fails the same way
      curl -s --resolve mail.$D:80:$IP4 http://mail.$D/ | grep -ci mailpit # prints 0
      for port in 8025 8080 8443; do curl -sk --max-time 5 -o /dev/null https://$IP4:$port/ && echo "port $port answers"; done   # prints nothing: the local ports are closed

  Any Mailpit page here means the local stack is running on a public address: `make down`,
  then `make up PROD=1`.
- [ ] **to do** Caddy sees the real client address, for IPv4 and for IPv6. The rate
  limiter counts per client address (`apps/server/src/rate_limit.rs`). When Docker hides
  the addresses, all visitors count as one: a single abuser can lock everyone out of
  checkout and sign-in, and nobody is limited on their own.

  1. Add `BVW_CADDY_ACCESS_LOG=client-addresses` to `deploy/.env`, then `make up PROD=1`.
  2. From a connection outside the host's network that has IPv6, note your own public
     IPv4 and IPv6 address, then run, with `IP6` the host's IPv6 address:

         curl -4 -sI https://$D/
         curl -6 -sI --resolve "$D:443:[$IP6]" https://$D/

  3. On the host:

         docker compose --file deploy/compose.yaml --project-name bvw logs --since 5m caddy | grep -o '"remote_ip":"[^"]*"' | sort | uniq -c

  4. Pass: the list shows your own two addresses. Fail: it shows an address from the
     Compose network (`10.89.0.…`), another private address, or the same address for both
     requests.
  5. Remove `BVW_CADDY_ACCESS_LOG` from `deploy/.env` and `make up PROD=1` again. The log
     holds visitor addresses; it must not stay on.

  IPv4 must pass before go-live. When IPv6 fails, either fix it on the host (Docker
  passes IPv6 through its own proxy unless the Compose network has IPv6 and Docker manages
  ip6tables) or remove the AAAA record, so nobody reaches the shop over IPv6. The fix
  depends on the host, which is not chosen yet.
- [ ] **to do** Staff sign-in works on the live address: ask for a link at
  `https://$D/staff/login` and check it arrives through the relay.

## Database

The server logs in as `bvw_server`, which may only read and write rows in the shop's
tables (ADR 0075). `postgres` stays the owner: the migrate job, backups and restores use
it. Nothing to set up by hand after `make images`: the next `make up` writes
`deploy/secrets/server-db-password` and `deploy/secrets/server-database.env` when they are
missing, and the migrate job creates the role, sets its password and gives it its rights on
every start.

- [ ] **to do** After `make up PROD=1`, check that the server uses its own login and that
  it has no extra rights:

      docker compose --file deploy/compose.yaml --project-name bvw exec postgres \
        psql -U postgres -Atc "SELECT DISTINCT usename FROM pg_stat_activity WHERE client_addr IS NOT NULL AND NOT client_addr <<= '127.0.0.0/8'"
      # prints bvw_server; also postgres while a backup or a make staff-* command runs
      docker compose --file deploy/compose.yaml --project-name bvw exec postgres \
        psql -U postgres -Atc "SELECT rolsuper, rolcreatedb, rolcreaterole FROM pg_roles WHERE rolname = 'bvw_server'"
      # prints f|f|f

The server's password is not needed to restore anything. When the two `server-*` files
are lost, the next `make up` makes new ones and the migrate job sets the new password.

## Open decisions for the owner

| Question | Default if nothing is decided |
|---|---|
| Add a `rua` address to DMARC? | No reports |
| An outbox page in the back office? | The database query above |
| Serve `www.broodvoorweldadigheid.nl` too (redirect to the bare domain)? | Not served: the address does not answer |
| Approve the privacy page (`/privacy`, `privacy-page-*` in `locales/nl/site.ftl`)? It is a draft. Fill in the company address and KvK number on `/staff/settings`: the page shows them only once filled in. Once the live host and the off-site backup are chosen, name them on the page if either is a hosted service | The draft goes live, without address and KvK number |
