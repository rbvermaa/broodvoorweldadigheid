# 0066 Instagram post drafts for a Bread Drop

Status: accepted, 2026-12-06. Builds on ADR 0061 (ai crate, `ai_task`) and ADR 0065.

Owner, 2026-12-06: "can you also make an instagram post (fine to copy like the email) when a
drop is ready? Make it reviewable, and let me iterate over it if I am not happy. Instagram
post should be in Dutch", and "make the prompt configurable in the application, so we can
tweak it".

The model only drafts. A person reviews the text, copies it and posts it by hand, with
their own photo. The system never posts anything anywhere.

| Choice | Why |
|---|---|
| A card "Instagram post" on the bake day page in the back office, below "Newsletter mail", for every drop that sells online and is not cancelled or done. "Write a post" queues an `ai_task` of the new kind `instagram_post`; the card polls every 2 s until the draft is there. "Try again" queues another | Same place as the mail to copy; same task storage and background reading as recipe import |
| The provider is chosen like in recipe import: the one from Settings when it is set up, else the first that is; a select on the card offers the others | One rule for "which model" in the whole back office |
| The prompt is three texts the owner edits in Settings under "Instagram posts" (instructions, style description, example posts), each saving on its own (ADR 0056), plus a facts block that Rust always appends and nobody can edit away | The owner asked to tweak the prompt. The facts must stay true whatever the texts say |
| `company.instagram_instructions` and `company.instagram_style` are NULL for "the built-in default" (`catalog::company::DEFAULT_INSTAGRAM_*`); "Reset to default" stores NULL again, and saving an empty text does the same. Example posts are empty by default | A better default in a later release reaches everyone who did not change the text. The owner's real posts are entered in Settings, not in the repository: they name other people |
| Facts, built from the database by the server: bakery name, bake date, first pickup slot (day, times, place), order deadline, menu (name, description, weight, price; a pay-what-you-want product says so with its suggested price), the drop's charity (name and text) or "none", and that the order link is in the Instagram bio | These are what the public drop page shows. Nothing about customers, orders or subscribers is read |
| The default instructions tell the model to use only these facts and never to invent a bread, date, time, place, price or charity | Spec "AI features": the model drafts, Rust knows the facts |
| After a draft is read, Rust checks it and the card shows a warning when it contains a web address, a hashtag while the style says "no hashtags", a clock time, weekday, month or date that is not in the facts, or more than 2,200 characters. Earlier drafts keep their warnings. Warnings never block copying | Cheap checks for the mistakes that would embarrass: a wrong time or day. Best effort: "morgen", a misspelt day or "12 dec" is not caught, and a bare "18 uur" counts as a time only after a word such as "om" or "tot", so the person still reads the text |
| The checks compare the draft with the facts block it was written from and with the style as it was then; both are kept with the draft (`instagram_draft.facts`, `.no_hashtags`) | A draft is judged against what it was written from, also after the drop or the style changed |
| Each attempt differs: the prompt lists the last 3 drafts for the drop and asks for a clearly different one, and Rust picks one of five openings in turn. OpenAI-compatible providers (local, Gemini) also get `temperature` 0.9 through the new `Temperature` parameter of `ai::Client`; recipe import stays at 0 | The owner wants a different post each time. Claude rejects sampling parameters on current models, so the Claude client ignores the temperature and varies on the prompt alone |
| An optional one-line hint ("korter", "noem het goede doel eerst", at most 200 characters) is added to that attempt only and kept with the draft | Iterating without editing the Settings texts |
| Earlier drafts for the drop stay listed, newest first, each with its own Copy button | The owner can go back to one |
| The textarea is editable, and edits are not saved: Copy takes the text as it stands in the field | Simplest thing that works. The post lives on Instagram; the stored draft is the model's output, for audit |
| `instagram_draft (ai_task_id, bake_day_id, hint, facts, no_hashtags)` links a task to its drop; `ai::social` owns it | `ai_task` stays generic. Prompt, output and model are stored as for F20 |
| The answer is JSON `{"caption": "…"}` through the same schema path as recipe import; an empty caption is rejected, asked for once more, then the task fails | One request path for every provider, with the retry rule of ADR 0061 |
| No model set up: the card shows a caption built in Rust from the facts in the order of the style (what is baked, the charity, the practical line with "link in bio"), from `locales/nl/instagram.ftl`, and the composed prompt to copy into a chat app. An answer from a chat app is not pasted back | The owner always has something to copy. Pasting back would only store a text the owner already has |
| Hosted models (Claude, Gemini or another OpenAI-compatible host) may now also draft social posts from public shop facts. `CLAUDE.md` and the spec say so | The owner asked for this use. The prompt holds no customer data; a server test builds a drop with a paid order and checks the stored prompt for the customer's name, email, phone and order number |

## The Instagram voice differs from the shop glossary

The shop glossary (CLAUDE.md) says "je", "Bread Drop" and "bakdatum". The owner's Instagram
feed does not: it speaks to "jullie", says "bakdag", never "Bread Drop", uses no hashtags,
says "link in bio" instead of a link, and ends with at most one emoji. The default style
description and the template caption follow the feed. This is a deliberate exception for
Instagram text only; the shop, emails and labels keep the glossary.

Consequences:

- The owner's style texts go to whichever provider is chosen, also a hosted one. They are
  the owner's own public writing.
- A draft stays in `ai_task` after the drop is done. Deleting a bake day removes the link,
  not the task.
- The card has no browser test of its own: it is a plain form, a polling block like the
  recipe import's and the Copy button the newsletter card already uses. Server tests cover
  the states.
- While a draft is being written, another "Write a post" for the same drop is ignored;
  the check and the new task run in one transaction that holds the bake day's row.
- An emptied instructions or style field stays empty while the owner types; the built-in
  text shows again on the next visit. A text equal to the built-in one is stored as "the
  default".
