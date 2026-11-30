-- F26 (ADR 0058): the bake journal. Staff notes per day; never customer data.

CREATE TABLE journal_entry (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- A date in Europe/Amsterdam.
    day date NOT NULL,
    note text NOT NULL CHECK (char_length(note) <= 2000),
    -- Tenths of a degree Celsius.
    kitchen_temp_tenths_c integer CHECK (kitchen_temp_tenths_c BETWEEN 0 AND 500),
    humidity_pct integer CHECK (humidity_pct BETWEEN 0 AND 100),
    -- NULL once the staff user is deleted; the entry stays.
    staff_user_id bigint REFERENCES staff_user (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL,
    updated_at timestamptz,
    CONSTRAINT journal_entry_not_empty CHECK (
        note <> '' OR kitchen_temp_tenths_c IS NOT NULL OR humidity_pct IS NOT NULL
    )
);

CREATE INDEX journal_entry_day_idx ON journal_entry (day, created_at, id);
