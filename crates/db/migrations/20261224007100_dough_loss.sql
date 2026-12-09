-- Dough loss, a preferment's build extra and spare pieces (ADR 0071).
ALTER TABLE company
    ADD COLUMN dough_loss_pct_x1000 integer NOT NULL DEFAULT 0
        CHECK (dough_loss_pct_x1000 BETWEEN 0 AND 10000 AND dough_loss_pct_x1000 % 100 = 0);

ALTER TABLE recipe
    ADD COLUMN dough_loss_pct_x1000 integer
        CHECK (dough_loss_pct_x1000 BETWEEN 0 AND 10000 AND dough_loss_pct_x1000 % 100 = 0),
    ADD COLUMN build_extra_g integer CHECK (build_extra_g BETWEEN 1 AND 100000),
    ADD COLUMN build_extra_pct_x1000 integer
        CHECK (build_extra_pct_x1000 BETWEEN 100 AND 100000 AND build_extra_pct_x1000 % 100 = 0),
    ADD CONSTRAINT recipe_build_extra_one_unit
        CHECK (build_extra_g IS NULL OR build_extra_pct_x1000 IS NULL);

-- Copied from the recipe or the bakery when the batch is made; batches from before keep 0.
ALTER TABLE batch
    ADD COLUMN dough_loss_pct_x1000 integer NOT NULL DEFAULT 0
        CHECK (dough_loss_pct_x1000 BETWEEN 0 AND 10000 AND dough_loss_pct_x1000 % 100 = 0);

ALTER TABLE production_extra
    DROP CONSTRAINT production_extra_purpose_check,
    ADD CONSTRAINT production_extra_purpose_check
        CHECK (purpose IN ('freezer', 'sumup', 'samples', 'other', 'spare'));

CREATE FUNCTION refuse_batch_dough_loss_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'batch % keeps the dough loss it was made with', OLD.id
        USING ERRCODE = 'restrict_violation';
END;
$$;

CREATE TRIGGER batch_dough_loss_kept BEFORE UPDATE ON batch
    FOR EACH ROW WHEN (NEW.dough_loss_pct_x1000 <> OLD.dough_loss_pct_x1000)
    EXECUTE FUNCTION refuse_batch_dough_loss_change();
