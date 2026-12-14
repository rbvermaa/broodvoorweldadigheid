ALTER TABLE payment_request
    ADD COLUMN revision integer NOT NULL DEFAULT 0 CHECK (revision >= 0),
    ADD COLUMN rejected boolean NOT NULL DEFAULT false;
