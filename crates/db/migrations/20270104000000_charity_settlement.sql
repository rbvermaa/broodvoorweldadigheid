CREATE TABLE charity_invoice_receipt (
    invoice_id bigint PRIMARY KEY REFERENCES manual_invoice (id),
    paid_on date NOT NULL,
    amount_cents bigint NOT NULL CHECK (amount_cents > 0),
    recorded_at timestamptz NOT NULL,
    recorded_by text NOT NULL CHECK (recorded_by <> '')
);

CREATE TABLE charity_invoice_refund (
    order_id bigint PRIMARY KEY REFERENCES "order" (id),
    invoice_id bigint NOT NULL REFERENCES charity_invoice_receipt (invoice_id),
    amount_cents bigint NOT NULL CHECK (amount_cents > 0),
    recorded_at timestamptz NOT NULL,
    recorded_by text NOT NULL CHECK (recorded_by <> '')
);

CREATE TRIGGER charity_invoice_receipt_append_only
    BEFORE UPDATE OR DELETE ON charity_invoice_receipt
    FOR EACH ROW EXECUTE FUNCTION refuse_row_change();
CREATE TRIGGER charity_invoice_refund_append_only
    BEFORE UPDATE OR DELETE ON charity_invoice_refund
    FOR EACH ROW EXECUTE FUNCTION refuse_row_change();

CREATE TABLE prepared_transfer (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    charity_id bigint NOT NULL UNIQUE REFERENCES charity (id),
    up_to date NOT NULL,
    amount_cents bigint NOT NULL CHECK (amount_cents > 0),
    prepared_at timestamptz NOT NULL,
    prepared_by text NOT NULL CHECK (prepared_by <> '')
);

CREATE TABLE prepared_transfer_allocation (
    prepared_id bigint NOT NULL REFERENCES prepared_transfer (id) ON DELETE CASCADE,
    allocation_id bigint NOT NULL UNIQUE REFERENCES donation_allocation (id),
    paid_cents bigint NOT NULL CHECK (paid_cents >= 0),
    refunded_cents bigint NOT NULL CHECK (refunded_cents >= 0),
    PRIMARY KEY (prepared_id, allocation_id)
);
