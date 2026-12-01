# 0061 Recipe import from photos: ai crate and storage

Status: accepted, 2026-12-01.

F20, photos first. The baker uploads screenshots or phone photos of a recipe; a vision
model reads them into a draft that the baker checks. This ADR covers the `ai` crate and
the `ai_task` tables. Conversion to baker's percentages (`recipes::import`), the screens
and the model choice come in later slices.

| Choice | Why |
|---|---|
| Until the GPU box from the spec exists, the model runs on the owner's Mac through llama.cpp's `llama-server` | Nothing leaves the house, and the Mac (M4 Pro, 48 GB) runs a quantised vision model. Moving to the GPU box later only changes `AI_BASE_URL` |
| `ai::Client` calls the OpenAI-compatible `POST {AI_BASE_URL}/v1/chat/completions` with reqwest. `AI_BASE_URL` and `AI_MODEL` configure it, `AI_TIMEOUT_SECS` optionally (default 180 s). With neither set, `Config::from_env` gives `None`: import is "not set up". One without the other is an error | llama-server, mistral.rs and hosted APIs all speak this API, so the server can change without code changes (spec "AI features") |
| Images go as base64 `data:` URLs in `image_url` parts. The reply is asked for with `response_format` `json_schema` (strict), written by hand in the crate | No JSON-schema crate needed. llama-server turns the schema into a grammar, so the output is valid JSON in practice |
| The reply is parsed into serde structs and checked (`Output::check`). Invalid output is asked for once more, with the reason added to the conversation (and the rejected output itself when it is the model's own message, under 4 KB and not cut off); a second failure is `Error::InvalidOutput`, for a person to handle. Timeouts and error statuses are not retried. Every failure (`Failure`) carries the outputs rejected so far | Spec "AI features": retry once, then hand to a person. At temperature 0 the same request gives the same answer, so the retry must say what was wrong. A local model that times out once will time out again |
| `max_tokens` is 8192. A caller waits at most twice the timeout (two attempts) | Bounds a model that loops until its context is full |
| Plain `http` for a model on the LAN; for `https` the client trusts the system roots (`rustls-tls-native-roots`, as `payments`) | The Mac and the GPU box sit on the local network; a hosted API needs https |
| **The model only reads; Rust calculates.** The prompt (English, in `ai::recipe::RECIPE_PROMPT`) tells the model to copy every number as written and never to calculate, convert or scale. `RecipeExtract` holds amounts as decimal strings (`"500"`, `"1.5"`), units as written (g, kg, ml, l, %, pcs, el, tl, other) and a role hint | Baker's percentages and scaling are computed in Rust (spec F20). Strings keep the reading exact; `recipes::import` parses them into its own fixed-point types |
| `RecipeExtract` lives in `ai` as the wire format. `recipes` (layer 3) cannot depend on `ai` (layer 5); `recipes::import` has its own input struct and the server maps one to the other | The crate layers of the spec |
| Storage is `ai::tasks`, in the `ai` crate | Like `notify` and `production`, a layer-5 crate keeps its own tables. `ai` stays behind the server's `ai` feature (spec rule 6), so the server builds without it |
| `ai_task`: kind, status (pending, running, done, failed), the model asked for and the one that answered, prompt, the accepted output, every rejected output with its reason, error, staff user, recipe, created, started and finished times | Every prompt, output and model is kept for audit (spec "AI features") |
| **Original photos are always kept.** `ai_task_image` stores each upload exactly as received (bytes, filename, mime type, order): no resizing, no re-encoding. `ai::tasks` has no function that changes or deletes an image, and a trigger refuses to update an image or delete one while its task exists. A failed or abandoned import keeps its photos too | It must always be visible where a recipe came from |
| `ai_task.recipe_id` links an import to the recipe made from it (`set_recipe`, done tasks only), `ON DELETE SET NULL`. `for_recipe` lists a recipe's imports with their images, without the bytes | The recipe page can show its source photos. Deleting a recipe leaves the import and its photos |

The upload route (slice 3) checks the image type before calling the model: llama.cpp reads JPEG, PNG, WebP and GIF, not HEIC.

Privacy: imports hold recipes and staff ids, never customer data. The F12 export and
erase (ADR 0031) do not touch them.
