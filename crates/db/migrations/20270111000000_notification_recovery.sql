CREATE OR REPLACE VIEW outstanding_confirmation AS
SELECT o.id, o.payment_mode, o.created_at, s.ends_at, e.status AS mail_status, e.created_at AS queued_at
FROM "order" o JOIN pickup_slot s ON s.id = o.pickup_slot_id
JOIN bake_day b ON b.id = o.bake_day_id
JOIN customer c ON o.customer_id = c.id
LEFT JOIN email_outbox e ON e.dedupe_key = 'order-confirmation:' || o.id
LEFT JOIN confirmation_delivery d ON d.order_id = o.id
WHERE o.status IN ('paid', 'confirmed') AND c.erased_at IS NULL AND d.order_id IS NULL
AND e.status IS DISTINCT FROM 'sent' AND b.status <> 'cancelled'
AND NOT EXISTS (SELECT FROM charity_invoice_refund f WHERE f.order_id = o.id);

CREATE TABLE waitlist_dispatch (
    notice_id bigint PRIMARY KEY REFERENCES email_outbox(id) ON DELETE CASCADE,
    bake_day_id bigint NOT NULL,
    product_id bigint NOT NULL
);
CREATE INDEX waitlist_dispatch_product ON waitlist_dispatch (bake_day_id, product_id);

INSERT INTO waitlist_dispatch (notice_id, bake_day_id, product_id)
SELECT e.id, w.bake_day_id, w.product_id FROM waitlist w
JOIN email_outbox e ON w.notice_id = e.id;
