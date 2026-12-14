ALTER TABLE company ADD COLUMN last_backup_at timestamptz;
INSERT INTO email_kind (kind) VALUES ('staff_daily');

CREATE TABLE confirmation_delivery (
    order_id bigint PRIMARY KEY REFERENCES "order"(id) ON DELETE CASCADE,
    sent_at timestamptz NOT NULL
);

INSERT INTO confirmation_delivery (order_id, sent_at)
SELECT o.id, e.sent_at FROM "order" o
JOIN email_outbox e ON e.dedupe_key = 'order-confirmation:' || o.id
WHERE e.status = 'sent';

CREATE FUNCTION record_confirmation_delivery() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO confirmation_delivery (order_id, sent_at)
    SELECT id, NEW.sent_at FROM "order"
    WHERE id = substring(NEW.dedupe_key from '^order-confirmation:([0-9]+)$')::bigint
    ON CONFLICT DO NOTHING;
    RETURN NEW;
END;
$$;

CREATE TRIGGER confirmation_delivered AFTER INSERT OR UPDATE OF status ON email_outbox
FOR EACH ROW WHEN (NEW.status = 'sent' AND NEW.kind = 'order_confirmation')
EXECUTE FUNCTION record_confirmation_delivery();

CREATE VIEW outstanding_confirmation AS
SELECT o.id, o.payment_mode, o.created_at, s.ends_at, e.status AS mail_status, e.created_at AS queued_at
FROM "order" o JOIN pickup_slot s ON s.id = o.pickup_slot_id
JOIN customer c ON o.customer_id = c.id
LEFT JOIN email_outbox e ON e.dedupe_key = 'order-confirmation:' || o.id
LEFT JOIN confirmation_delivery d ON d.order_id = o.id
WHERE o.status IN ('paid', 'confirmed') AND c.erased_at IS NULL AND d.order_id IS NULL
AND e.status IS DISTINCT FROM 'sent';
