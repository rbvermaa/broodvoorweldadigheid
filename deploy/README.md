Docker Compose stack for local runs and the Gate 1 smoke test (spec "Architecture").
Needs Docker Compose 2.24 or newer, for `configs.content` and the optional `env_file`
in compose.yaml.

    make images                      # build and load the bvw-*:dev images
    nix develop -c cargo run -p cli -- dev-secrets deploy/secrets   # with an older secrets dir: mkdir -m 755 deploy/secrets/oidc
    make up                          # https://localhost:8443/, and Mailpit, which catches all email,
                                     # at https://mail.localhost:8443/
    make up KANIDM=1                 # the same with Kanidm at https://idm.localhost:8443/ (below)
    make up LAN=1                    # also reachable from a phone on the wifi (below)
    make smoke                       # throwaway stack on 18080/18443: health, Kanidm, redirects, session, backup and restore test
    make down                        # stops everything, Kanidm included; the data stays

Ports bind to 127.0.0.1; `make up LAN=1` binds them on 0.0.0.0. `make up` uses the
subnet 10.89.0.0/24 and `make smoke` 10.89.1.0/24, so both can run at once; `BVW_SUBNET` and
`BVW_CADDY_IP` change them if they clash with another network.

Caddy's local CA is in the `caddy` volume at /data/caddy/pki/authorities/local/root.crt.

## Staff sign-in by email link (F13)

Open https://localhost:8443/staff/login (in LAN mode: the LAN address, below), enter your
address and press "Send me a link". Mailpit (https://mail.localhost:8443/, or the LAN
address on port 8025) catches the email; open it and press the button.
The link works once, for 15 minutes (ADR 0062). Every address gets the same answer, so a
typo looks like success: if no mail arrives, check the address with `make staff-list`.

A staff member needs an email address for this. Kanidm sign-ins already copied Kanidm's
address onto the staff row; check, and set it where it is missing:

    make staff-list                                  # id, role, active, name, email
    make staff-email ID=1 EMAIL=you@example.org      # where sign-in links go; empty clears it

New staff need no Kanidm account any more:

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
Kanidm (KANIDM=1) works on the Mac only, and only at https://localhost:8443: the phone
cannot resolve idm.localhost, and the Kanidm callback goes to localhost.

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

## Staff login (F13)

Staff sign in with an email link (above). Kanidm is optional: it runs only with `KANIDM=1`,
which starts the compose profile `kanidm` and points the server at it. Without it the
`kanidm` volume and its data stay, unused; `make down` also stops a Kanidm started earlier.

With Kanidm, staff log in at https://localhost:8443/staff with a passkey. Passkeys need a
real browser, so these steps are manual. Run them once per fresh `kanidm` volume:

    make up KANIDM=1
    make kanidm-setup        # group bvw_staff and OAuth2 client bvw-staff; writes secrets/oidc/client-secret
    make kanidm-person NAME=bas DISPLAY_NAME="Bas" MAIL=bas@example.org

`kanidm-person` adds the person to `bvw_staff`, the only group that may log in, and prints
their `sub` (their Kanidm UUID) and a reset link. Open the
link, add a passkey, then let the person in. The very first owner can come from the
environment instead; it only works while there is no owner yet:

    BVW_BOOTSTRAP_OWNER_SUB=<uuid> make up KANIDM=1     # or BVW_BOOTSTRAP_OWNER_EMAIL=bas@example.org

The sub is safer: the email rule trusts Kanidm's `email_verified`.

Everyone after that is added with a role (owner, baker or counter):

    make staff-add SUB=<uuid> NAME="Tineke" ROLE=counter EMAIL=tineke@example.org

Then open https://localhost:8443/staff, log in with the passkey, and you land on the staff
page. Before `make kanidm-setup`, the Kanidm login does not work yet. Trust Caddy's CA (above) in
the browser, or accept the warnings for localhost and idm.localhost.

`make kanidm-setup` resets the `idm_admin` password each time it runs; nothing else uses it
locally. Kanidm has the network alias `idm.localhost` and listens on the published HTTPS port
number, so the server reaches the same issuer URL as the browser (ADR 0010).

Kanidm's own TLS certificate is self-signed and short-lived (CA 30 days, certificate 5 days).
The kanidm container renews both on its own: at start and every hour, with no restart. It
copies the CA to the `kanidm_ca` volume, where the server reads it. Nothing to do by hand;
see ADR 0010, "TLS certificate renewal".

If postgres stops with "PG_VERSION but no .bvw-init-done and no postmaster.opts", an
earlier first start was interrupted or the volume holds something else. Remove only the
postgres volume to start fresh (`bvw` is the `make up` project name):

    docker compose --file deploy/compose.yaml --project-name bvw stop postgres
    docker compose --file deploy/compose.yaml --project-name bvw rm -f postgres
    docker volume rm bvw_pgdata

Do not use `docker compose down --volumes` (`-v`): it also deletes Kanidm, the Caddy CA and
the backup volume. `make down` never does.

## Backups of the local stack

`make down` and `make up` keep the data; it lives in Docker volumes. To also survive
`down -v` or a broken volume, back it up to a directory on the Mac (ADR 0050):

    make backup              # database (and Kanidm, if it ran) to ~/Backups/bvw, then thin out old runs
    make backup-schedule     # the same every hour; log in ~/Backups/bvw/backup.log
    make backup-unschedule   # stop the hourly backups
    make backup-list         # the runs, newest first

`BVW_BACKUP_DIR=/other/dir` puts the backups elsewhere (an absolute path). The backups keep
24 hourly, 14 daily and 8 weekly runs. The first backup copies `secrets/rustic-password` to
the backup directory; keep it, since the backups only open with it.

Without Kanidm backups in the `kanidm` volume (Kanidm never ran, or not yet), a run stores
the database only and warns; it does not fail. The online backups Kanidm wrote before stay
in its volume and go into every run until Kanidm runs again.

To put a run back (the server stops for a moment; the data from before stays as a second
database, `postgres_before_<number>`):

    make restore-local CONFIRM=yes                          # the newest run
    make restore-local SNAPSHOT=1795640400000000000 CONFIRM=yes   # a run from backup-list

After `docker compose down -v`, start an empty stack with `make up` first, then restore.
This restores the database only. Kanidm (staff and passkeys) comes back with
`make kanidm-setup`, `make kanidm-person` and `make staff-add` (new persons get a new
sub), or from the `kanidm` part of a run (ADR 0050).

The server sends email through Mailpit (`SMTP_HOST=mailpit`). Order emails need the
company's address and KvK number, which have no form yet; until they are set, payments
go through without an email and the server logs why. For the local stack:

    docker compose --file deploy/compose.yaml --project-name bvw exec postgres \
      psql -U postgres -c "UPDATE company SET address = 'Teststraat 1, 1234 AB Testdorp', kvk = '12345678'"

## Recipe import (F20)

Recipe import reads photos with a vision model that runs on the Mac, not in Docker
(ADR 0061). Start it in its own terminal before you import:

    make ai-server    # llama.cpp with Metal on 127.0.0.1:8081; Ctrl-C stops it
    make ai-check     # reads a synthetic recipe and prints the JSON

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
