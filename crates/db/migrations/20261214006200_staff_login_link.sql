-- Staff sign-in by emailed one-time link (F13, ADR 0062). Only the SHA-256 of the token
-- is stored. email is the address the link went to, trimmed and lower-cased; staff_id is
-- NULL for a link to BVW_BOOTSTRAP_OWNER_EMAIL while there is no owner yet.
CREATE TABLE staff_login_link (
    token_hash bytea PRIMARY KEY CHECK (length(token_hash) = 32),
    staff_id bigint REFERENCES staff_user (id) ON DELETE CASCADE,
    email text NOT NULL CHECK (email <> ''),
    created_at timestamptz NOT NULL,
    expires_at timestamptz NOT NULL,
    used_at timestamptz
);

CREATE INDEX staff_login_link_email_idx ON staff_login_link (email, created_at);
CREATE INDEX staff_login_link_staff_idx ON staff_login_link (staff_id);

INSERT INTO email_kind (kind) VALUES ('staff_login_link');
