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
as `AmbiguousNumber`. A line without a number ("een snufje gist") can get amount 1; it is
flagged as `AmountNotMeasurable`, and so is a line with words such as "snufje", "naar smaak",
"pinch" or "to taste". `AI_HF_REPO` and `AI_MODEL` change the model without code changes.

Amended 2026-12-05: a vague amount ("an egg-sized piece", "een handvol", "a pinch",
"klontje") is flagged as `AmountNotMeasurable` also when the model left the amount empty,
next to the unit or number warning. When the line prints no number, an amount the model
read anyway is not turned into grams, so no percentage is proposed and the baker fills it
in.

## Providers

Owner, 2026-12-01: an import can also be read by Claude, Gemini or a hosted model. The
prompt, the schema, the retry-once rule, `Output::check`, "Rust calculates" and keeping the
original photos are the same for every provider.

| Choice | Why |
|---|---|
| `ai::Provider` has four variants, named by `domain::AiProvider`: `Local` (`AI_*`) and `Local2` (`AI2_*`) are OpenAI-compatible endpoints, `Claude` and `Gemini` the external services. `Providers::from_env` reads them all; `configured()` lists the ones that are set up, for the import page's "Read with" choice | Two OpenAI-compatible endpoints let the Mac and a hosted model (for example Hetzner, `AI2_LABEL=Hetzner`, model GLM 5.3 Flash, the one of theirs that reads images; EU-hosted, zero data retention) both be set up |
| **Claude and Gemini are optional external services, used only to read recipe photos, never with customer data. The local model stays the default.** A provider counts as set up only when its key (or, for an OpenAI-compatible endpoint, its URL and model) is set | The owner decided this; spec "External integrations" and CLAUDE.md say the same |
| Keys come only from the environment (`ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `AI_API_KEY`, `AI2_API_KEY`), fed from the optional `deploy/secrets/ai.env`. `ai::ApiKey` has no `Display`, a redacted `Debug`, goes out as a sensitive header, and is replaced by `[redacted]` in every server answer before it reaches an error or `ai_task`. A test stores a failure from servers that echo the key and checks the row | A key must never reach the database, a log line or an error message |
| Claude uses the native Messages API over reqwest (no Rust SDK): `anthropic-version: 2026-10-21`, images as base64 `image` blocks before the text, `output_config.format` `json_schema` with the same schema, `output_config.effort: medium`, `max_tokens` 16000, model `claude-opus-5-5` (`CLAUDE_MODEL`). No `temperature`, `top_p` or `thinking` (400 on this version and model); thinking stays at its default | Structured outputs make the JSON follow the schema; the schema already has `additionalProperties: false` everywhere and no length or number limits |
| Claude's `stop_reason` is checked before `content`: `refusal` is `Error::Refused` (with its category) and `max_tokens` is `Error::CutOff`, neither retried nor parsed. The response is kept as the last rejected output, so `ai_task` has it | A refusal or a cut-off answer is not a bad answer; asking again gives the same result |
| Server-side fallbacks are on: beta `server-side-fallback-2026-07-01` with `fallbacks: "default"`. The model that answered is kept, so a fallback shows as `claude:claude-opus-5` | A refused photo gets a second reader without code on our side |
| Gemini uses Google's OpenAI-compatible endpoint (`https://generativelanguage.googleapis.com/v1beta/openai/`, Bearer key) with the same client as the local model: images as data URLs and `response_format` `json_schema`, both in Google's docs. Model `gemini-4-hydrogen` (`GEMINI_MODEL`) | One client for every OpenAI-compatible server |
| An OpenAI-compatible server that answers 400 about `response_format` gets `json_object`, then no `response_format` with the schema written into the system prompt. The format that worked is remembered per endpoint while the process runs. `Output::check` applies either way | Hosted servers such as Hetzner's may not take `json_schema` |
| `ai_task.model` and `answered_model` carry the provider: `local:qwen2.5-vl-7b`, `claude:claude-opus-5-5`, `gemini:gemini-4-hydrogen` | Every import shows who read it |
| Settings has "Default model for recipe import" (`company.import_provider`, autosave, ADR 0056). The import page starts with it when it is set up, else with the first that is (`Providers::pick`) | The baker can still pick another per import |
| **Chat-app mode** needs no key: `recipe::chat_prompt()` is one text with the same rules and the schema, for the owner to paste into the Claude or Gemini app with the photos. `recipe::parse_pasted` takes the first JSON object (inside a ```` ```json ```` block when there is one), warns when there are more, refuses more than 200 KB, and runs `Output::check`; a refusal comes with a message to paste back into the chat. `tasks::finish_pasted` stores the whole paste with the model `claude-app (pasted)`, `gemini-app (pasted)` or `other (pasted)` | Uses the owner's Claude Pro or Gemini Pro subscription instead of API billing |

## Screens (slice 3)

| Choice | Why |
|---|---|
| `/staff/recipes/import` takes 1–6 photos of at most 10 MB each. The type comes from the first bytes (JPEG, PNG, WebP), not from what the browser says; anything else is refused with its file name. The file input offers `image/jpeg,image/png,image/webp`, so iOS hands over HEIC photos as JPEG | llama.cpp cannot read HEIC, and the photos are served back later with their stored type |
| The upload form posts with htmx (`hx-encoding="multipart/form-data"`), which sends the CSRF token as a header. `csrf.rs` reads a form token from urlencoded bodies only | Reading a token out of a multipart body would mean buffering or re-streaming up to 61 MB in the middleware |
| The server reads in a tokio task (`server::ai_reader`): claim, read, finish or fail. The page polls every 2 s. A task still pending or running after twice the slowest provider's timeout plus a minute shows as failed ("the server stopped while it was reading") | One reading at a time on a local model needs no queue, and `jobs` would have to depend on `ai`. A restart loses only the reading; the photos are stored before it starts |
| "Try again" makes a new task with the same photos; the failed one stays | Every call is kept for audit |
| The review re-runs `recipes::import::propose` on the stored output against today's ingredients. The model writes canonical decimals (`1.25`); `propose` reads the Dutch way, so the server turns the point into a comma. Lines without a usable percentage are left out and say so. After the baker's choices the main-dough flour is brought to exactly 100% again (`flour::to_hundred`) | Rust calculates; the baker can change a match without the flour drifting |
| Creating the draft is one transaction: recipe and draft v1, new ingredients (no allergens, so nothing is approved), the steps as free-text method, `ai::tasks::set_recipe`, and an audit `recipe`/`imported` that the logboek shows. `set_recipe` links a task once: a second create opens the first recipe, also one that waited on the first one's recipe name | Never a frozen version; a double click makes one recipe |
| The recipe page lists its imports on a "Source" card: date, who, model, and thumbnails that link to the originals at `/staff/recipes/import/{task}/photos/{n}` | It must always be visible where a recipe came from |
| The server image is built with `--features ai`. `cargo build -p server` without the feature still builds, and the import routes are then absent (spec rule 6) | The deploy turns models on with environment variables only |
| The upload has "Read with": the models set up on the server (`Providers::configured`), then "Claude app" and "Gemini app" (copy and paste). It starts on the Settings default when that is set up, else the first model, else the Claude app. Without any model the page says so and still offers the chat apps and an empty recipe. Settings marks the models that are not set up | Chat-app mode needs no key, so import always works |
| A chat-app task is stored with its photos as usual and its model set to `claude-app (pasted)` or `gemini-app (pasted)`; it waits without polling and never counts as lost. The page shows the prompt (`recipe::chat_prompt`) with "Copy prompt" (`design/app.js`, `data-copy`), a link to open the app, and a box for the answer. `parse_pasted` checks it; a refusal shows its reason from Fluent and, in a separate box with its own copy button, the English `PasteError::fix` message to paste back into the chat. An accepted answer is stored whole with `tasks::finish_pasted`, and the review reads it again with `parse_pasted` | The same check as a model's answer; the raw paste stays for audit |
| (Superseded by "Sections": a starter heading is its own recipe.) When the baker's choices change which lines are flour, every line is worked out again from its grams; without grams the proposed percentages stay and only the flour is rescaled | The saved draft keeps the flour at 100% and the other lines true to the grams |
| "Try again" asks again who reads, so a failed model reading can move to a chat app | A model that is down should not block an import |
| A chat-app task that still waits has "Read with this instead": `tasks::switch_model` gives the same task another model or chat app, only while it is pending with the model it had, and the wait starts again. Its photos stay where they are; no new task. A refused upload keeps the "Read with" choice | The owner may find the chat app busy or the photo too hard for it; the photos should not be stored twice |
| The review lists the lines as a table, like the recipe editor: what was read, the ingredient, its role, the hydration of a new starter, grams and %, and a warning icon, with the warnings in a row of their own under the line (no tooltip, it must work on a phone). The role and hydration fields show only for a new ingredient (`design/app.js`); a chosen one shows its role as text. On a phone and beside the photos below xl each line takes two rows, as in #93 | The owner found one box per line too long: a recipe took several screens. The fields keep their names, so the create route is unchanged |

## Pasting screenshots

Owner, 2026-12-01: on an iPhone a screenshot is quicker to copy than to save and pick.
The upload page has a paste box; each paste adds the next page.

| Choice | Why |
|---|---|
| `design/app.js` adds every pasted image to the form's file input (`new DataTransfer()`, then `input.files`), after the photos already there and in the order pasted, as `pasted-N.png` (or `.jpg`, `.webp`). The upload stays the same multipart form with the same limits, so the server is unchanged and stores the pages in that order | One upload path; the server stays the source of truth |
| The paste box is a `contenteditable` with `inputmode="none"`: iOS Safari offers Paste only on an editable element, and the keyboard stays away. The script cancels the paste, so nothing stays in the box. Cmd+V or Ctrl+V anywhere on the page outside another text field does the same | A plain text field may not offer Paste for an image |
| The script reads the first bytes like the server does: JPEG, PNG and WebP are added, anything else gets a message (a HEIC too, as the server would refuse it). The bytes are not changed | ADR 0061: originals are never altered |
| The list shows each page numbered with a thumbnail, its name and Remove; at most 6, with a message at the limit. The file picker adds to the list instead of replacing it. The CSP allows `blob:` images for the thumbnails | The owner pastes several pages one after the other and needs to see them in order |
| Without JavaScript, or without the `DataTransfer` constructor (Safari before 14.1), the box stays hidden and the page works as before | Progressive enhancement |

## Matching

Owner, 2026-12-01: "Rye Whole Flour" from a photo did not match "Rye Wholemeal Flour".
`recipes::import` (module `matching`) now also matches similar names. The baker reviews
every line, so a clearly marked guess beats a new ingredient.

| Choice | Why |
|---|---|
| Names become canonical tokens: `search_key`, split into words, synonyms to one token (whole/wholemeal/volkoren/integraal → `whole`, flour/bloem/meel → `flour`, rogge → `rye`, tarwe → `wheat`, zout → `salt`, gist → `yeast`, desem/levain/sourdough → `starter`, …). Dutch compounds such as "roggebloem" and "roggevolkorenmeel" are split after a known grain or "volkoren"; neighbours that together are one known word ("buck wheat", "whole-grain") are joined. Filler words (de, het, the, of, fine, fijn, fijne, biologisch, biologische, organic, bio, type, tipo) and type numbers ("T65", or a number after "type" or "tipo") are dropped; other numbers stay, so "7-granen" is not "5-granen". `wholegrain::is_wholegrain` adds `whole`, so "tarwemeel" is "whole wheat flour". The word lists live in `crates/recipes/src/import/matching.rs` only | Photos mix Dutch and English; "meel" is the whole grain in Dutch (#98) |
| Order: the same `search_key`, the same words in any order, the same tokens, one token set inside the other, then every token paired with at most one edit (insert, delete, replace or swap) in words of 5 letters or more, on either side. The first step with a hit decides; two hits are `AmbiguousMatch` | Exact names always win; "wheat flour" stays "Wheat flour" when "Whole wheat flour" exists |
| Every match after the first two steps carries `LineWarning::SimilarName` with the ingredient's name | The baker sees which guess was made |
| The grains (rye, wheat, spelt, emmer, einkorn, khorasan, barley, oat, buckwheat, rice, maize, millet, teff, durum, sorghum) must be the same and spelled exactly. A word that contains a grain ("ryeflour") or is one edit from one ("rey", "wheet") counts as an unknown grain and matches nothing similar | Rye must never become wheat. A short grain word cannot be corrected safely |
| "Inside the other" also needs the same `whole` token: "Rye flour" does not match "Rye wholemeal flour" | Sifted and wholegrain flour are different ingredients, and the wholegrain share (F14) depends on it |

## Sections

Owner, 2026-12-01: a cookbook page has a starter, a dough that uses it ("Freshly fed starter
(above)"), a cinnamon sugar, a schmear that uses the sugar, an ingredient for the tin and
timing. The import makes one draft recipe per part, linked the way compound recipes are
(#58, ADR 0046).

| Choice | Why |
|---|---|
| `RecipeExtract` adds `sections` (title, `kind_hint` starter/dough/filling/topping/other/note, the text under a note), and per line `pct` (the baker's % printed next to it) and `refers_to` (the title of the section the line uses); `yield_text` is a note. All are required in the strict schema; an answer without them still reads (serde defaults) | Old stored answers and pastes must keep working |
| A heading a line is under but missing from `sections` is a section too; `check()` no longer refuses it | Qwen3-VL-8B lists method headings as `sections` and leaves STARTER and DOUGH out, while it puts them on every line correctly. A retry gave the same answer |
| `recipes::import::propose_recipes` makes one `DraftProposal` per section with lines. Note sections, sections without ingredient lines and titles with a note word (extra, additional, timing, planning, equipment, benodigdheden, …) go into the main recipe's notes with the yield, never into lines | The 60 g butter for the tin is not part of any recipe |
| Kind: title words first, the end of a compound and the last word deciding ("desemdeeg" is a dough, "sourdough starter" a starter) (starter, levain, desem, poolish, biga, voordeeg → preferment; dough, deeg, hoofddeeg → dough; filling, vulling, schmear, cream, crème, curd → filling; topping, crumble, streusel, glaze, glazuur → topping; soaker, broeiing, weeking → soaker), then the hint, then dough with flour and filling without. The baker picks each kind on the review | The title is what was printed; the model's hint is a guess |
| The main recipe is the first dough, else the first section. Lines under no heading next to headings that are not a dough form the main recipe, named after the recipe | That is how a levain-then-dough list reads |
| Each section's percentages have their own base: its flour (exactly 100%, #81), else the flour in its starter and sub-recipe lines (ADR 0053; a section is proposed after the sections it uses), else the line printed as 100%, else shares of the weight. Grams win over printed percentages as before | Scaling follows the proportions, so any consistent base keeps the grams; the printed 100% line matches the book |
| A line with `refers_to`, or named exactly like a section, or saying "above"/"hierboven" and naming one, becomes a sub-recipe line at the grams read. One that names no section (also an "above" that fits none), the main recipe, itself, or would make a loop warns (`UnresolvedReference`) and stays an ingredient line. `InStarterSection` is gone | Rust decides the links; the model only reads |
| A section other than the main one that no line uses gets a line in the main recipe at its whole weight, and an "Add to the main recipe" checkbox, ticked unless it is a dough, or a starter while the main recipe has a starter line of its own. Unticked, the recipe is still made, on its own | **Products link one recipe (`product.recipe_id`); costing (ADR 0045), needs (F15) and the allergen roll-up (ADR 0046) all walk that recipe's sub-recipes, and fillings and toppings show as compound ingredients.** So a filling must be inside the dough recipe to be costed and labelled with the bun |
| A section without a weight on every line has no whole weight, so it cannot be added: its checkbox starts unticked with a warning, and a create with it ticked is refused on the checkbox. Sub-recipes nested deeper than `MAX_NESTING` (3), counting only the links the review keeps, are flagged on the section and refused before saving. A new ingredient whose name is taken is refused on the section of its first line | The draft must match what the baker ticked; a ticked part left out without a word is a surprise. Catching nesting on the review saves a failed create |
| Create makes every section's recipe and draft v1 in one transaction, a used section before its users, with one audit entry each. `ai_task.recipe_id` is the main recipe; the others go into the new `ai_task_recipe`, so the Source card shows on each. Nothing is frozen; a second post opens the main recipe | Same rules as one recipe |

Test on 2026-12-01 with Qwen3-VL-8B (Q4_K_M) through `read_recipe`:

| Image | What came back |
|---|---|
| Owner's photo of the book page (two columns, curved, angled) | `sections` held the intro, method and timing headings, all `other`; STARTER and DOUGH only on the lines. The 14 starter and dough lines were right in name and %, and "Freshly fed starter (above)" had `refers_to: "STARTER"`. Every weight came back ten times too big ("50g" → `500`, "153g" → `1530`); the percentages still come out right because all are off the same way. Cinnamon sugar, schmear and the tin butter were left out. 45 s |
| `crates/ai/testdata/sections.typ`, a synthetic page like it | All 20 lines right, both references right, all hints `other`; the EXTRA butter came back as a line, which the note title keeps out. 49 s |

The local model does not read a dense two-column photo well enough for sections. The
chat-app mode (Claude or Gemini) is the fallback for such pages.

## Preferment as a starter ingredient

Owner, 2026-12-06: a recipe often lists its levain as a part of its own. In the bakery that
is one starter ingredient (role starter, with a hydration), not a sub-recipe. The import
proposes it that way and names the right type: liquid levain (about 100%), stiff levain
(about 50%), or a rye, wheat or spelt starter. `recipes::import::starter` works it out;
the model still only reads.

| Choice | Why |
|---|---|
| A section of kind preferment, other than the main recipe, whose lines are only flour, water and starters it is fed with is a sourdough preferment (`SectionProposal::starter`). Anything else in it (yeast, salt, milk, a line that uses another section) and it stays a recipe as before. Its flour and water must all have grams, or else all a percentage that was read | A levain is flour, water and a bit of starter. A yeasted poolish would lose its yeast as a starter ingredient |
| Hydration is the section's water ÷ its flour, in grams (else the printed percentages), rounded half up to 0.1% (ADR 0053). Above 500% it is not a starter | Rust calculates; a starter stores its hydration in that step |
| **The starter the section is fed with counts for neither hydration nor grain.** Its weight still counts in the section's whole weight | Its own hydration and grain are rarely printed, it is a small share, and fed the same way it ends up at the section's ratio. The baker sees the number and can change it; the review says the fed starter is not counted |
| The grain is the canonical grain token (ADR "Matching") with the most flour by weight, the first listed on a tie; flour without a grain word is wheat, or the grain of the ingredient it matched. Wholegrain when more than half of the flour by weight is (`wholegrain`, the `whole` token). Two grains in one name, or a word that only looks like a grain, is "not clear" | The starter table has no grain column: the grain lives in the name |
| An existing starter is chosen when it has the same grain and wholegrain flag in its name and its hydration is within 5 percentage points (`HYDRATION_TOLERANCE`, inclusive); the closest wins, the first on a tie. A starter name without a grain word is plain wheat. **Never across grains**, and a grain that is not clear fits nothing | The owner's 50% whole wheat stiff starter should be found for a 52% one, and a rye starter never for wheat |
| Otherwise a new starter is proposed, named in English (`starter_name`, the back-office language): plain wheat is "Liquid levain" (90–110%), "Stiff levain" (40–60%) or "Levain 75%"; another grain or wholegrain is "Rye starter", "Whole wheat stiff starter", "Wholemeal rye starter" or "Spelt starter 80%" (wholegrain in words `wholegrain::is_wholegrain` knows, so the flour still counts in the wholegrain share). When that name is taken, the hydration is added. The baker can change the name and the hydration on the review | The owner's words. Ingredient names are data, not interface text |
| The lines that use the section stay as proposed (`Match::Section`); `StarterProposal::line` gives the same line as a starter ingredient, with the same grams and percentage. The section keeps its own lines and place in the proposal, so the form's line numbers do not depend on the choice | The dough's flour stays exactly 100% and its grams as read whichever way the baker chooses |
| The review shows "Use this part as": "Starter ingredient" or "Own recipe", with the grain and hydration worked out. Starter ingredient is the default, except for a section titled poolish or biga. As a starter ingredient the section makes no recipe; an unused section is added to the main recipe at its whole weight only when "Add to the main recipe" is ticked, as before. The warnings of the section's own lines that matter for the calculation (an ambiguous number, a weight that could not be read) show with the starter's fields. `design/app.js` shows and sends only the fields of the choice made; the other choice keeps what was proposed. A starter ingredient is not a level of nesting. The name of a new starter cannot be the name of another new ingredient of the import, unless that is a starter with the same hydration planned before it | A person confirms. Today's behaviour is one choice away |
| A starter line that names no section, has no hydration and no ingredient yet, next to the one sourdough preferment no line uses, takes that section's starter and says so (`StarterFromSection`), unless the line names another grain | "200 g ripe starter" under a printed levain most likely is that levain |
| A starter line's own name counts too: grain words, "stiff"/"firm"/"vaste"/"stijve"/"madre" (50%), "liquid"/"vloeibare" (100%) and a percentage in the name ("levain 100%"). A similar name is not enough when the hydration differs by more than the tolerance. Then, and when no name matched, a line whose name says a type gets the existing starter of that grain and hydration (`SimilarName`), or without any hydration the only starter of that grain. A new starter gets the hydration from its name, always with a warning (`StarterHydrationAssumed`): a percentage in a name may be something else. Without any hint the hydration stays empty with the warning it always had | No silent guesses |

Unchanged: nothing is frozen, new ingredients start without allergens, so labels stay
blocked until someone approves them, and stored answers and pastes read as before.

## Naming a new ingredient

Owner, 2026-12-06: the name read from a photo is often not the name the bakery uses, so a
new ingredient's name can be changed on its line of the review.

| Choice | Why |
|---|---|
| Every line with an ingredient choice has a name field (`new-name-{i}`) under the choice, filled with the proposed name. It shows only while "New ingredient" is chosen (`design/app.js`, like the role and hydration); the option itself no longer repeats the name. The "Read" column keeps the text from the photo | One place for the name, and the baker still sees what the photo said |
| The field is always sent. Without JavaScript a line switched to "New ingredient" keeps its field hidden and gets the proposed name; a form posted without the field also gets the proposed name | The same as before the field existed |
| The name is trimmed and checked on its line: not empty, at most 80 characters (`MAX_NEW_NAME`), and not the name of an existing ingredient (compared with `i18n::search_key`, as for a new starter; the message says to choose it from the list). A name taken between the check and the save is still refused on the section, as before | Errors sit where the baker fixes them |
| The same new name on several lines, or on a line and a new starter that stands for a section, is one new ingredient, used on each of them, when role and hydration are the same. With another role or hydration the later line is refused (`import-error-name-twice`). Before, the first line's role won without a word | Renaming two flours to one name is a normal thing to do; two roles under one name is a mistake |

## The weights of the photo

Owner, 2026-12-06: an import is saved as baker's percentages, so the grams of the photo
were gone after the review and a draft opened at 700 g. To check a draft against its photo
the review now adds up each part, and the recipe opens at the weight of the photo.

| Choice | Why |
|---|---|
| Every line of the review shows its grams as read (after unit conversion, whole grams) next to its percentage, also a line that is left out for having no percentage | The baker compares them with the photo |
| Each part shows "Total as read": the grams of its lines added up (`Proposal::total`, `recipes::import::totals`). Lines without grams are not in the sum, and the review says how many. A part without any grams (a photo in percentages) has no total. The line for a part with "Add to the main recipe" counts in the main total only while that box is ticked as the page was shown, and never as a line without grams; the total does not follow the box until the page is shown again. The total stands outside the lines, so a preferment proposed as a starter ingredient shows it too | Rust adds up; a sum the model made is never used |
| A dough weight the photo prints (`dough_weight_g`, kept as `DraftProposal::printed_grams_x1000`) is only compared with the main recipe's total. When they are more than 2 g and more than 1% of the printed weight apart (`weight_differs`), the part warns with both numbers. A printed weight that fits the lines without the parts the baker may leave out ("Add to the main recipe") does not warn | The lines stay the truth. 2 g covers rounding on a small recipe, 1% a pinch of salt without a weight on a large one. A photo may print the dough without its filling |
| A created recipe keeps the dough weight at which its lines weigh what was read (`weight_as_read`): the grams of its draft's lines added up, in whole grams, rounded half up. A line that went in with a percentage only adds its share. No line with grams, or a weight outside 1 g to 1000 kg: nothing is kept. It is worked out from the draft as created, so a part left out of the main recipe is not in it, and each recipe of an import with several parts has its own | At that weight the recipe page shows the grams of the photo, line by line. Not exactly: a draft holds percentages in steps of 0.1%, and of 0.01% for a line that is not flour below 1% (ADR 0053, "Small lines", amended 2026-12-06). A line from 1% on can be off by 0.05% of the flour weight, a few grams in a batch of several kilos; a line below 1% by 0.005%, so 12 g of yeast on 5 kg of flour stays 12 g. A line under 0.01% is lifted to 0.01% |
| It is stored in `recipe.source_dough_g` (nullable, 1 to 1 000 000), read and written on its own (`recipes::recipes::source_dough`, `set_source_dough`), not as part of `Recipe` | One number per recipe covers an import that makes several recipes; `ai_task` links only the main recipe directly. Deleting the recipe deletes it |
| After "Create draft recipe" the main recipe opens with `gewicht=` at that weight. The recipe's Source card links "View at the photo's weight (N g)" to the same page | The first thing the baker sees matches the photo, and it can be found again later |
| `recipe.dough_g_per_piece` is not set by an import | The weight on a photo is a batch, not a piece |
