-- F16a (ADR 0059): when each recipe version was put in use, for the cost history, and the
-- margin a product needs to count as healthy.

CREATE TABLE recipe_version_use (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    recipe_id bigint NOT NULL,
    recipe_version_id bigint NOT NULL,
    -- NULL: in use from the start.
    in_use_from timestamptz,
    FOREIGN KEY (recipe_version_id, recipe_id)
        REFERENCES recipe_version (id, recipe_id) ON DELETE CASCADE
);

CREATE INDEX recipe_version_use_recipe_idx
    ON recipe_version_use (recipe_id, in_use_from NULLS FIRST, id);

-- Rows go only when their draft version is deleted. Until a recipe's first switch it has
-- no rows; that switch also records the version it replaces, without a time.
CREATE FUNCTION refuse_recipe_version_use_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'recipe version use is history; add a new row instead'
        USING ERRCODE = 'restrict_violation';
END;
$$;

CREATE TRIGGER recipe_version_use_history BEFORE UPDATE ON recipe_version_use
    FOR EACH ROW EXECUTE FUNCTION refuse_recipe_version_use_change();

ALTER TABLE company
    ADD COLUMN margin_threshold_pct smallint NOT NULL DEFAULT 40
        CHECK (margin_threshold_pct BETWEEN 0 AND 100);
