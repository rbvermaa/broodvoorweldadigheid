-- F20 (ADR 0061): who reads recipe photos unless the baker picks another for an import.
-- The names are domain::AiProvider slugs.

ALTER TABLE company
    ADD COLUMN import_provider text NOT NULL DEFAULT 'local'
        CHECK (import_provider IN ('local', 'local2', 'claude', 'gemini'));
