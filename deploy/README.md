Docker Compose stack for local runs and the Gate 1 smoke test (spec "Architecture").
Needs Docker Compose 2.24 or newer, for `configs.content` and the optional `env_file`
in compose.yaml.

    make images                      # build and load the bvw-*:dev images
    nix develop -c cargo run -p cli -- dev-secrets deploy/secrets
    make up                          # https://localhost:8443/, and Mailpit, which catches all email,
                                     # at https://mail.localhost:8443/
    make up LAN=1                    # also reachable from a phone on the wifi (below)
    make smoke                       # throwaway stack on 18080/18443: health, passkey sign-in page, redirects, session, server login, backup and restore test
    make down                        # stops everything; the data stays

## Database logins

The server logs in to Postgres as `bvw_server`, which may only read and write rows in the
shop's tables; it cannot create or change tables, read other schemas or run programs
(ADR 0075). `postgres` stays the owner and is used by the migrate job, `make backup`,
`make restore-local` and `make staff-*`. Both logins live in `secrets/`:

| File | Used by |
|---|---|
| `postgres-password`, `database.env` | Postgres itself, the migrate job, backups and restores |
| `server-db-password`, `server-database.env` | the migrate job, which creates `bvw_server` and sets its password; the server |

`dev-secrets` writes all of them. A secrets directory from before `bvw_server` gets the
two `server-*` files on the next `make up`, `make staff-*` or `make restore-local` (run
`make images` first; backups and `make down` work without the files). It runs
`cli dev-secrets --add-missing` from the `bvw-backup` image, which only adds missing files
and never reads the others. It refuses a secrets directory that other users can open:
run `chmod 700` on it first (a directory made by hand often has mode 755). Every start of the migrate job then creates or repairs the role
and gives it its rights on every table, also on tables a new migration adds. A restore gives them again.

Rolling back to an image from before `bvw_server` (ADR 0075): also set
`BVW_SERVER_DATABASE_ENV=database.env`, so that server logs in as `postgres` again; its job
queue setup creates tables, which `bvw_server` may not.

Ports bind to 127.0.0.1; `make up LAN=1` binds them on 0.0.0.0. `make up` uses the
subnet 10.89.0.0/24 and `make smoke` 10.89.1.0/24, so both can run at once; `BVW_SUBNET` and
`BVW_CADDY_IP` change them if they clash with another network.

Caddy's local CA is in the `caddy` volume at /data/caddy/pki/authorities/local/root.crt.

## The live shop (production mode)

Everything above is the local stack. It must never be reachable from the internet:
Mailpit shows every caught email, staff sign-in links included, without a login.

The live shop runs with one switch, `PROD=1` (ADR 0070):

    export PROD=1          # in every shell that runs make for the live stack
    make up                # https://$BVW_DOMAIN on ports 80 and 443

| | Local (`make up`) | Live (`make up PROD=1`) |
|---|---|---|
| Compose files | `compose.yaml` | plus `compose.prod.yaml` |
| Caddy config | `Caddyfile`: `localhost`, Caddy's own certificate | `Caddyfile.prod`: `BVW_DOMAIN`, public certificate, http to https redirect, HSTS |
| Ports | 8080 and 8443 on 127.0.0.1 | 80 and 443 on every address |
| Mailpit | runs, at `mail.localhost` | does not exist |
| `BVW_DOMAIN`, `BVW_SMTP_HOST`, `BVW_CONTACT_EMAIL` | have local defaults | must be set (`deploy/.env`); Compose stops when one is missing |
| `secrets/mollie-api-key` | optional: without it checkout cannot take payments | must exist; `make up` stops without it |

The server also refuses to start when its public address is not a local one and the relay
is `mailpit`, the contact address is a placeholder at `example.org`, or the Mollie key is
missing or a `test_` key. The steps and the checks for the live host are in
[docs/go-live.md](../docs/go-live.md), "Proxy and TLS".

## Payments (Mollie)

The server reads the Mollie API key from `secrets/mollie-api-key`, one line. When the file
exists, `make` adds `compose.mollie.yaml`, which mounts it into the server as a secret; the
key never goes in an environment variable, `deploy/.env` or a log. Keep it out of git;
`deploy/secrets/` is ignored. The server runs as uid 1000, so the file must be readable by
others, as the SMTP password is:

    (umask 022; cat > deploy/secrets/mollie-api-key)    # paste, Enter, Ctrl-D
    make down && make up

Locally, only ever use the `test_` key: the local stack also accepts a `live_` key, which
would take real payments. Mollie cannot reach the webhook at a local address, so a local
order does not turn paid by itself. The live shop needs the `live_` key; the server refuses
a `test_` key there.

Without the file the local stack and `make smoke` run as before: the shop shows drops,
checkout says payments are not possible right now, and the server log says
"MOLLIE_API_KEY_FILE is not set". In production mode (`PROD=1`) `make up` stops without the
file, and a server started another way does not start on a live address without a key.

## Staff sign-in by email link (F13)

Open https://localhost:8443/staff/login (in LAN mode: the LAN address, below), enter your
address and press "Send me a link". Mailpit (https://mail.localhost:8443/, or the LAN
address on port 8025) catches the email; open it and press the button.
The link works once, for 15 minutes (ADR 0062). Every address gets the same answer, so a
typo looks like success: if no mail arrives, check the address with `make staff-list`.

A staff member needs an email address for this; check, and set it where it is missing:

    make staff-list                                  # id, role, active, name, email
    make staff-email ID=1 EMAIL=you@example.org      # where sign-in links go; empty clears it

New staff get a role (owner, baker or counter) and an address:

    make staff-add NAME="Tineke" ROLE=counter EMAIL=tineke@example.org

On an empty database, `BVW_BOOTSTRAP_OWNER_EMAIL=you@example.org make up` lets that
address ask for a link and become the first owner. It only works while there is no owner.

The sign-in email needs the company name, which the database has from the start (not the
address and KvK number that order emails need). Links point at `BVW_PUBLIC_URL`.

## Staff passkeys (F13)

After signing in by email link, staff without a passkey land on "Your passkeys"
(/staff/passkeys, also linked at the bottom of the staff home). "Add a passkey" stores one
from this device or a phone; next time "Sign in with a passkey" on /staff/login does it
in one tap (ADR 0063). The owners get an email whenever someone adds or removes a
passkey.

Passkeys work at https://localhost:8443 and on the real domain. In LAN mode the address is
an IP address, which cannot carry passkeys: the button is not shown and the email link
stays.

A lost or stolen device: remove that person's passkeys, then they sign in by email link
and add a new one:

    make staff-passkey-reset ID=3     # id from make staff-list

Kanidm is gone (ADR 0063). A stack that ran it still has the volumes `bvw_kanidm` and
`bvw_kanidm_ca` (`bvw` is the `make up` project name); nothing uses them. Delete them by hand once you no longer want the old
Kanidm data (`make down` first, so no container holds them):

    docker volume rm bvw_kanidm bvw_kanidm_ca

The old `secrets/oidc/` directory is unused too.

## Phone on the home wifi

To try the shop on a phone, start the stack in LAN mode. It takes the Mac's wifi address
from `ipconfig getifaddr en0`; `LAN_IP=192.168.1.20` sets another:

    make down
    make up LAN=1

Then, on the phone (same wifi):

| What | URL |
|---|---|
| Shop and back office | https://<LAN_IP>:8443/ (for example https://10.0.0.18:8443/) |
| Mailpit | https://<LAN_IP>:8025/ |

In LAN mode the server's `PUBLIC_URL` is the LAN address, so links in emails (orders,
sign-in links) open on the phone. Use the LAN address on the Mac too: a session from
https://localhost:8443 does not carry over to the LAN address, and email links point at the
LAN address. `make down` and `make up` (without `LAN=1`) go back to 127.0.0.1 only. The
first time, macOS may ask whether Docker may accept incoming connections; allow it.

LAN mode is for a home network you trust: everyone on it can open the shop and Mailpit,
and so read every caught email, sign-in links included.

Caddy signs the LAN address with its own local CA, so Safari warns the first time. Either
tap "Show Details" → "visit this website" (Safari asks again now and then), or trust the
CA once:

1. Copy the CA to the Mac: `docker compose --file deploy/compose.yaml --project-name bvw cp caddy:/data/caddy/pki/authorities/local/root.crt ~/Desktop/bvw-caddy-root.crt`
2. AirDrop `bvw-caddy-root.crt` to the iPhone and allow it. Then Settings → General → VPN &
   Device Management → the downloaded profile → Install.
3. Settings → General → About → Certificate Trust Settings → turn on full trust for
   "Caddy Local Authority".

The CA stays the same as long as the `caddy` volume does; `docker compose down -v` makes a
new one, and then the phone needs the new file.

If postgres stops with "PG_VERSION but no .bvw-init-done and no postmaster.opts", an
earlier first start was interrupted or the volume holds something else. Remove only the
postgres volume to start fresh (`bvw` is the `make up` project name):

    docker compose --file deploy/compose.yaml --project-name bvw stop postgres
    docker compose --file deploy/compose.yaml --project-name bvw rm -f postgres
    docker volume rm bvw_pgdata

Do not use `docker compose down --volumes` (`-v`): it also deletes the database, the Caddy CA
and the backup volume. `make down` never does.

## Backups of the local stack

`make down` and `make up` keep the data; it lives in Docker volumes. To also survive
`down -v` or a broken volume, back it up to a directory on the Mac (ADR 0050):

    make backup              # database to ~/Backups/bvw, then thin out old runs
    make backup-schedule     # the same every hour; log in ~/Backups/bvw/backup.log
    make backup-unschedule   # stop the hourly backups
    make backup-list         # the runs, newest first

`BVW_BACKUP_DIR=/other/dir` puts the backups elsewhere (an absolute path). The backups keep
24 hourly, 14 daily and 8 weekly runs. The first backup copies `secrets/rustic-password` to
the backup directory; keep it, since the backups only open with it.

To put a run back (the server stops for a moment; the data from before stays as a second
database, `postgres_before_<number>`):

    make restore-local CONFIRM=yes                          # the newest run
    make restore-local SNAPSHOT=1795640400000000000 CONFIRM=yes   # a run from backup-list

After `docker compose down -v`, start an empty stack with `make up` first, then restore.
Staff, their passkeys and their sign-in links are in the database, so they come back with
it. Runs from before Kanidm was removed (ADR 0063) also hold a `kanidm` part; restoring
skips it.

The server sends email through Mailpit (`SMTP_HOST=mailpit`). `make mail-test TO=you@example.org`
sends one test email the same way. A real relay with a login, the `BVW_SMTP_*` variables
and the go-live checks are in [docs/go-live.md](../docs/go-live.md). Replies from customers go to
`BVW_CONTACT_EMAIL` (ADR 0068). The mail variables can live in `deploy/.env`.

Order emails need the
company's address and KvK number, which have no form yet; until they are set, payments
go through without an email and the server logs why. For the local stack:

    docker compose --file deploy/compose.yaml --project-name bvw exec postgres \
      psql -U postgres -c "UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'"

## Recipe import (F20)

Recipe import reads photos with a vision model that runs on the Mac, not in Docker
(ADR 0061). Start it in its own terminal before you import:

    make ai-server    # llama.cpp with Metal on 127.0.0.1:8081; Ctrl-C stops it
    make ai-check     # reads a synthetic recipe and prints the JSON
    make ai-ui        # opens the chat page llama.cpp serves on the same port

The first start downloads the model, about 6 GB, into `~/.cache/huggingface`; later starts
take a few seconds. The server in the stack finds the model at
`http://host.docker.internal:8081` (`BVW_AI_BASE_URL`). The stack starts without it; set
`BVW_AI_BASE_URL=` and `BVW_AI_MODEL=` (both empty) to leave the local model out.

## Recipe photos: Claude, Gemini or a hosted model (F20)

The local model needs no key. To also offer Claude, Gemini or a hosted OpenAI-compatible
model on the import page, put their keys in `secrets/ai.env`. The file is optional: without
it, or with a line left out, that provider is simply not offered. Each provider gets only the
recipe photos, never customer data (ADR 0061).

    # secrets/ai.env  (chmod 600; never commit it)
    ANTHROPIC_API_KEY=sk-ant-...         # Claude; model claude-opus-5-5 unless CLAUDE_MODEL is set
    GEMINI_API_KEY=...                   # Gemini; model gemini-4-hydrogen unless GEMINI_MODEL is set
    AI2_BASE_URL=https://...             # a second OpenAI-compatible endpoint, such as Hetzner's
    AI2_MODEL=glm-5.3-flash              #   (GLM 5.3 Flash is the Hetzner model that reads images)
    AI2_API_KEY=...
    AI2_LABEL=Hetzner

Then `make down && make up`. The keys stay in the environment only: they are never stored
in the database, logged, or shown in an error. Settings → "Default model for recipe import"
picks the one the import page starts with.
A key goes only over https: the server does not start when an endpoint with a key has a
plain `http://` URL, unless that URL points at localhost.
