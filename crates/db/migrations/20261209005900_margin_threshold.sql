-- F16a (ADR 0059): the margin, in percent of the price excluding BTW, from which a
-- product counts as healthy.

ALTER TABLE company
    ADD COLUMN margin_threshold_pct smallint NOT NULL DEFAULT 40
        CHECK (margin_threshold_pct BETWEEN 0 AND 100);
