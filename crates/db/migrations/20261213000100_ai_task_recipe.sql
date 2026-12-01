-- F20 (ADR 0061): the other recipes an import made from the sections of its photos, such as
-- a starter or a filling. ai_task.recipe_id stays the main recipe. Deleting a recipe drops
-- its row here; the import and its photos stay.
CREATE TABLE ai_task_recipe (
    ai_task_id bigint NOT NULL REFERENCES ai_task (id) ON DELETE CASCADE,
    recipe_id bigint NOT NULL REFERENCES recipe (id) ON DELETE CASCADE,
    PRIMARY KEY (ai_task_id, recipe_id)
);

CREATE INDEX ai_task_recipe_recipe_idx ON ai_task_recipe (recipe_id);
