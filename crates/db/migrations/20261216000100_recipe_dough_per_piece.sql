-- The dough weight of one piece (F14, ADR 0037): where a recipe version opens and what a
-- product made from the recipe starts with. NULL: not set.
ALTER TABLE recipe
    ADD COLUMN dough_g_per_piece integer
        CHECK (dough_g_per_piece BETWEEN 1 AND 1000000);
