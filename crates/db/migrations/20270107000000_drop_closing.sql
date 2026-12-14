CREATE TABLE drop_closing (
    bake_day_id bigint PRIMARY KEY REFERENCES bake_day (id),
    note text NOT NULL CHECK (char_length(note) <= 500)
);

CREATE TABLE drop_leftover (
    bake_day_id bigint NOT NULL REFERENCES drop_closing (bake_day_id),
    product_id bigint NOT NULL REFERENCES product (id),
    freezer integer NOT NULL CHECK (freezer >= 0),
    counter integer NOT NULL CHECK (counter >= 0),
    given integer NOT NULL CHECK (given >= 0),
    discarded integer NOT NULL CHECK (discarded >= 0),
    PRIMARY KEY (bake_day_id, product_id)
);
