ALTER TABLE company ADD COLUMN waitlist_enabled boolean NOT NULL DEFAULT false;

INSERT INTO email_kind (kind) VALUES ('waitlist_confirmation'), ('waitlist_notice');

CREATE TABLE waitlist (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    bake_day_id bigint NOT NULL,
    product_id bigint NOT NULL,
    email text NOT NULL CHECK (btrim(email) <> ''),
    created_at timestamptz NOT NULL,
    confirmed_at timestamptz,
    confirm_hash bytea UNIQUE,
    leave_hash bytea NOT NULL UNIQUE,
    confirmation_id bigint UNIQUE,
    notice_id bigint UNIQUE,
    FOREIGN KEY (bake_day_id, product_id)
        REFERENCES bake_day_product (bake_day_id, product_id) ON DELETE CASCADE,
    CHECK ((confirmed_at IS NULL) = (confirm_hash IS NOT NULL)),
    CHECK (notice_id IS NULL OR confirmed_at IS NOT NULL)
);

CREATE UNIQUE INDEX waitlist_one_address ON waitlist (bake_day_id, product_id, lower(email));
CREATE INDEX waitlist_fifo ON waitlist (bake_day_id, product_id, confirmed_at, id);

-- Recheck at SMTP delivery, including retries. The clock comes from the caller.
CREATE FUNCTION waitlist_stock(day_id bigint, item_id bigint, at_time timestamptz)
RETURNS bigint LANGUAGE sql STABLE AS $$
    WITH taking AS (
        SELECT id, pickup_slot_id
        FROM "order"
        WHERE bake_day_id = day_id AND (status IN ('paid', 'confirmed', 'picked_up')
            OR (status = 'pending_payment' AND hold_expires_at > at_time))
    ), slots AS (
        SELECT coalesce(sum(greatest(0, coalesce(s.max_orders, 2147483647)
            - (SELECT count(*) FROM taking WHERE pickup_slot_id = s.id))), 0)::bigint AS free
        FROM pickup_slot s WHERE s.bake_day_id = day_id
    )
    SELECT least(slots.free, greatest(0, coalesce(r.max_qty, 2147483647)
        - coalesce((SELECT sum(l.qty) FROM order_line l JOIN taking t ON t.id = l.order_id
            WHERE l.product_id = item_id), 0)
        - coalesce((SELECT sum(qty) FROM production_extra
            WHERE bake_day_id = day_id AND product_id = item_id), 0)))
    FROM bake_day_product r JOIN bake_day d ON d.id = r.bake_day_id
        JOIN product p ON p.id = r.product_id CROSS JOIN company c CROSS JOIN slots
    WHERE d.id = day_id AND p.id = item_id AND d.online_ordering AND d.status = 'open'
        AND d.cutoff_at > at_time AND c.waitlist_enabled AND p.active AND p.sold_online
        AND p.allergens_approved_at IS NOT NULL AND c.may_contain_approved_at IS NOT NULL
$$;
