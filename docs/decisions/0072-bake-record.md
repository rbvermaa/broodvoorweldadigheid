# 0072 The bake record of a batch

Status: proposed, 2026-12-09

A baker's review (F14a): the app forgot how a bake went. `batch.notes` existed but no page
wrote it, and dough temperature, bulk time, the oven and the result had no home. Sourdough
moves with dough and room temperature and with the flour, so what was learned on one bake
day has to be in front of the baker on the next.

| Choice | Why |
|---|---|
| A "Bake record" card on the batch page with eight optional fields: dough temperature after mixing, water temperature, room temperature, bulk time, oven (short text), result, "Next time" and notes (`batch.notes`). Nothing more: no photos, no fold timers, no baked weight | Few fields, large targets, a phone with doughy hands. Temperatures and bulk time open the numeric keyboard (`inputmode`); temperatures take a comma or a dot |
| New nullable columns on `batch` (`dough_temp_tenths_c`, `water_temp_tenths_c`, `room_temp_tenths_c`, `bulk_minutes`, `bake_result`; `oven_note` and `next_time` empty by default), not a `batch_record` table | One row per batch either way; columns need no join, no insert-or-update and no new lock |
| Temperatures in tenths of a degree, −5.0 to 60.0 °C, by the store and by the table. A dough above 40 °C is kept with "is that right?" under the field | 40 °C dough is almost certainly a typo, but refusing it would lose what the baker typed |
| Bulk time as hours and minutes (two whole-number fields in one autosave form), up to 72 hours. Not start and end clock times | One number the baker already says out loud ("4 hours 30"). Clock times need two entries, a remembered start and a date when bulk runs past midnight, and the duration is what compares between bakes |
| Result: good, okay or poor, a select. Not a 1–5 score | Three plain words are quick to choose and read the same to every baker; five steps invite hair-splitting, and "Next time" carries the detail |
| Room temperature is stored on the batch. The field shows the kitchen temperature of the day's latest journal note (ADR 0057) as a hint, and is not filled in from it | Bulk may run hours after the note, so they can differ. A value that only looks saved would mislead on a page that saves as you go |
| Every field saves on its own (`…/batches/{batch}/veld/{field}`, ADR 0056) through `production::record::save`, which locks the batch row, writes only that column and audits the change (`entity = 'batch'`, action `record`, field and value before and after). The same value again writes nothing | The record never writes `batch_line` or `batch_output`, so it cannot change the formula, the pieces or the actuals; the triggers of ADR 0042 leave the new columns alone |
| The record stays editable at every status (also mixed and baked) and on a finished or cancelled day. It never locks | It is written during and after the bake, and "Next time" is often only clear days later. The audit log keeps every change |
| Production permission, as every batch screen. No role sees a batch without being able to change it: counter staff get 403, so there is no read-only view to build | ADR 0042 |
| **Last time**, near the top of the batch page: the latest earlier batch of the same recipe (any version; earlier by code, so bake date then number) whose record has anything in it, with its code, date, dough temperature, bulk time, result, "Next time" and a link. Absent when there is none | This is the point of the record |
| The recipe page shows the latest "Next time" note of any batch of the recipe in its aside, with a link to the batch | The recipe page is where the next bake is planned |
| The journal (ADR 0058) gets a line "Batch 261205-2 (Desembrood): turned out good; next time: …" when a record gets a result or a "Next time" note: one line per batch per day, at the last such change, with that day's last values, from the audit log | "Next time" saves while typing; one line a day keeps the journal readable. Temperatures and cleared values make no line |
| No customer data: the privacy erase (ADR 0031) is not affected | Only staff write it; the audit actor is a staff id, as for adjustments |

**Water temperature** (added 2026-12-09). A baker's review: the record says how warm the
dough came out, but not what water to use to get it right.

| Choice | Why |
|---|---|
| A "Water temperature" card under the bake record: water = target × 3 − (room + flour + friction), × 4 and + preferment when the dough has a preferment line or a starter ingredient. "Use water at 37 °C", rounded half up to whole degrees, with the sum under it ("3 × 25 − (20 + 18 + 0) = 37") | The usual bakers' rule (Hamelman): the factor counts the temperatures that meet in the dough, water included, so with everything at the target the water is at the target too. The sum shows where the number comes from. `domain::dough_temp` computes in tenths of a degree, no floats |
| Below 2 °C: "use ice water, or cool the flour". Above 45 °C: the water would harm the starter, so the target is out of reach this way. Neither offers "Use this" | Tap water does not go colder, and hotter water is no answer |
| Opens with the target from the recipe, else the bakery's (Settings, default 25 °C); the room from the record, else the journal's kitchen temperature (ADR 0057); flour and preferment empty, meaning "same as the room"; the friction from Settings (default 0, for mixing by hand) | Filled in from what is known, so most days only a glance is needed. Unlike the record's room field (above), nothing here looks saved: the card says nothing is stored |
| A GET form on the batch page; htmx swaps only the answer while typing. Nothing is stored | Works without JavaScript, needs no route, no CSRF and no migration of the record |
| "Use this" posts the whole degrees to the record's water field route (ADR 0056), so it saves and audits like typing it | One small form, no new route |
| `company.dough_target_tenths_c` (15.0 to 35.0 °C, default 25.0) and `company.mixing_friction_tenths_c` (0 to 30.0, default 0) on the settings page; `recipe.dough_target_tenths_c`, optional, on the recipe page (not for a preferment), wins when set | As the dough loss (ADR 0071): one number for the bakery, a recipe may differ. Friction belongs to the mixer, not the recipe |
| Friction is subtracted with the temperatures but does not count in the factor, as in the books. The bakery finds its number from one machine mix: dough temperature × 3 (or 4) − (room + flour [+ preferment] + water) | A book's friction factor carries over, as long as it is in °C; measuring it once with the bakery's own mixer is better |
