-- The flour a starter ingredient is fed with, for the shopping list and costing (ADR 0071).
ALTER TABLE ingredient
    ADD COLUMN starter_flour_id bigint REFERENCES ingredient (id) ON DELETE SET NULL,
    ADD CONSTRAINT ingredient_starter_flour_only_starter
        CHECK (starter_flour_id IS NULL OR role = 'starter'),
    ADD CONSTRAINT ingredient_starter_flour_not_itself
        CHECK (starter_flour_id <> id);

CREATE INDEX ingredient_starter_flour_idx ON ingredient (starter_flour_id)
    WHERE starter_flour_id IS NOT NULL;
