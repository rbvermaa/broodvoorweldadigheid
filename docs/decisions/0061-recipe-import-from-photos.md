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

## Screens (slice 3)

| Choice | Why |
|---|---|
| `/staff/recipes/import` takes 1–6 photos of at most 10 MB each. The type comes from the first bytes (JPEG, PNG, WebP), not from what the browser says; anything else is refused with its file name. The file input offers `image/jpeg,image/png,image/webp`, so iOS hands over HEIC photos as JPEG | llama.cpp cannot read HEIC, and the photos are served back later with their stored type |
| The upload form posts with htmx (`hx-encoding="multipart/form-data"`), which sends the CSRF token as a header. `csrf.rs` reads a form token from urlencoded bodies only | Reading a token out of a multipart body would mean buffering or re-streaming up to 61 MB in the middleware |
| The server reads in a tokio task (`server::ai_reader`): claim, read, finish or fail. The page polls every 2 s. A task still pending or running after twice the timeout plus a minute shows as failed ("the server stopped while it was reading") | One reading at a time on a local model needs no queue, and `jobs` would have to depend on `ai`. A restart loses only the reading; the photos are stored before it starts |
| "Try again" makes a new task with the same photos; the failed one stays | Every call is kept for audit |
| The review re-runs `recipes::import::propose` on the stored output against today's ingredients. The model writes canonical decimals (`1.25`); `propose` reads the Dutch way, so the server turns the point into a comma. Lines without a usable percentage are left out and say so. After the baker's choices the main-dough flour is brought to exactly 100% again (`flour::to_hundred`) | Rust calculates; the baker can change a match without the flour drifting |
| Creating the draft is one transaction: recipe and draft v1, new ingredients (no allergens, so nothing is approved), the steps as free-text method, `ai::tasks::set_recipe`, and an audit `recipe`/`imported` that the logboek shows. `set_recipe` links a task once: a second create, also a concurrent one, opens the first recipe | Never a frozen version; a double click makes one recipe |
| The recipe page lists its imports on a "Source" card: date, who, model, and thumbnails that link to the originals at `/staff/recipes/import/{task}/photos/{n}` | It must always be visible where a recipe came from |
| The server image is built with `--features ai`; without `AI_BASE_URL` and `AI_MODEL` the import page says it is not set up and the list hides its link. `cargo build -p server` without the feature still builds (spec rule 6) | The deploy turns import on with two variables |
| Choosing a provider per import and the chat-app copy-and-paste mode come later. `ai_reader::Reader` is the one place that knows which model reads | They wait for the provider work in `ai` |
