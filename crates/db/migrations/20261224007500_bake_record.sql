-- The bake record of a batch (F14a, ADR 0072): what the baker measured and learned. It
-- stays editable after mixing: the lock of ADR 0042 guards the formula, not the record.
-- Temperatures in tenths of a degree Celsius.
ALTER TABLE batch
    ADD COLUMN dough_temp_tenths_c integer CHECK (dough_temp_tenths_c BETWEEN -50 AND 600),
    ADD COLUMN water_temp_tenths_c integer CHECK (water_temp_tenths_c BETWEEN -50 AND 600),
    ADD COLUMN room_temp_tenths_c integer CHECK (room_temp_tenths_c BETWEEN -50 AND 600),
    ADD COLUMN bulk_minutes integer CHECK (bulk_minutes BETWEEN 0 AND 4320),
    ADD COLUMN oven_note text NOT NULL DEFAULT '' CHECK (char_length(oven_note) <= 200),
    ADD COLUMN bake_result text CHECK (bake_result IN ('good', 'okay', 'poor')),
    ADD COLUMN next_time text NOT NULL DEFAULT '' CHECK (char_length(next_time) <= 1000),
    ADD CONSTRAINT batch_notes_length CHECK (char_length(notes) <= 2000);
