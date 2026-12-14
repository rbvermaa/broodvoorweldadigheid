ALTER TABLE recipe
    ADD COLUMN bake_temp_c integer CHECK (bake_temp_c BETWEEN 1 AND 500),
    ADD COLUMN preheat_temp_c integer CHECK (preheat_temp_c BETWEEN 1 AND 500);
