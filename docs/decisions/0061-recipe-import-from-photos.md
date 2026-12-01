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

## Model

`make ai-server` runs llama.cpp's `llama-server` from the pinned nixpkgs (Metal on the Mac)
with **Qwen3-VL-8B-Instruct, Q4_K_M** (`Qwen/Qwen3-VL-8B-Instruct-GGUF`, about 6 GB with its
mmproj), alias `qwen3-vl-8b`, context 32768, one slot. It downloads into the Hugging Face
cache in `~/.cache/huggingface` on the first start. It binds to 127.0.0.1:8081: Docker
Desktop sends `host.docker.internal` to the Mac's loopback, so the stack reaches it without
opening it to the network (checked from a container). `make ai-check` sends a synthetic
recipe through `ai::recipe::extract` and prints the JSON. llama-server enforces the strict
`json_schema` (checked with an enum the true answer is not in).

Test on 2026-12-01, M4 Pro 48 GB, llama.cpp build 12359, with `RECIPE_PROMPT` and the
`RecipeExtract` schema. Three synthetic recipes from `crates/ai/testdata/`: a clean table
screenshot (6 ingredient lines), a list in grams with a levain section (11), and the same
list as a turned, blurred, unevenly lit photo (11). A line is correct when name, amount,
unit and role are right. Extra lines are method steps or headings put in `lines`. Memory is
what the process holds after one image with mmap off: weights, mmproj and the cache for
32768 tokens. The images come from
`typst compile --ignore-system-fonts --font-path "$FONTS_DIR" --ppi 144 <file>.typ` in the
dev shell; the photo renders `levain.typ` at `--ppi 60` first and passes that PNG to
`photo.typ` with `--input src=<png>` (and `--root /`).

| Model (Q4_K_M) | Correct lines (table, list, photo) | Extra lines | Numbers copied exactly | Seconds per image | Memory |
|---|---|---|---|---|---|
| Qwen2.5-VL-7B-Instruct | 5/6, 9/11, 8/11 | 0, 6, 6 | No: made up a dough weight (2600, 1300) from "2 broden van ca. 1,3 kg"; "een snufje" became 1 | 15, 30, 30 | 8.0 GB |
| **Qwen3-VL-8B-Instruct** | 6/6, 9/11, 8/11 | 0, 0, 0 | No: kept "1.000 g" as `1.000`; "een snufje" became 1 | 16, 23, 23 | 11 GB |
| Qwen3.5-9B (reasoning off) | 6/6, 10/11, 10/11 | 6, 6, 7 | No: kept "1.000 g" as `1.000` | 34, 44, 42 | 8.7 GB |
| Qwen3-VL-30B-A3B-Instruct | 5/6, 0/11, 0/11 | 7, 10, 10 | No: left every list amount empty and put the whole line in `name` | 18, 25, 25 | 22 GB |

Qwen3-VL-8B at Q8_0 read the same as Q4_K_M, with more extra lines, at 40–55 s per image.

Qwen3-VL-8B is the default: the only model that kept `lines` to the ingredients on every
image, the fastest on the lists, and it never calculated a number. Qwen3.5-9B misread one
or two lines fewer but put every method step into `lines` and took twice as long. The MoE
model fits in memory but did not follow the schema's intent. The memory difference does
not matter on 48 GB.

Two misreads are shared by most models, so Rust must catch them, not the model choice.
"1.000 g" (a thousands separator) comes back as `1.000`; `recipes::import` already flags it
as `AmbiguousNumber`. A line without a number ("een snufje gist") can get amount 1; nothing
flags that yet (docs/open-questions.md). `AI_HF_REPO` and `AI_MODEL` change the model
without code changes.
