-- The address a shop checkout came from, to cap unpaid holds per client. Personal data:
-- the hold-expiry job deletes the row once the order is paid, cancelled or past its hold.
CREATE TABLE order_hold_client (
    order_id bigint PRIMARY KEY REFERENCES "order" (id) ON DELETE CASCADE,
    client text NOT NULL CHECK (client <> '')
);

CREATE INDEX order_hold_client_client_idx ON order_hold_client (client);
