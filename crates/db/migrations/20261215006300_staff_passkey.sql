-- Staff passkeys (F13, ADR 0063). webauthn_user_handle is the opaque user.id the passkeys
-- of one staff member carry: 32 random bytes, made when they add their first passkey.
ALTER TABLE staff_user
    ADD COLUMN webauthn_user_handle bytea UNIQUE
        CHECK (length(webauthn_user_handle) = 32);

-- public_key is the COSE key as the authenticator sent it; alg its COSE algorithm.
-- sign_count is the authenticator's unsigned 32-bit counter.
CREATE TABLE staff_passkey (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    staff_id bigint NOT NULL REFERENCES staff_user (id) ON DELETE CASCADE,
    credential_id bytea NOT NULL UNIQUE
        CHECK (length(credential_id) BETWEEN 1 AND 1023),
    public_key bytea NOT NULL CHECK (length(public_key) > 0),
    alg integer NOT NULL CHECK (alg IN (-7, -8, -257)),
    sign_count bigint NOT NULL CHECK (sign_count BETWEEN 0 AND 4294967295),
    backup_eligible boolean NOT NULL,
    backup_state boolean NOT NULL,
    transports text[] NOT NULL DEFAULT '{}',
    name text NOT NULL CHECK (btrim(name) <> '' AND length(name) <= 100),
    created_at timestamptz NOT NULL,
    last_used_at timestamptz
);

CREATE INDEX staff_passkey_staff_idx ON staff_passkey (staff_id);

INSERT INTO email_kind (kind) VALUES ('staff_passkey_changed');
