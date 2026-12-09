-- The customer's note to the baker (ADR 0012). Personal data: an erase and the blanking
-- of unpaid orders clear it (ADR 0031).
ALTER TABLE "order" ADD COLUMN note text
    CHECK (note IS NULL OR (btrim(note) <> '' AND char_length(note) <= 300));

ALTER TABLE product ADD COLUMN sliceable boolean NOT NULL DEFAULT false;

ALTER TABLE order_line ADD COLUMN sliced boolean NOT NULL DEFAULT false;
