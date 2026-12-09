# 0071 Dough loss, a preferment's build extra and spare pieces

Status: proposed, 2026-12-09

A baker's review of production planning (F14a, F15, F7a): the weigh sheet had no slack.
Twelve loaves of 900 g gave exactly 10,800 g of dough, so the last loaf came up light; the
levain was scaled to exactly what the dough takes, so no mother was left; and no extra
purpose meant "one more in case one fails". Everything below is off until someone sets it.

**Dough loss.** Dough with loss = pieces × dough per piece + that weight × loss, the loss
rounded half up to a gram. 12 × 900 g at 1.5% is 10,800 + 162 = 10,962 g.

| Choice | Why |
|---|---|
| `domain::DoughLoss`: 0 to 10% in steps of 0.1%, stored in thousandths like every percentage (`dough_loss_pct_x1000`). `company` has the bakery's (default 0, on the settings page), `recipe` an optional own value that wins, also when it is 0 | One number for the bakery; a wet rye loses more than a stiff dough. Default 0 changes nothing |
| The loss is added to the dough weight, and the formula is scaled to that weight with the rounding rule of ADR 0037. Pieces keep the product's dough per piece | The ingredients still add up to the dough weight exactly; only the weight is higher |
| **A batch copies the loss when it is made** (`batch.dough_loss_pct_x1000`), from the recipe or else the bakery at that moment. Batches from before the migration keep 0. A trigger refuses any later change of the column. Changing a batch's pieces takes its own loss along | A batch does not change under the baker's hands when the setting changes (ADR 0042: it copies its recipe). The loss is not adjustable per batch; the baker changes the setting or the recipe and starts the batch |
| `Batch::dough_g` is the weight with loss, `net_dough_g` the weight for the pieces. Needs before the deadline use the setting as it is now; after it each batch uses its own loss and the pieces in no batch the setting | Same split as ADR 0041 |
| The batch page and the shopping list say it in words whenever a dough has a loss: "10,800 g for 12 pieces + 1.5% loss = 10,962 g" | The baker is never surprised by a number |
| The scale field on a recipe version's page (weight, or pieces × dough per piece) does not add the loss | It is the formula editor; the batch page is the weigh sheet |

**Build extra.** What a preferment is built with on top of what the doughs use: what
sticks to the jar and the starter kept back.

| Choice | Why |
|---|---|
| It belongs to the preferment **recipe** (`recipe.build_extra_g` or `recipe.build_extra_pct_x1000`, at most one; `recipes::BuildExtra`), one field on the recipe page that reads "100" or "10%". Shown for recipes of kind preferment and only counted for those | Like dough per piece (ADR 0037) it is how the bakery works, not part of the formula: saving it does not freeze or copy a version and leaves allergen approvals alone. A sub-recipe line is frozen with its version and copied into batches, so an extra there could not be changed without a new version of every dough |
| The dough is not touched. It is scaled as before and its levain line is the **use**. The extra (**keep**) is scaled on its own from the preferment's formula, so its ingredients add up to the keep exactly; **build** = use + keep (`recipes::build`) | The dough's percentages, its total and the invariant "ingredients add up to the dough weight" stay as they are (property test). The keep is real flour and water, so it sits next to the doughs on the shopping list: every total is the doughs' grams plus the keeps' grams |
| Per bake day a preferment version is built once: its use is added up over all doughs, a fixed extra counts once, a percentage is taken of the whole use and rounded half up. A preferment no dough uses is not built | The baker builds one levain for the day |
| The shopping list (screen, PDF) shows build, use and keep per preferment; the CSV keeps its two columns, with the keep inside the ingredient totals. The batch page shows the three numbers for that batch alone and says a fixed extra is built once per Bread Drop | Three numbers wherever the baker weighs. A batch does not know the day's other batches |
| The extra is read from the recipe when a page is shown; batches do not copy it | It never changes a dough, so there is nothing to protect |
| Preferments at any depth count, each version once. The keep of an outer preferment does not add to the build of one inside it | Keeps the sum simple; nesting preferments is rare |

**Spare pieces.** A fifth purpose for extra production (F7a), `spare`. Extras already
count in the pieces to bake, the dough weight, the batches page and capacity, so a spare
loaf needs nothing else. The production list gets a "Spare" column.

**Costing (F16).** A batch's actual cost is priced on the dough it mixed, so it includes
the loss; the cost per good piece goes up with it. The standard cost has no loss in it, so
in the variance the loss shows as yield: dough that did not become pieces. The kept
starter is not in any cost. Unknown prices stay unknown.

**Starter flour** (added 2026-12-09). A starter entered as one ingredient (role starter,
with a hydration) hid its flour: 20 loaves of 900 g at 100/72/2/20 need 9,278 g flour and
1,856 g starter, and the 928 g of flour in that starter was bought nowhere.

| Choice | Why |
|---|---|
| The starter ingredient can name the flour it is fed with (`ingredient.starter_flour_id`, optional, only on a starter, not itself, a flour role; field "Fed with" on its page). Saving it changes no formula, so a frozen version or batch does not stop it. A flour a starter is fed with cannot stop being a flour; a starter that stops being one loses its flour; deleting the flour clears it | It sits next to the hydration it is split by. Nothing changes until the baker sets it |
| The shopping list (screen, PDF, CSV) buys such a starter as that flour and water: per dough its grams split by its hydration with the apportioning of `IngredientRef::flour_and_water`, so flour + water = the starter's grams exactly. The flour goes on that flour's line with a note ("includes 928 g for 1.856 kg Desem"); the water on a line of its own, "Water for Desem", last on the list; the starter line goes | The list still adds up to the doughs. The starter's water gets its own line because nothing says which water ingredient it is; a starter is not bought, so its line would only double the flour |
| Dough, batch page and weigh sheet are unchanged: they still weigh "starter 1,856 g". Dough loss scales the starter, so its flour with it. A starter ingredient has no build extra | The split is a view for buying, not a change to the formula |
| **Costing**: an ingredient without a price of its own gets one (`cost::Fallbacks`): water €0, and a starter fed with a flour that flour's price spread over the starter, price × 100 ÷ (100 + hydration) per gram as an exact fraction. A price entered for the ingredient itself always wins; a starter whose flour has no price stays unknown, and so does every other ingredient without a price. The costing pages say "Water, free unless you enter a price" and "From the flour it's fed with" instead of the price as entered | Water no longer makes a recipe's cost unknown. Because an entered price wins, a batch or standard cost that was known never changes; one that was unknown only for water or a fed starter becomes known, for old dates too. The cost history includes the price days of a starter's flour |
| The starter keeps its own allergens and approval. Its page warns when the flour has allergens the starter does not list; nothing changes the roll-up or an approval by itself | Allergens are never changed without the approval flow |

Open:

- The standard cost per piece, the margin and the cost history (ADR 0045, ADR 0059) do not
  include the loss. Adding it means a loss per date in the cost history.
- A starter with a price entered once keeps it, since prices are never deleted; it is not
  priced from its flour then.
- The link to the flour is today's, not dated: choosing another flour, or none, moves the
  derived price of old batches and of the cost history with it. Only entered prices are
  history.
- A fed starter whose flour has no price is listed as missing under the starter's name.
- Extras are still not refused after mixing (ADR 0042), so a spare added late shows as in
  no batch.
- Two versions of one preferment on the same Bread Drop (a batch on the old version, a
  dough on the new) are built as two, so a fixed extra counts twice. The batch page shows
  the keep of that batch alone, so with a percentage its keeps can differ by a gram from
  the shopping list's.
