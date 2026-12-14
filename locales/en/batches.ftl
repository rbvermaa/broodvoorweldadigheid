# Back office: batches per bake date (F14a)
batches-title = Batches
# $date: Saturday 5 December 2026
batches-heading = Batches for { $date }
batches-back = Back to the Bread Drop
batches-caption = Batches for this Bread Drop
batches-empty-title = No batches yet
batches-empty-text = Start a batch by hand below.
batches-mix-heading = One batch of { $recipe }
batches-mix-total = All remaining pieces together need { $kg } kg of dough before adding dough loss.
batches-mix-hint = Reduce the counts to split the dough across batches. Enter 0 to leave out a size.
batches-mix-size = { $product } ({ $grams } g each) · { $n } left
batches-mix-start = Start one batch
batches-mix-count = Enter a whole number from 0 to { $max }.
batches-mix-empty = Enter at least one piece to start a batch.
batches-mix-stale = The plan changed. Check the updated quantities and weights before starting another batch.
batches-manual-title = Start a batch by hand
batches-prefill = Fill in batch
batches-manual-product = Product
batches-manual-pieces = Number of pieces
batches-manual-start = Start batch
batches-manual-error-product = Choose a product with a recipe.
batches-manual-error-pieces = Enter a number of pieces from 1 to 100,000.
batches-manual-error-recipe = This product has no recipe with lines in use, or no dough weight per piece.

batch-code = Code
batch-recipe = Recipe
batch-pieces = Pieces
batch-dough = Dough
batch-shaping = Pieces to shape
batch-output-size = { $product } ({ $grams } g each)
batch-labels-size = { $product } ({ $grams } g net)
batch-labels-size-id = { $product } ({ $grams } g net) · #{ $id }
batch-net-dough = Net dough
batch-status = Status
batch-status-planned = Planned
batch-status-adjusted = Adjusted
batch-status-mixed = Mixed
batch-status-baked = Baked
# $name: Sourdough bread, $n: 3
batch-recipe-version = { $name } version { $n }
# $kg is preformatted: 12.5
batch-kg = { $kg } kg
# $code: 261205-2
batch-heading = Batch { $code }
batch-back = All batches for this Bread Drop
batch-facts = About this batch
batch-recipe-oven = Recipe oven temperatures
batch-recipe-oven-temperatures = Preheat to { $preheat } °C. Bake at { $bake } °C.
# $grams is preformatted: 9,000
batch-lines-caption = Lines for { $grams } g of dough
batch-line = Ingredient
batch-line-base = Recipe
batch-line-actual = This batch
batch-line-grams = Grams
# $name: Water
batch-line-changed = { $name } (adjusted)
batch-line-added = { $name } (added)
batch-line-none = —
# $name: Starter, $n: 2
batch-sub = { $name } version { $n }
batch-totals-caption = Per ingredient
# All preformatted: $net 10,800, $pieces 12 ($n is the same number), $pct 1.5, $total 10,962
batch-dough-loss = { $net } g for { $n ->
    [one] 1 piece
   *[other] { $pieces } pieces
} + { $pct }% loss = { $total } g
batch-builds-caption = Preferments to build
batch-build-preferment = Preferment
batch-build-build = Build
batch-build-use = Use in this dough
batch-build-keep = Keep
batch-builds-note = The dough gets exactly what its lines say; what you keep comes on top. Build a fixed extra once per Bread Drop, also when more batches use the same preferment.
batch-no-lines = All lines are at 0%. There’s nothing to weigh.
batch-adjust-title = Adjust
batch-adjust-hint = Adjust percentages and pieces; the grams update straight away. 0% leaves a line out.
# $name: Water
batch-line-pct = { $name } in %
# $product: White sourdough
batch-output-pieces = { $product }: pieces
batch-reason = Reason
batch-reason-hint = Optional. For example: this flour absorbs less water.
batch-error-pct = Enter a percentage from 0 to 1000, for example 72.5.
batch-error-pieces = Enter a number of pieces from 0 to 100,000.
batch-error-reason = Keep the reason under 200 characters.
batch-add-title = Add ingredient
batch-add-ingredient = Ingredient
batch-add-pct = Percentage
batch-add = Add
batch-add-error-ingredient = Choose an ingredient.
batch-add-error-pct = Enter a percentage above 0 and up to 1000.
batch-add-error-full = This batch already has the maximum number of lines.
# $name: Tarwebloem, $pct: 100%
batch-flour-option = { $name } ({ $pct })
batch-add-from = Take it from
batch-add-from-none = Nothing: add on top
batch-add-from-hint = For a flour: lower this flour by the same percentage, so flour stays at 100%.
batch-add-error-from = Only a flour can take its share from another flour.
# $name: Tarwebloem, $pct: 10%
batch-add-error-short = { $name } has only { $pct }. Choose a lower percentage or another flour.
batch-health-caption = Formula check
batch-health-figure = Figure
batch-health-same = Same
batch-health-main-flour = Main dough flour
batch-health-total-flour = Total flour incl. starter/preferment
batch-health-hydration = Hydration
batch-health-salt-main = Salt, % of main dough flour
batch-health-salt-all = Salt, % of all flour incl. starter
# $pct: 120%
batch-flour-over = The flour in this batch adds up to { $pct }, not 100%. Every other line is a percentage of 100% flour and the dough weight stays the same, so this dough is drier and less salty than its percentages say. Keep it if you mean it, or let one flour give up the extra.
# $pct: 90%
batch-flour-under = The flour in this batch adds up to { $pct }, not 100%. Every other line is a percentage of 100% flour and the dough weight stays the same, so this dough is wetter and saltier than its percentages say. Keep it if you mean it, or let one flour make up the difference.
batch-flour-from = Flour to change
batch-flour-from-hint = Only this flour changes, so the flour adds up to 100% again.
batch-flour-fix = Bring flour to 100%
batch-flour-choose = Choose a flour of this batch.
# $name: Roggemeel, $pct: 10%
batch-flour-short = { $name } has only { $pct }. Choose another flour, or adjust the lines by hand.
batch-fine-note = Lines under 20 g show to 0.1 g: weigh them on a fine scale. The dough weight above stays the total.
batch-mix = Mark as mixed
# $code: 261205-2
batch-mix-text = Once mixed, the lines and pieces of batch { $code } are fixed. You can’t change them afterwards.
batch-mix-saved = You’re confirming the saved quantities of { $pieces }. Save any changes first.
batch-mix-confirm = Yes, mixed
batch-locked = This batch has been mixed. The lines and pieces are fixed.
batch-actuals-title = After baking
batch-actuals-hint = For each product, enter how many pieces came out of the oven and how many of those are waste.
# $product: White sourdough
batch-actual-pieces = { $product }: pieces baked
batch-actual-waste = { $product }: of which waste
batch-error-waste = Waste can’t be more than the pieces baked.
batch-error-stale-counts = Someone changed this batch. Check the latest counts before saving again.
batch-error-empty = Set at least one line above 0%.
batch-error-not-mixed = This batch hasn’t been mixed yet. After mixing, you enter the pieces baked.
# $product: White sourdough, $n: 4
batches-unbatched = { $n ->
    [one] 1 piece of { $product } isn’t in a batch yet.
   *[other] { $n } pieces of { $product } aren’t in a batch yet.
}

# Product form: dough per piece, for batches (F14a)
product-dough-weight = Dough per piece (grams)
product-dough-weight-hint = Needed for batches. Empty or 0 if the product has no dough.
product-error-dough-weight = Enter the dough weight in grams, from 0 to 1,000,000.

# Batch page: save the batch's formula as the next recipe version (F14b)
batch-promote-title = New recipe version
batch-promote-hint = Happy with this adjustment? Save the lines of this batch as the next version of the recipe. It becomes a draft; you put it in use yourself.
batch-promote = Save as new recipe version
# $n: 4
batch-promoted = Saved as version { $n } of the recipe.
batch-promoted-link = Go to the recipe version
batch-promote-unchanged = This batch is the same as the recipe. There’s nothing to save.
# $n: 4
batch-promote-draft-exists = There’s already a draft: version { $n }. Lock or edit that first.
# Version notes of a version saved from a batch. $code: 261205-2, $n: 3
batch-promote-note = Saved from batch { $code } (made with version { $n }).
batch-promote-reasons = Reasons for the adjustment:

# Batch page: the bake record (F14a, ADR 0072)
batch-record-title = Bake record
batch-record-hint = Measure the dough temperature right after mixing. Each field saves separately, even after baking.
batch-record-dough-temp = Final dough temperature (FDT, °C)
batch-record-water-temp = Water temperature (°C)
batch-record-room-temp = Room temperature (°C)
# $temp: 21.5
batch-record-room-hint = The journal has { $temp } °C in the kitchen that day.
batch-record-bulk = Bulk fermentation
batch-record-bulk-hours = Bulk: hours
batch-record-bulk-minutes = Bulk: minutes
batch-record-oven = Oven
batch-record-oven-hint = Temperature, steam, time.
batch-record-result = Result
batch-record-result-good = Good
batch-record-result-okay = Okay
batch-record-result-poor = Poor
batch-record-next-time = Next time
batch-record-next-time-hint = What to change. It shows on the next batch of this recipe.
batch-record-notes = Notes
batch-record-error-temp = Enter a temperature from -5 to 60 °C, like 24.5.
batch-record-error-bulk = Enter hours and minutes (0 to 59), up to 72 hours.
# $n: 200
batch-record-error-long = Keep it to { $n } characters.
batch-record-warm-dough = Above 40 °C: is that right?
# $temp: 25.5
batch-record-temp = { $temp } °C
# $h: 4, $m: 05
batch-record-bulk-time = { $h }:{ $m } h
# "Last time" at the top of a batch page. $code: 261205-2, $date: Sat 5 Dec
batch-last-title = Last time: batch { $code }, { $date }
batch-last-dough-temp = Final dough temperature (FDT)
batch-last-bulk = Bulk
batch-last-result = Result
batch-last-next-time = Next time
batch-last-link = Open that batch

# Batch page: the water temperature helper (ADR 0072)
batch-water-title = Water temperature
batch-water-hint = Work out how warm the water needs to be to reach your target after mixing. Nothing here is saved.
batch-water-target = Desired dough temperature (DDT, °C)
batch-water-target-hint = From the recipe, or else from Settings.
batch-water-room = Room temperature (°C)
batch-water-flour = Flour temperature (°C)
batch-water-preferment = Preferment temperature (°C)
batch-water-same-as-room = Empty: same as the room.
batch-water-friction = Friction (°C)
batch-water-friction-hint = What the mixer adds; 0 for mixing by hand. From Settings.
batch-water-work-out = Work it out
# $temp: 31
batch-water-result = Use water at { $temp } °C.
# $factor: 3, $target: 25, $parts: 21 + 21 + 24 + 0, $water: 9
batch-water-how = { $factor } × { $target } − ({ $parts }) = { $water }
batch-water-ice = That is colder than tap water gets: use ice water, or cool the flour.
batch-water-too-hot = Water that hot harms the starter, so the target is out of reach this way. Warm the flour or the room, or aim lower and give bulk more time.
batch-water-use = Use this
batch-water-room-needed = Fill in the room temperature to see the water temperature.
# $field: Room temperature (°C), $error: Enter a temperature from -5 to 60 °C, like 24.5.
batch-water-field-error = { $field }: { $error }
batch-water-error-target = Enter a temperature from 15 to 35 °C.
batch-water-error-friction = Enter a number from 0 to 30.
