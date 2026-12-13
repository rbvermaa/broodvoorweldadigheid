ALTER TABLE payment ADD COLUMN recheck_at timestamptz;
CREATE INDEX payment_recheck_idx ON payment (recheck_at, id)
    WHERE status IN ('open', 'pending', 'authorized');

CREATE TABLE checkout_stats (
    bake_day_id bigint PRIMARY KEY REFERENCES bake_day (id) ON DELETE CASCADE,
    submissions bigint DEFAULT 0 CHECK (submissions >= 0),
    stock_conflicts bigint DEFAULT 0 CHECK (stock_conflicts >= 0),
    held_out_at timestamptz,
    sold_out_at timestamptz
);

INSERT INTO checkout_stats (bake_day_id, submissions, stock_conflicts)
SELECT id, NULL, NULL FROM bake_day WHERE status <> 'draft';
