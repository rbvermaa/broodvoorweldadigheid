# 0063 Staff passkeys in our own server

Status: accepted, 2026-12-01

Step 2 of the move away from Kanidm (ADR 0062): staff sign in with a passkey that our own
server checks. The owner decided on 2026-12-01 to write the WebAuthn checks ourselves on
ring instead of adding a WebAuthn crate.

## Verifier

`auth::webauthn` follows W3C WebAuthn Level 3 §7.1 (registration) and §7.2 (sign-in) step
by step; `crates/auth/tests/webauthn.rs` has a test per step, against
`testkit::FakeAuthenticator`, a software authenticator signing with ring.

| Choice | Why |
|---|---|
| Our own verifier; new direct dependency of `auth`: only `ciborium` 0.2.2, already in Cargo.lock through hayagriva. ring does the signatures | Owner decision. The WebAuthn crates pull in openssl or many new crates |
| ES256 (-7), EdDSA with Ed25519 (-8) and RS256 (-257, ring's `RSA_PKCS1_2048_8192_SHA256`: a modulus of 2048 to 8192 bits, an odd exponent of at least 3); any other algorithm, key type, curve or key size is refused | What passkeys on phones, laptops and security keys use. RS256 is for Windows Hello |
| Attestation `none` only: we ask for `none` and ignore `fmt` and `attStmt` | We do not limit which authenticators staff use, so attestation would only add code to get wrong |
| A challenge is 32 bytes from ring's `SystemRandom`, kept in the session with its ceremony, its expiry and, for a registration, the `user.id` it was offered for. The server takes it out of the session before checking, so it is used once. It expires after 5 minutes on the injected clock; the browser's `timeout` is the same | §13.4.3. A registration challenge cannot be used to sign in, or the other way round, and a passkey is only stored for the staff member whose `user.id` it carries. Two requests that load the same session at the same moment could both find the challenge; that needs the victim's session cookie and their signed answer, so we accept it |
| `clientDataJSON`: type `webauthn.create` / `webauthn.get`, the challenge, the origin exactly, `crossOrigin` false or absent and no `topOrigin` | We are never framed |
| The RP ID is the host of `PUBLIC_URL`; the one origin we accept is that URL's scheme, host and port. Plain http only on `localhost`. An IP address cannot be an RP ID, so with an IP in `PUBLIC_URL` (LAN mode) there are no passkeys and staff use the email link | Browsers only allow these |
| User presence and user verification are both required. BE and BS are stored; BS without BE is refused; BE may not change after registration | A passkey stands in for a password and a second factor, so the device must check who holds it |
| Attested credential data is required on registration and refused on sign-in. We ask for no extensions. On registration the only extension output allowed is `credProtect` (1–3); on sign-in any extension data (ED) is refused. Bytes after the authenticator data, the COSE key or the attestation object are refused | Chromium asks security keys for `credProtect` on discoverable credentials, and it changes nothing we check. Nothing else unchecked rides along |
| A credential id is 1 to 1023 bytes and must equal the one in the authenticator data | §7.1 step 23 |
| Discoverable credentials only (`residentKey: required`); sign-in sends no `allowCredentials`. `user.id` is 32 random bytes per staff member, not their id or address. The answer must carry a user handle, and the passkey must belong to it | Nobody types a name, and the browser learns nothing about who works here |
| The signature counter must go up. A counter that is 0 and stays 0 is fine | Synced passkeys (Apple, Google) always report 0; anything else not going up may be a cloned key |

## Server

| Choice | Why |
|---|---|
| `staff_passkey` holds credential id (unique across all staff), COSE public key, alg, sign count, BE, BS, transports, name, created and last used; `staff_user.webauthn_user_handle` is made when someone first opens "Your passkeys". Both additive | §7.1 step 24 is the unique index; a second registration of a credential id is refused |
| `/staff/login` renders the sign-in options into the passkey button, with a fresh challenge in the session. `POST /staff/login/passkey` takes the answer as JSON with the CSRF header, and ends in `staff_session::adopt`, the second half of `staff_session::sign_in` (ADR 0010), with the login its transaction started. A failed try answers with new options | Safari only opens the passkey prompt straight from a tap, not after an `await fetch`. The route shares the staff login rate limit and session layer |
| The JavaScript is one block in design/app.js: `parseCreationOptionsFromJSON` / `parseRequestOptionsFromJSON`, the credential's `toJSON()`, and a message when the browser lacks them. No inline script | The CSP stays as it is; browsers without these get the email link |
| "Your passkeys" (`/staff/passkeys`) lists, renames, adds and removes your own passkeys; no permission needed. Without an email address your last passkey cannot be removed | There must always be a way to sign in |
| A passkey is stored only for the staff member whose `user.id` the challenge carried, and only from the session that got the challenge | No passkey lands on someone else |
| After an email-link sign-in, staff without a passkey land on "Your passkeys" with a nudge | The email link is the fallback, not the daily way in |
| Every add, remove or reset queues an English email to the active owners with an address, in the same transaction | A passkey nobody expected does not go unnoticed |
| `make staff-passkey-reset ID=…` (`cli staff passkey-reset`) removes all passkeys of one person, ends their logins and clears their user handle, under a lock on their staff row. Adding a passkey takes the same lock and needs the handle; a passkey sign-in creates its login in the transaction that updates the passkey | Lost or stolen device; they come back through the email link. A registration or sign-in in flight cannot slip past the reset |
| The first owner still comes in through `BVW_BOOTSTRAP_OWNER_EMAIL` and the email link (ADR 0062), then adds a passkey | No separate bootstrap for passkeys |
| No e2e flow: the e2e VM's browser does not open the site at `PUBLIC_URL`'s origin, so WebAuthn cannot run there. The server tests drive the whole flow with `testkit::FakeAuthenticator` | |

## Kanidm removed

Once passkeys were in, Kanidm went (owner decision 2026-12-01).

| Choice | Why |
|---|---|
| Gone: the kanidm compose service and profile, the bvw-kanidm image, `make kanidm-setup` / `kanidm-person` / `KANIDM=1`, the Caddy `idm.localhost` site, `cli kanidm`, `cli entrypoint kanidm` and its certificate renewer, the server's OIDC client (`auth::oidc`, `/staff/login/kanidm`, `/staff/oidc/callback`, `OIDC_*`, `BVW_BOOTSTRAP_OWNER_SUB`), `testkit::FakeOidc`, and `cli backup run --kanidm` | One way in that we check ourselves, plus the email link; no second service to run, back up and renew certificates for |
| `staff_user.oidc_sub` stays, `NOT NULL UNIQUE`, filled with a random UUID for new staff; `cli staff add` has no `--sub` | Migrations only add (CLAUDE.md rule 7); dropping the column is a later release |
| The `kanidm` and `kanidm_ca` volumes are not deleted; compose no longer names them. `make down` passes `--remove-orphans`, so a Kanidm container from before stops | The owner deletes the volumes by hand when the old data is no longer wanted (deploy/README.md) |
| `make smoke` checks that /staff/login carries the passkey button instead of the Kanidm redirect, and that a backup run is complete | |

Amended 2026-12-05: a passkey sign-in writes an `audit_log` entry (`staff_user` `signed_in`,
`{"method": "passkey"}`) in the transaction that updates the passkey and starts the login, as
an email link does (ADR 0062). The logboek shows it (ADR 0058). `auth::staff::find_by_sub`
is gone: nothing looks staff up by `oidc_sub` any more; the column stays. The workspace
`reqwest` no longer turns on `rustls-tls-manual-roots`; only the OIDC client used it.
Passkey names also lose the bidi marks U+200E, U+200F and U+061C.
