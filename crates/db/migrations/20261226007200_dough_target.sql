-- The water temperature helper on the batch page (F14a, ADR 0072): the dough temperature to
-- aim for and what mixing adds, in tenths of a degree Celsius. A recipe may aim elsewhere.
ALTER TABLE company
    ADD COLUMN dough_target_tenths_c integer NOT NULL DEFAULT 250
        CHECK (dough_target_tenths_c BETWEEN 150 AND 350),
    ADD COLUMN mixing_friction_tenths_c integer NOT NULL DEFAULT 0
        CHECK (mixing_friction_tenths_c BETWEEN 0 AND 300);

ALTER TABLE recipe
    ADD COLUMN dough_target_tenths_c integer
        CHECK (dough_target_tenths_c BETWEEN 150 AND 350);
