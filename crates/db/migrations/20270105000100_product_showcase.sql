ALTER TABLE product
    ADD COLUMN taste_nl text NOT NULL DEFAULT '' CHECK (char_length(taste_nl) <= 120),
    ADD COLUMN texture_nl text NOT NULL DEFAULT '' CHECK (char_length(texture_nl) <= 120);

CREATE TABLE product_photo (
    product_id bigint NOT NULL REFERENCES product (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('loaf', 'crumb')),
    small bytea NOT NULL CHECK (octet_length(small) BETWEEN 1 AND 2097152),
    large bytea NOT NULL CHECK (octet_length(large) BETWEEN 1 AND 8388608),
    PRIMARY KEY (product_id, kind)
);
