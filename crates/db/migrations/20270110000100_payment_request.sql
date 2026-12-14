CREATE TABLE payment_request (
    order_id bigint NOT NULL REFERENCES "order" (id) ON DELETE CASCADE,
    attempt integer NOT NULL CHECK (attempt > 0),
    methods text[] NOT NULL,
    PRIMARY KEY (order_id, attempt)
);
