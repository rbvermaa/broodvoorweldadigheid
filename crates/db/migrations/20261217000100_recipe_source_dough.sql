-- F20 (ADR 0061): the dough weight at which a recipe made by an import weighs what its
-- photos say, line by line. NULL: not imported, or the photos gave no weights.
ALTER TABLE recipe
    ADD COLUMN source_dough_g integer
        CHECK (source_dough_g BETWEEN 1 AND 1000000);
