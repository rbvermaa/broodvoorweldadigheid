# 0068 SMTP relay with a login, a test mail, and Reply-To on customer mails

Status: accepted, 2026-12-07. Adds to ADR 0014 and ADR 0022.

The owner chose a hosted SMTP relay that needs a login, and decided that customers who
answer a shop mail must reach the bakery. The From address is not read.

| Choice | Why |
|---|---|
| The login is a Compose override, `deploy/compose.smtp.yaml`. `make` adds it when `secrets/smtp-password` exists. It mounts that file as a Compose secret and sets `SMTP_PASSWORD_FILE` and `SMTP_USERNAME` (from `BVW_SMTP_USERNAME`) | A Compose secret needs its file to exist, so it cannot sit in `compose.yaml`: `make up` and `make smoke` must work without it. An optional `env_file`, as for `ai.env`, would put the password in the environment. The same pattern as `compose.lan.yaml` |
| The file exists but `BVW_SMTP_USERNAME` is empty, or `BVW_SMTP_TLS` is still `none`: the server refuses to start and says why (`SmtpConfigError`) | Half a login is a mistake; mail must not silently go out without it |
| The mail variables can live in `deploy/.env`, which Compose already reads and git now ignores. `make` does not read it, so `BVW_SECRETS_DIR` and the ports stay in the shell. The smoke stack passes `--env-file /dev/null` and pins the mail variables to their defaults | A place that survives a new shell. The smoke stack must never pick up the real relay or shop address |
| `cli mail test` (`make mail-test TO=…`) sends one Dutch message through `SmtpSender`, with the settings read by `SmtpConfig::from_lookup` as the server does. It runs as the Compose service `mail` (profile `tools`), which shares the mail settings with `server` through one YAML anchor. It needs no database | The test must take the same path and settings as real mail, and must work before the shop has company details |
| The test message has its own email kind, `test_message`, with a row in `email_kind` although it is never queued | Every `Email` has a kind, and a test keeps the table and the code equal (ADR 0044) |
| Reply-To: `SmtpSender` adds `Reply-To: <From name> <BAKERY_CONTACT_EMAIL>` when the mail goes out, for every kind except `contact_message`, `staff_login_link` and `staff_passkey_changed`. An email with its own reply address (the contact form) keeps it. No contact address: no header | The outbox never stores the bakery address, so erasing a customer (F12), which deletes rows by `reply_to`, cannot match it. No composer call site changes, and mail already queued follows a changed setting |
| Drop alerts, sign-in links, vote and sign-up confirmations get the Reply-To too | They go to customers, and an answer is better read than lost |

Consequences:

- `BAKERY_CONTACT_EMAIL` now has two uses: where contact-form mail goes, and where
  customers' replies go.
- The local default for it is `bakkerij@example.org`; a live stack must set
  `BVW_CONTACT_EMAIL` (docs/go-live.md).
- Mailpit still starts with `make up` when a relay is set. It gets no mail.
