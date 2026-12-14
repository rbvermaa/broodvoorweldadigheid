ALTER TABLE product_photo
    ADD COLUMN revision bigserial UNIQUE,
    ADD COLUMN source bytea CHECK (octet_length(source) BETWEEN 1 AND 8388608),
    ADD COLUMN crop_x integer NOT NULL DEFAULT 0 CHECK (crop_x BETWEEN 0 AND 9999),
    ADD COLUMN crop_y integer NOT NULL DEFAULT 0 CHECK (crop_y BETWEEN 0 AND 9999),
    ADD COLUMN crop_width integer NOT NULL DEFAULT 10000 CHECK (crop_width BETWEEN 1 AND 10000),
    ADD COLUMN crop_height integer NOT NULL DEFAULT 10000 CHECK (crop_height BETWEEN 1 AND 10000),
    ADD CONSTRAINT product_photo_crop_bounds CHECK (
        crop_x + crop_width <= 10000 AND crop_y + crop_height <= 10000
    ),
    ADD CONSTRAINT product_photo_crop_source CHECK (
        (source IS NULL) = (crop_width = 10000 AND crop_height = 10000)
    );

CREATE FUNCTION reset_legacy_photo_crop() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW.revision := nextval(pg_get_serial_sequence('product_photo', 'revision'));
    NEW.source := NULL;
    NEW.crop_x := 0;
    NEW.crop_y := 0;
    NEW.crop_width := 10000;
    NEW.crop_height := 10000;
    RETURN NEW;
END;
$$;

CREATE TRIGGER legacy_photo_upload BEFORE UPDATE OF large, small ON product_photo
FOR EACH ROW WHEN (OLD.revision = NEW.revision)
EXECUTE FUNCTION reset_legacy_photo_crop();
