-- The owner's switch for the shop's own drop alerts and the link to the newsletter the
-- owner runs outside this system (F9a, ADR 0065).
ALTER TABLE company
    ADD COLUMN drop_alerts boolean NOT NULL DEFAULT true,
    ADD COLUMN newsletter_url text
        CHECK (newsletter_url ~ '^https://[^[:space:]]+$' AND length(newsletter_url) <= 300);
