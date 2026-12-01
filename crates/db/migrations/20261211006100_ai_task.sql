-- F20 (ADR 0061): every model call with its prompt, output and model, for audit. Staff data
-- only, never customer data.
CREATE TABLE ai_task (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('recipe_import')),
    status text NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'running', 'done', 'failed')),
    -- The model asked for, and the one the server says answered.
    model text NOT NULL CHECK (model <> ''),
    answered_model text,
    prompt text NOT NULL,
    -- The accepted output.
    raw_output text,
    -- Outputs rejected as invalid and why, oldest first.
    rejected_outputs text[] NOT NULL DEFAULT '{}',
    rejected_reasons text[] NOT NULL DEFAULT '{}',
    error text,
    -- NULL once the staff user is deleted; the task stays.
    staff_user_id bigint REFERENCES staff_user (id) ON DELETE SET NULL,
    -- The recipe made from this import; the import stays when the recipe is deleted.
    recipe_id bigint REFERENCES recipe (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL,
    started_at timestamptz,
    finished_at timestamptz,
    CHECK ((status IN ('done', 'failed')) = (finished_at IS NOT NULL)),
    CHECK (status <> 'done' OR raw_output IS NOT NULL),
    CHECK (status <> 'failed' OR error IS NOT NULL),
    CHECK (cardinality(rejected_outputs) = cardinality(rejected_reasons))
);

CREATE INDEX ai_task_recipe_idx ON ai_task (recipe_id) WHERE recipe_id IS NOT NULL;

-- The photos exactly as uploaded (ADR 0061): never resized, re-encoded, changed or deleted.
CREATE TABLE ai_task_image (
    ai_task_id bigint NOT NULL REFERENCES ai_task (id) ON DELETE CASCADE,
    sort_order integer NOT NULL CHECK (sort_order >= 0),
    filename text NOT NULL CHECK (char_length(filename) <= 255),
    mime text NOT NULL CHECK (mime <> '' AND char_length(mime) <= 100),
    bytes bytea NOT NULL CHECK (octet_length(bytes) > 0),
    PRIMARY KEY (ai_task_id, sort_order)
);

-- An image goes only together with its task.
CREATE FUNCTION ai_task_image_keep() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        RAISE EXCEPTION 'ai_task_image rows never change'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'ai_task_image_keep';
    END IF;
    IF EXISTS (SELECT 1 FROM ai_task WHERE id = OLD.ai_task_id) THEN
        RAISE EXCEPTION 'ai_task_image rows stay while their task exists'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'ai_task_image_keep';
    END IF;
    RETURN OLD;
END;
$$;

CREATE TRIGGER ai_task_image_keep BEFORE UPDATE OR DELETE ON ai_task_image
    FOR EACH ROW EXECUTE FUNCTION ai_task_image_keep();
