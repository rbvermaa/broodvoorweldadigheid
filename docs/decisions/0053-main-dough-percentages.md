# 0053 Percentages relative to the main dough's flour

Status: accepted, 2026-11-26

Supersedes the percentage base in ADR 0037. Owner decision (F14): work like the baking
app on the phone. The flour lines directly in a recipe version together are 100%; every
other line is relative to them.

| Choice | Why |
|---|---|
| A version's own flour lines (role flour, not inside a starter or sub-recipe) are the base: together 100%. Every line, also a starter or a sub-recipe line, is a percentage of that flour. Sub-recipes follow the same rule for their own lines | The owner enters recipes this way: main dough 100%, then "Desem 20%". The old base, all flour including starters and sub-recipes, made the main flour 90% or 83.3% |
| No flour lines of its own (a dough made from a levain only, a starter mix): all its flour, from starters and sub-recipes, is the base, as in ADR 0037 | Something has to be 100%. That flour is what the baker would weigh |
| No flour at all (a filling, a topping): the percentages are shares of the weight; no 100% check | Nothing to compare with; the grams only depend on the proportions |
| Hydration stays all water ÷ all flour, starters and sub-recipes included. Prefermented flour stays starter and preferment flour ÷ all flour | Unchanged; those are about the whole dough |
| The footer shows "Bloem hoofddeeg" (grams, its %), "Totaal bloem incl. desem/voordeeg" (grams, % in the same units, for example 113,3%) when it differs, hydration and dough. The warning is on the base: main flour, or all flour without own flour lines, when it does not show as 100% | The base is what the baker types against |
| Percentages show with at most one decimal everywhere on screens and PDFs, rounded half up, without a trailing ",0" (`Pct::tenths`, `form::pct_text`). Inputs keep the stored thousandths | Owner: "een cijfer achter de komma is prima". Editing must not lose data |
| A starter change (role to or from starter, or its hydration) no longer rebases a draft that has flour lines of its own: its base did not move. A draft without own flour lines still keeps its grams and total flour (`Formula::rebased`) | Rebasing would rescale every line of a draft whose base is unchanged. A flour line that becomes a starter is like any other role change and keeps the numbers the baker typed |

**Rounding.** Scaling is unchanged: a weight splits over the lines in proportion to their
percentages (ADR 0037). Multiplying all of a version's lines by one factor leaves its
grams the same, so the base only changes what the numbers mean, not what goes in the bowl.

**Existing data.** Migration `20261208000400_main_dough_pct.sql`, in SQL like the earlier
data changes:

| Data | What happens |
|---|---|
| Frozen versions whose own flour is less than all their flour (a starter or sub-recipe with flour) | Every line × total flour ÷ main flour, half up to 0.001%. The grams at any weight stay within the rounding bound (property test: less than weight · (n + 1) / (2 · S′) plus 2 · (depth + 1) grams per leaf, n lines summing to S′ thousandths; within 1 g in the db test). The main flour becomes the old total flour, so a consistent version shows 100% |
| Batches of those versions | Base and actual percentages × the same factor, so the base still equals the version's lines and the batch grams stay the same; dough weight per batch is stored separately and does not change |
| Frozen versions without own flour, with all their flour in own lines, or without flour | Untouched |
| A version where a line would go above 1000% | Untouched; it shows the main-flour warning |
| Drafts whose all flour shows as 100% but whose own flour does not (copied by "Nieuwe versie" or promoted from an old-way version) | Rescaled like a frozen version: they hold old-way numbers |
| Other drafts, like the owner's Landbrood (own flours 100% plus a starter) | Untouched: typed the new way. Their grams at a dough weight do not change either; only the footer reads differently |

The migration switches off the frozen-version, mixed-batch and allergen-approval
triggers for its two updates only. Rounding to 0.001% can make two equal weights unequal
and so reorder an ingredient list. The migration works out each list's order before and
after, the way `recipes::rollup` does, with exact weights: a product whose recipe's list
changes order loses its allergen approval (reason "recipe"), a batch whose own approved
list changes loses that approval. Every other approval stays: its list is the same.
Weights are summed exactly and rounded to 38 decimals only to compare. Known gap: the
database lowercases only ASCII, so two label names that differ only in the case of a
non-ASCII letter count as two entries there; a missed reorder still blocks labels,
because the label check compares the computed list with the approved one.

The SQL is not idempotent by itself (a second run would rescale again); like every
migration it runs once, recorded in `_sqlx_migrations`. A db test covers grams before and
after (an even and an uneven factor, a migrated preferment inside a migrated dough, a
batch line at 0%, a mixed batch), the 1000% cap, drafts of both kinds, the approval that
goes and the one that stays, the triggers being back on, and a second `migrate`.

Not rewritten: `audit_log` entries of earlier batch adjustments keep their percentages in
the old units. Nothing reads them back today.

**Flour always 100% (F14, amended 2026-11-30).** Owner: "The ingredients marked as flour
should always add up to 100%." The migration above multiplied a frozen version that was
typed the new way (80/15/5) by 1.1333, and the editor let any flour line take any value,
so "Bloem hoofddeeg 113,3%" could show. Only versions with own flour lines change; the
fallbacks without own flour stay as above. `recipes::flour` has the rules, pure and
property-tested; `recipes::edit_line` applies them under the graph lock and the `seen`
stamp, so a line change clears the allergen approval as before.

| Edit | What happens |
|---|---|
| A flour line set to p% | The other flour lines share 100% − p% in proportion to what they had, in thousandths with the largest-remainder rule, so the sum is exactly 100.000%. Each keeps at least 0.001% (a share that would round to 0 takes 0.001% from the largest). Other lines keep their percentages; the dough weight keeps its grams per percent |
| p% that leaves no room (100%, or more than 100% − 0.001% per other flour line) | Refused, with the highest p% allowed. A line at 0% is not a valid line, so "the others become 0" is not an option; removing a flour line is |
| The only flour line | Always 100%: another percentage is refused (change its grams to scale the dough). 100% is accepted, which repairs a single flour line that is off |
| Grams typed on a flour line | The flour shares follow the grams: the other flour lines keep their grams, so all flour weighs their grams plus the typed grams. Other lines keep their percentages, so their grams follow the new flour; the dough weight becomes the new line sum at that flour (`flour::dough_after`). Scaled back, the line is within (n + 1) times the grams of 0.001% plus 2 g of what was typed, for n flour lines (property test) |
| A flour line added at p% or g grams | Like setting it: the others shrink in proportion. The first flour line of a version is 100% |
| A flour line removed | The remaining flour lines grow in proportion back to 100% |
| "Vastzetten" | Refused while the own flour lines are not exactly 100.000%, or those of a draft sub-recipe that would freeze with it, (`recipes::freeze_checked`). Production still freezes through `freeze` when a batch uses a version, so an old version never blocks a bake day |
| An existing version off 100% | The footer warns whenever the sum is not exactly 100.000% (a thousandth off shows with three decimals) and offers "Bloem herverdelen naar 100%" (`recipes::rebalance_flour`): a draft's flour lines scale in proportion in place; a frozen version stays as it is and the next version is made with the rebalanced lines, its lead time, notes and method, as saving a frozen version does. Refused when the recipe already has a draft |

Not changed: `save_draft` and promoting a batch (F14b) store the lines they get; a draft
saved that way, or one whose ingredient became flour, shows the warning and the action.

Follow-ups from review (amended 2026-11-30):

| Change | What happens |
|---|---|
| Refusal of "Vastzetten" | Names the recipe or draft sub-recipe whose own flour is off, with its version and sum, and links to its edit page (`Error::FlourNotHundred` carries the version) |
| A frozen version whose recipe has a draft | Shows "Open het concept (versie N)", a link to the draft at the same scale, instead of "Bloem herverdelen naar 100%". A post to rebalance it is still refused |
| Gram and percentage inputs | As wide as seven characters, such as 100.000 or 99,999 (`--size-digits`, in em so it follows the input's font). On a phone the table scrolls inside its wrapper as before; the page does not |

**Swapping a line (F14, amended 2026-12-01).** Owner: switch the ingredient of a draft
line, such as "Rye Flour" to "Rye Wholemeal Flour", without removing and adding it.

| Choice | Why |
|---|---|
| On a draft each line's name has a pencil (`<details>`): it opens the same type-ahead as the add row, whose matches submit as `to`; Enter takes an exact name. `POST …/lines/{position}/swap` with the line's `part` and the `seen` stamp, through `recipes::edit_line` (`LineEdit::Swap`). A frozen version shows no pencil and refuses the post | The add row's picker and the line edit's stamp check already exist; works without JavaScript and on a phone |
| The line keeps its percentage. Flour to flour, or not flour to not flour, changes no percentage, so the grams stay | What the owner asked for, and the common case |
| A flour line swapped for something else gives its share back to the other flour lines, as removing it does; a line swapped for flour takes its share from them, as adding a flour line at its percentage does (the first flour line is 100%, too high a share is refused with the highest allowed). The dough weight keeps the grams per percent | The flour stays at exactly 100% (`flour::apply`, `Edit::Swap`, property-tested with the other edits) |
| No rebase when a starter comes or goes | Same as any role change of a line: the baker sees the percentages typed |
| A sub-recipe of the recipe itself, a loop or nesting deeper than three levels is refused (`Error::Nesting`), as for an added line. An ingredient may be in a recipe twice, so a swap to one already there is allowed | Same write and nesting check as every line change; the allergen triggers fire as for any line change |
| A swap is recorded in `audit_log` (`recipe` `line_swapped`, amended 2026-12-05): the version, the position, and the ingredient or sub-recipe before and after with its name then. It shows in the logboek (ADR 0058). Other line edits are not logged | The owner wants to see in the logboek when an ingredient was switched; the version's lines are the record for the rest |

**Rounding (F14, F20, amended 2026-12-01).** Owner: "Baker's percentages are usually whole
percentages, at best one decimal — always round them." Since 2026-12-06 a line that is not
flour keeps two decimals below 1%: see "Small lines" below, which replaces the 0.1% step
and the 0.1% minimum for those lines.

| Choice | Why |
|---|---|
| Storage stays in thousandths (`Pct`); what the editor and the import work out is a multiple of 0.1% | No migration, and older values keep their meaning |
| A typed percentage is rounded half up to 0.1%, not refused; more than three decimals is still refused as before. Anything above 0% is at least 0.1%, so 0.4 g of yeast in 1 kg of flour is 0.1% | Typing 24.75 is not a mistake worth an error; the field shows what was saved, so the rounding is visible |
| Grams typed on a line become a percentage half up to 0.1%; the grams then follow from that percentage at the dough weight | The owner reasons in percentages; the grams are the result |
| Every edit that moves the flour spreads it in steps of 0.1% with the largest-remainder rule, so the flour lines sum to exactly 100.0%, each at least 0.1%. A flour line can be at most 100% minus 0.1% per other flour line | Same rule as before at a coarser step (`flour::apply`, `to_hundred`, property-tested) |
| A recipe read from photos is rounded the same way (`flour::round_tenths`): flour to exactly 100.0%, every other line half up | The review page and the draft show what the baker would have written |
| Inputs show at most one decimal (`bakers_pct_value`); screens, PDFs and CSVs already did (`pct_text`). Stored values are not rewritten: a recipe such as the owner's Landbrood keeps its lines (line sum 205000) until a line of it is saved. A batch saves all its lines at once, so a batch line posted back as shown keeps its stored value (`kept_or_rounded`) | Nothing changes silently; an untouched recipe gives the same grams as before |
| Saving one line of an older version that touches the flour rounds all of its flour lines to 0.1% | Consequence of the flour rule above; the change is visible on the line the baker just saved |

Scaling back, grams typed on a flour line land within (n + 1) times the grams of 0.1% plus
2 g of what was typed, for n flour lines; an imported line within (n + 1) times the grams
of 0.1% of the flour plus 2 g (property tests).

Starter hydration (amended 2026-12-05): shown and typed in steps of 0.1% too, rounded half
up (`parse_hydration`, `bakers_pct_value`). Stored values stay in thousandths and are not
rewritten; a hydration posted back as shown keeps what is stored (`kept_or_rounded`), so
saving the role of a starter that a frozen version uses is not refused for a rounding. A
hydration read from photos is compared as read.

**Small lines (F14, F20, amended 2026-12-06).** Owner: lines under 1% keep two decimals;
everything else stays at one. In steps of 0.1%, 12 g of yeast on 5 kg of flour (0.24%)
was stored as 0.2% and came back as 10 g.

| Choice | Why |
|---|---|
| A line that is not a flour line, typed or worked out below 1%, is rounded half up to 0.01% and is at least 0.01%; from 1% on to 0.1% as before (`flour::step_line`, `Pct::round_small`). "Below 1%" is decided on the value before rounding, in thousandths: 0.994% is 0.99%, 0.995% to 0.999% is 1%, 1.04% is 1%, 1.05% is 1.1%, 0.004% is 0.01% | One rule in one place. A result is never 1.00 with two decimals: what rounds up to 1% is a plain 1%. A higher percentage never rounds to a lower one, and rounding twice changes nothing (property test) |
| Where it applies: a line set or added in the editor by percentage or by grams (`flour::apply`), a recipe read from photos (`flour::round_steps`, on the review and when the drafts are made), and a batch line set or added | Every place a baker's percentage is typed or worked out |
| Flour lines stay in steps of 0.1%, at least 0.1%, and add up to exactly 100.0% (`flour::step`, `to_hundred`, unchanged); a small line swapped for a flour takes a share in tenths. A starter's hydration stays in steps of 0.1% | The flour rule and its largest-remainder split are not touched; nobody types a hydration under 1% |
| Screens, PDFs and CSVs show a percentage below 1% with at most two decimals and no trailing zero (0.24%, 0.2%, 0.05%); from 1% on as before (`pct_text`). A line's input shows the same (`line_pct_value`); a flour line's input stays at one decimal | The field shows what was saved |
| The inputs are text fields with a decimal keypad, without `step` or `pattern`, so 0.24 needs no change there. More than three decimals is still refused | Nothing in the browser enforced 0.1 |
| Stored values are not rewritten. A line under 1% that was stored in thousandths (0.244%) shows as 0.24 and is kept when posted back as shown (`untouched`, `line_kept_or_rounded`). A line that was lifted to 0.1% earlier stays 0.1% until the baker changes it | No migration, as before |
| The import's "printed % differs" warning still compares the percentage as read with the one the grams give, before rounding, and warns above one percentage point | Unchanged; a printed 0.2% next to 12 g is no warning |

Scaling back, grams typed on a line that comes out below 1% are within the grams of
0.006% of the flour plus 2 g of what was typed (property test): half a step of 0.01%, and
the 0.001% the grams are first worked out in. 12 g on 5 kg of flour stays 12 g.
