# 0070 Production deploy profile: public certificate, no Mailpit, start-up refusals

Status: accepted, 2026-12-09. Adds to ADR 0002, ADR 0014 and ADR 0068.

The repo only had the local proxy setup: `localhost` with Caddy's own certificate, no
redirect, and a `mail.localhost` site for Mailpit, which shows every caught mail without a
login. `make` put the `mail` profile on every Compose call and `SMTP_HOST` defaulted to
`mailpit`. Live like that, anyone could read staff sign-in links and become owner. The
live host is not chosen yet, so nothing here names a machine.

| Choice | Why |
|---|---|
| `make … PROD=1` is the one switch. It adds `deploy/compose.prod.yaml` and leaves `--profile mail` out. `PROD=1` with `LAN=1` is an error | The same pattern as `compose.lan.yaml` and `compose.smtp.yaml`. Without the switch everything is as before, so `make up` and `make smoke` do not change |
| `compose.prod.yaml` removes the `mailpit` service (`!reset null`), `make up PROD=1` removes a Mailpit container left from the local stack (`--remove-orphans`), and the file replaces Caddy's ports with 80 and 443 on every address (`!override`) | Leaving the profile out is not enough: `COMPOSE_PROFILES` in a shell could bring Mailpit back. Compose appends port lists unless told to replace them |
| `BVW_DOMAIN`, `BVW_SMTP_HOST` and `BVW_CONTACT_EMAIL` have no default in production mode; Compose stops with a message naming the missing one. `PUBLIC_URL` is `https://$BVW_DOMAIN`. The relay defaults to STARTTLS on its standard port, not to Mailpit's plain port 1025, and the local recipe model is off unless set | The local defaults (`mailpit`, `bakkerij@example.org`, `localhost`) must never reach the live stack by being forgotten |
| `deploy/Caddyfile.prod` has one site, `{$BVW_DOMAIN}`: certificate through ACME, Caddy's own http to https redirect, reverse proxy to the server. No `mail.` site, no `import` | Caddy's defaults do the right thing for a real domain; the local file had to switch them off |
| HSTS (`max-age=31536000; includeSubDomains`) is set in `Caddyfile.prod`, not in `apps/server/src/security.rs` | Caddy is where TLS ends, and it also covers answers the server never sees, such as a 502 while the server restarts. The server could only go by "`PUBLIC_URL` is https", which is also true for the local stack at `https://localhost:8443`; a browser that gets HSTS for `localhost` forces https on every port of `localhost` for a year and breaks other local servers. One place, so the two cannot disagree |
| HTTP/3 is off in `Caddyfile.prod` and only TCP ports are published | One path for client addresses to check instead of two |
| `BVW_CADDY_ACCESS_LOG=client-addresses` turns on Caddy's request log; default off | docs/go-live.md needs it once, to check that Caddy sees real client addresses. The log leaves out URLs and headers, since sign-in and order links carry their token in the path. Left on, it would keep visitor addresses |
| The server refuses to start when `PUBLIC_URL` is not local and `SMTP_HOST` is `mailpit`, `BAKERY_CONTACT_EMAIL` is at `example.org`, `.com` or `.net`, or the Mollie key is missing or starts with `test_`. The first two are `ConfigError`s from `Config::from_lookup`; the key checks run in `payment_provider::from_config` | The Compose file is one way to start the server, not the only one. The same style as the dev-login refusals |
| "Local" is: `localhost`, names under `.localhost` and `.test`, and loopback, private (10/8, 172.16/12, 192.168/16) and link-local IPv4 addresses. Everything else counts as live, the default `PUBLIC_URL` included | Covers the local stack, the smoke stack, LAN mode (ADR 0062) and the e2e VM (`broodvoorweldadigheid.test`). `.test` is reserved and can never get a public certificate. Unknown names count as live, which is the safe side |

Consequences:

- A server started by hand without `PUBLIC_URL` has the live default, so it now refuses a
  `test_` key and, without `MOLLIE_API_KEY_FILE`, does not start at all. Set
  `PUBLIC_URL=https://broodvoorweldadigheid.test` or a localhost URL (e2e/README.md).
- A LAN address outside the private ranges (a VPN's 100.64/10, say) counts as live;
  LAN mode with Mailpit then does not start.
- `includeSubDomains` covers every name under the domain. Each one must serve https before
  the first visitor gets the header (docs/go-live.md).
- HSTS and the redirect are not covered by a Rust test. `caddy adapt --validate` accepts
  the file; docs/go-live.md checks the live answers.
- Whether Caddy sees real client addresses, for IPv4 and IPv6, depends on the host's
  Docker network setup. It is a go-live check, since the rate limiter counts per address.
- The Mailpit refusal matches the name `mailpit` only. It catches a forgotten setting, not
  every wrong one.
- The Mollie key comes from `deploy/secrets/mollie-api-key`, mounted by
  `compose.mollie.yaml`, which `make` adds when the file exists, as for the SMTP password.
  `make up PROD=1` stops without the file.
- `www.` is not served. Open question in docs/go-live.md.
