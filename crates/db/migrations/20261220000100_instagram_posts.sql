-- Instagram post drafts for a Bread Drop (ADR 0066). The owner's prompt texts live on the
-- company row; NULL means the built-in default. A draft is an ai_task of its own kind,
-- linked to its bake day. Public shop facts only, never customer data.
ALTER TABLE company
    ADD COLUMN instagram_instructions text
        CHECK (instagram_instructions <> '' AND length(instagram_instructions) <= 4000),
    ADD COLUMN instagram_style text
        CHECK (instagram_style <> '' AND length(instagram_style) <= 4000),
    ADD COLUMN instagram_examples text NOT NULL DEFAULT ''
        CHECK (length(instagram_examples) <= 8000);

ALTER TABLE ai_task DROP CONSTRAINT ai_task_kind_check;
ALTER TABLE ai_task
    ADD CONSTRAINT ai_task_kind_check CHECK (kind IN ('recipe_import', 'instagram_post'));

CREATE TABLE instagram_draft (
    ai_task_id bigint PRIMARY KEY REFERENCES ai_task (id) ON DELETE CASCADE,
    bake_day_id bigint NOT NULL REFERENCES bake_day (id) ON DELETE CASCADE,
    -- The owner's wish for this attempt, such as "korter".
    hint text NOT NULL DEFAULT '' CHECK (length(hint) <= 200),
    -- What the draft was written from, for the checks on it: the facts as the prompt
    -- carried them, and whether the style then asked for no hashtags.
    facts text NOT NULL,
    no_hashtags boolean NOT NULL
);

CREATE INDEX instagram_draft_bake_day_idx ON instagram_draft (bake_day_id, ai_task_id DESC);
