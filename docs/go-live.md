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

Mailpit still starts with `make up`, but gets no mail once a relay is set. To stop it:
`docker compose --file deploy/compose.yaml --project-name bvw stop mailpit` (the next
`make up` starts it again).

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
  `BVW_PUBLIC_URL`, which must be the shop's real https address.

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

### Open decisions for the owner

| Question | Default if nothing is decided |
|---|---|
| Add a `rua` address to DMARC? | No reports |
| An outbox page in the back office? | The database query above |
