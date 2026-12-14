# Back office: ingredients and recipes (F14)
staff-nav-ingredients = Ingredients
staff-nav-recipes = Recipes

ingredients-caption = All ingredients
ingredients-empty-title = No ingredients yet
ingredients-empty-text = Start by adding your flour, water and salt.
ingredient-new = New ingredient
ingredient-name = Name
ingredient-label-name = Name on the label
ingredient-label-name-hint = As in the ingredients list, with allergens in capitals. Leave empty if it’s the same as the name.
ingredient-role = Counts as
ingredient-role-hint = Flour, water and starter set the hydration and the total flour.
ingredient-role-flour = Flour
ingredient-role-water = Water
ingredient-role-other = Other
ingredient-role-starter = Starter
ingredient-hydration = Starter hydration (%)
ingredient-hydration-hint = Only for starter: grams of water per 100 grams of flour. 100 means equal flour and water.
ingredient-error-hydration = Enter the starter’s hydration, from 0 to 500, for example 100.
ingredient-starter-flour = Fed with
ingredient-starter-flour-hint = The flour you feed this starter. The shopping list then buys its flour and water, and costing prices it from that flour. The dough still weighs the starter.
ingredient-error-starter-flour = Choose a flour, or leave it empty.
ingredient-error-role-starter-flour = A starter is fed with this flour. Choose another flour for that starter first.
# $flour: an ingredient name, $allergens: a list such as Gluten (rye)
ingredient-starter-flour-allergens = { $flour } contains { $allergens }, which this starter doesn’t list. Check the starter’s allergens.
ingredient-supplier = Supplier
ingredient-allergens = Allergens
ingredient-allergens-hint = Tick what it contains.
ingredient-allergens-none = None
ingredient-error-name = Give the ingredient a name.
ingredient-error-duplicate = There’s already an ingredient with this name.
ingredient-error-role = Choose what the ingredient is.

recipes-caption = All recipes
recipes-empty-title = No recipes yet
recipes-empty-text = Create a recipe and link it to your products.
recipe-new = New recipe
recipe-name = Name
recipe-kind = Type
recipe-kind-dough = Dough
recipe-kind-preferment = Preferment
recipe-kind-soaker = Soaker
recipe-kind-filling = Filling
recipe-kind-topping = Topping
recipe-dough-weight = Dough per piece (grams)
recipe-dough-weight-hint = The recipe opens at this weight, and a new product from it starts with it. Empty: 700 g.
recipe-dough-weight-error = Enter a whole number of grams, from 1 to 1,000,000, or leave it empty.
recipe-dough-loss = Dough loss (%)
recipe-dough-loss-hint = Only for this recipe, from 0 to 10. Empty: the bakery’s dough loss from Settings. New batches take it; batches that already exist don’t change.
recipe-dough-loss-error = Enter a percentage from 0 to 10, with at most one decimal, or leave it empty.
recipe-dough-target = Desired dough temperature (DDT, °C)
recipe-dough-target-hint = Enter the temperature you want after mixing, from 15 to 35 °C. Leave blank to use the bakery default from Settings. The batch page uses this target to calculate the water temperature.
recipe-dough-target-error = Enter a temperature from 15 to 35 °C, or leave it empty.
recipe-preheat-temp = Preheat temperature (°C)
recipe-preheat-temp-hint = Leave blank to preheat at the baking temperature.
recipe-bake-temp = Baking temperature (°C)
recipe-bake-temp-hint = Leave blank to bake at the preheat temperature. Leave both blank to omit oven temperatures from the batch page.
recipe-oven-temp-error = Enter a whole number from 1 to 500 °C, or leave it blank.
recipe-build-extra = Build extra
recipe-build-extra-hint = What you build on top of what the doughs use, to keep as starter: grams (100) or a percentage of what the doughs use (10%). It counts once per Bread Drop. The dough itself doesn’t change. Empty: nothing extra.
recipe-build-extra-error = Enter grams from 1 to 100,000, or a percentage from 0.1% to 100% with at most one decimal, or leave it empty.
recipe-current = Version in use
recipe-products = Products
recipe-error-name = Give the recipe a name.
recipe-error-duplicate = There’s already a recipe with this name.
recipe-error-kind = Choose a type.
recipe-label-heading = On the label
recipe-label-mode = On the label of products containing this recipe
recipe-label-mode-kind = By type
recipe-label-mode-compound = As a compound ingredient
recipe-label-mode-merged = Ingredients listed separately
recipe-label-mode-hint = By type, a filling or topping is shown as a compound ingredient, for example ‘filling (sugar, cinnamon, butter)’. A dough, preferment or soaker is merged into the list.
recipe-label-name = Name as a compound ingredient
recipe-label-name-hint = For example ‘filling’. If you leave it empty, the recipe name is used.
recipe-label-now-compound = Now: compound ingredient ‘{ $name }’.
recipe-label-now-merged = Now: ingredients listed separately.
recipe-label-clears = If you change this, products containing this recipe need their allergens approved again.
recipe-error-label-name = Use 80 characters at most.
recipe-versions = Versions
recipe-version = Version
recipe-version-number = Version { $n }
recipe-version-title = { $name }, version { $n }
recipe-status = Status
recipe-draft = Draft
recipe-frozen-on = Locked on { $date }
recipe-in-use = In use
recipe-new-version = New version
recipe-products-none = No products with this recipe yet.
recipe-link-product = Link product
recipe-link = Link
recipe-unlink = Unlink
recipe-new-product = Make a product from this recipe

recipe-draft-info = This is a draft. You can still change it.
recipe-frozen-info = This version was locked on { $date }. Editing it creates a new version.
recipe-edit = Edit
recipe-freeze = Lock
recipe-freeze-confirm = Yes, lock
recipe-freeze-text = Once locked, this version no longer changes, and neither do the recipes inside it. Editing then creates a new version.
recipe-make-current = Put in use
recipe-hydration = Hydration
recipe-main-flour = Main dough flour
recipe-total-flour = Total flour incl. starter/preferment
recipe-prefermented-flour = Flour in preferment
recipe-wholegrain = Wholegrain
recipe-wholegrain-value = { $pct }% of flour
recipe-wholegrain-value-partial = { $pct }% of flour, excl. starter flour
recipe-wholegrain-note = Based on the ingredient names.
recipe-lead-time = Lead time
recipe-lead-time-value = { $hours } h
recipe-lead-time-hint = For information only, for example from starter to baking. The order deadline doesn’t depend on it.
recipe-notes = Notes
recipe-none = –
recipe-main-flour-off = The flour in the main dough adds up to { $pct } instead of 100%. All percentages are based on this flour.
recipe-flour-off = All flour together adds up to { $pct } instead of 100%. This recipe has no flour of its own, so the percentages are based on the flour in the starter and the recipes inside it.
recipe-flour-rebalance = Rebalance flour to 100%
recipe-flour-only = This is the only flour, so it’s always 100%. Change the grams to make the dough bigger or smaller.
recipe-flour-too-high = The flour adds up to 100%, and every other flour keeps at least 0.001%. So this flour can be { $max } at most. Remove a flour if you no longer want it.
recipe-freeze-flour-off = You can’t lock this yet: the flour in { $name } (version { $n }) adds up to { $pct } instead of 100%. Rebalance that flour first.
recipe-freeze-flour-open = Open { $name } (version { $n })
recipe-freeze-flour-off-sub = You can’t lock this yet: the flour in a recipe it uses adds up to { $pct } instead of 100%. Rebalance that flour first.
recipe-flour-draft-exists = There’s already a draft: version { $n }. Rebalance the flour there.
recipe-flour-open-draft = Open the draft (version { $n })
recipe-flour-already-hundred = The flour already adds up to 100%.
recipe-no-lines = This recipe has no lines yet.
recipe-empty-sub = A recipe inside this one has no lines yet, so the grams can’t be calculated.
recipe-weight = Dough weight (grams)
recipe-weight-error = Enter a whole number of grams, from 1 to 1,000,000.
recipe-calculate = Calculate
recipe-lines-caption = Recipe for { $grams } grams of dough
recipe-line-part = Ingredient or recipe
recipe-line-pct = Baker’s percentage
recipe-line-grams = Grams
recipe-edit-title = Edit { $name }, version { $n }
recipe-edit-hint = Tap the grams or percentage to change it. Enter or Tab saves, Esc undoes. Percentages are based on the flour in the main dough, which adds up to 100%.
recipe-sub-option = { $name } (version { $n })
recipe-sub-option-draft = { $name } (version { $n }, draft)
recipe-line-error-pct = Enter a percentage above 0 and up to 1000, for example 2 or 0.5.
recipe-lead-time-error = Enter a whole number of hours, from 0 to 168.
recipe-error-nesting = A recipe can’t contain itself, and recipes can only be nested three levels deep.
recipe-error-lines = A recipe has 60 lines at most.
recipe-error-line-gone = A chosen ingredient or recipe no longer exists. Choose again.
ingredient-error-role-frozen = A locked recipe version or a batch uses this ingredient, so what it counts as can no longer change.
ingredient-error-hydration-frozen = A locked recipe version or a batch uses this starter, so its hydration can no longer change.
recipe-starter-detail = Starter { $pct }
recipe-sub-hydration = Hydration { $pct }
recipe-warning-starter-hydration = This starter has no hydration. Add it on the ingredient.
recipe-starter-split = Of which from starter: { $flour } g flour and { $water } g water
recipe-error-kind-frozen = A locked recipe version uses this recipe, so its type can no longer change.
recipe-pieces = Number of pieces
recipe-pieces-hint = { $name }: { $grams } grams of dough per piece.
recipe-pieces-product = Product
recipe-pieces-error = Enter a whole number of pieces, from 1 to 10,000.
recipe-col-pct = %
recipe-cell-grams = Grams { $name }
recipe-cell-pct = Baker’s percentage { $name }
recipe-remove = Remove { $name }
recipe-toggle = Show lines of { $name }
recipe-warning-sub-draft = { $name } version { $n } is still a draft and may change.
recipe-warning-zero = Weighs 0 grams at this dough weight.
recipe-warning-under-tenth = Weighs less than 0.1 gram at this dough weight.
# A line above 0% that weighs less than 0.05 g
recipe-under-tenth = < 0.1
recipe-footer-dough = Dough
recipe-add-label = + Ingredient
recipe-add-hint = Type a name and pick from the list. Enter grams or a percentage.
recipe-add-submit = Add
recipe-add-new = Add new ingredient ‘{ $name }’
recipe-add-new-submit = Create and add
recipe-add-error-choose = Pick an ingredient or recipe from the list, or create a new ingredient.
recipe-swap = Change { $name }
recipe-swap-label = Replace { $name } with
recipe-swap-hint = Type a name and pick from the list. The line keeps its percentage.
recipe-swap-submit = Replace
recipe-swap-error-choose = Pick an ingredient or recipe from the list to replace { $name }.
recipe-add-error-first-pct = Enter a percentage for the first line.
recipe-line-error-grams = Enter a whole number of grams above 0.
recipe-error-frozen = This version is locked and no longer changes. Edit a new version.
recipe-edit-new-version = Edit new version
recipe-shown-in-use = Version { $n }, in use
recipe-shown-not-in-use = No version is in use yet. This is the newest version.
recipe-shown-other-in-use = Version { $n } is in use, not this one.
recipe-done = Done editing
recipe-details = About this version
recipe-error-stale = The recipe changed in the meantime, for example in another window. Check it and try again.
ingredients-description = Everything that goes into your recipes, with allergens and supplier.
ingredient-new-hint = A name and what it is. You fill in the rest afterwards; everything is saved straight away.
ingredient-add = Add
ingredient-allergen-count = { $n ->
    [0] No allergens
    [one] 1 allergen
   *[other] { $n } allergens
}
ingredient-derived-recipes = In recipes
ingredient-recipe-count = { $n ->
    [0] No recipes
    [one] 1 recipe
   *[other] { $n } recipes
}
ingredient-derived-price = Current price
ingredient-derived-price-value = { $kg } per kg · { $gram } per gram
ingredient-derived-no-price = No price yet
ingredient-derived-starter = 100 g starter
ingredient-derived-split = { $flour } g flour + { $water } g water
ingredient-used-in-none = Not in any recipe yet.
ingredient-prices-link = Prices
ingredient-delete = Delete ingredient
ingredient-deleted = Ingredient deleted.
ingredient-delete-refused = Can’t delete: { $reasons }.
ingredient-delete-in-use = { $n ->
    [one] it’s in 1 recipe
   *[other] it’s in { $n } recipes
}
ingredient-delete-in-batches = a batch uses it
ingredient-delete-has-prices = it has prices entered

# Recipe pages that save as you go (ADR 0056)
recipes-description = Your recipes in baker’s percentages, with their versions and the products made from them.
recipe-new-hint = A name and the type. You add the ingredients in version 1 afterwards; everything is saved straight away.
recipe-create = Add
recipe-error-label-mode = Choose how the recipe shows on the label.
recipe-delete = Delete recipe
recipe-deleted = Recipe deleted.
recipe-delete-refused = Can’t delete: { $reasons }.
# $names: product names, separated by commas
recipe-delete-products = products are made from it ({ $names })
# $names: recipe names, separated by commas
recipe-delete-used-by = other recipes use it ({ $names })
recipe-delete-frozen = { $n ->
    [one] it has a locked version
   *[other] it has { $n } locked versions
}

# Recipe import from photos (F20, ADR 0061)
import-title = Import from photos
import-description = Upload photos or screenshots of one recipe. A model reads them into a draft that you check before anything is saved.
import-empty-recipe = Start an empty recipe
import-photos = Photos
import-photos-hint = 1 to { $max } photos of one recipe, JPEG, PNG or WebP, at most { $mb } MB each. On a phone you can take them with the camera.
import-read = Read photos
import-error-none = Choose at least one photo.
import-error-too-many = Choose at most { $max } photos.
import-error-too-large = { $name } is larger than { $mb } MB.
import-error-type = { $name } is not a JPEG, PNG or WebP photo. On an iPhone, choose the photo again: it is then sent as JPEG.
import-error-upload = The photos could not be received. Try fewer or smaller photos.
import-uploading = Uploading photos…
import-reading = Reading photos…
import-reading-hint = This takes about a minute. You can leave this page; the import keeps going.
import-failed = The photos could not be read.
import-failed-reason = Reason: { $reason }
import-interrupted = the server stopped while it was reading.
import-try-again = Try again
import-review = Check the draft
import-review-hint = Nothing is saved yet. Check every line, then create the draft recipe. You can change everything afterwards.
import-lines = Ingredients
import-line-ingredient = Ingredient
import-line-search = Search in English or Dutch
import-search-none = No matches. Your choice is unchanged.
import-search-matches = Matches
import-line-new = New ingredient
import-line-name = Name of the new ingredient
import-line-role = Counts as
import-line-hydration = Hydration (%)
import-line-grams = { $grams } g
import-line-read = Read
import-line-warnings = Warnings
import-line-section = Under “{ $section }”
import-line-left-out = Left out: there is no amount to work with. Add it in the recipe afterwards.
import-total = Total as read: { $grams } g
import-total-uncounted = { $n ->
    [one] 1 line without a weight is not counted.
   *[other] { $n } lines without a weight are not counted.
}
import-method = Method
import-notes = Notes
import-create = Create draft recipe
import-made = This import already made { $recipe }.
import-error-choose = Choose an ingredient.
import-error-hydration = A new starter needs its hydration, from 0 to 500.
import-error-duplicate-ingredient = There’s already an ingredient with this name. Choose it from the list.
import-error-name-long = Use { $max } characters at most.
import-error-name-twice = This import already makes a new ingredient with this name, but with another role or hydration. Make them the same, or change one of the names.
import-error-too-many-lines = A recipe has at most { $max } lines.
import-error-method = The method is too long.
import-warn-flour-rescaled = The flour added up to { $from }; it is scaled to exactly 100%.
import-warn-no-main-flour = This part has no flour: the percentages are of the starter’s flour, of the line printed as 100%, or shares of the weight.
import-warn-dough-weight-unreadable = The dough weight could not be read.
import-warn-dough-weight-ambiguous = The dough weight could mean thousands or decimals. Check it.
import-warn-total-differs = The photo gives { $printed } g in total, but the lines add up to { $sum } g. The lines count. Check them against the photo.
import-warn-amount-unreadable = The amount could not be read as a number.
import-warn-ambiguous-number = The number could mean thousands or decimals. Check it.
import-warn-not-a-weight = “{ $unit }” is not a weight. Add the grams in the recipe.
import-warn-no-pct = No percentage for this line.
import-warn-pct-unreadable = The percentage next to it could not be read.
import-warn-pct-differs = The photo says { $read }, the grams give { $computed }. The grams count.
import-warn-pct-out-of-range = The percentage is 0 or above 1000%.
import-warn-no-match = No ingredient has this name, so a new one is proposed.
import-warn-ambiguous-match = More than one ingredient matches. Choose the right one.
import-warn-similar-name = Matched by a similar name: { $name }. Check it.
import-warn-role-differs = Read as { $read }, but the ingredient counts as { $ingredient }.
import-warn-starter-no-hydration = The hydration of this starter was not in the photos.
import-warn-hydration-unreadable = The hydration could not be read.
import-warn-hydration-differs = The photo says { $read } hydration; the starter has { $ingredient }.
import-warn-unresolved-reference = This line uses “{ $section }”, but no other part of the recipe fits. It stays an ingredient.
import-warn-amount-not-measurable = The recipe gives no amount you can weigh here, such as a pinch, a handful or an egg-sized piece. Add the grams.
import-warn-section-no-weight = The main recipe can’t work out an amount for this part, most likely because not every line has a weight. It’s made on its own; you can add it to the main recipe afterwards.
import-error-section-no-weight = This part can’t be added: the main recipe can’t work out its amount. Untick it, or add it to the main recipe afterwards.
import-warn-too-deep = The parts here nest more than three levels deep, but recipes can only be nested three deep. Untick “Add to the main recipe” on a part, or link the parts afterwards.
import-switch-hint = Or let another model or app read the same photos.
import-switch = Read with this instead
recipe-source = Source
recipe-source-import = { $date } · { $who } · { $model }
recipe-source-photo = Photo { $n }: { $name }
recipe-source-weight = View at the photo’s weight ({ $grams } g)
import-no-model = No model is set up on this server. Read the photos with the Claude or Gemini app and paste the answer here.
import-read-with = Read with
import-read-with-hint = A model on the server reads by itself. With a chat app you copy a prompt, attach the photos there and paste the answer back.
import-read-with-model = { $name } ({ $model })
import-read-with-claude-app = Claude app (copy and paste)
import-read-with-gemini-app = Gemini app (copy and paste)
import-read-with-other-app = Another chat app (copy and paste)
import-error-read-with = Choose who reads the photos.
import-clip = Paste screenshots
import-clip-hint = Copy a screenshot or photo, then tap and hold in this box and choose Paste. On a computer, press Cmd+V or Ctrl+V anywhere on this page. Each paste adds the next page.
import-clip-page = Page { $n }
import-clip-added = Page { $n } added. Paste the next page, or read the photos.
import-clip-remove = Remove
import-clip-remove-all = Remove all
import-clip-removed = Photo removed.
import-clip-cleared = All photos removed.
import-clip-full = You have { $max } photos, the most for one import. Remove one to add another.
import-clip-not-photo = That was not a photo. Copy a screenshot or photo, then paste it here.
import-clip-type = Only JPEG, PNG or WebP photos can be added. Choose this photo with the file button instead: it is then sent as JPEG.
import-clip-too-large = That photo is larger than { $mb } MB.
import-paste-title = Read the photos in the chat app
import-paste-step-prompt = 1. Copy this prompt.
import-paste-step-app = 2. Open the chat app, attach the same photos and paste the prompt.
import-paste-step-answer = 3. Paste the whole answer here.
import-paste-prompt = Prompt
import-copy-prompt = Copy prompt
import-open-claude = Open Claude
import-open-gemini = Open Gemini
import-paste-answer = Answer from the chat app
import-paste-submit = Read the answer
import-paste-fix = Paste this message back into the chat to get a corrected answer:
import-paste-fix-label = Message for the chat
import-copy-fix = Copy message
import-paste-too-large = The answer is too long.
import-paste-no-json = The answer has no recipe in it.
import-paste-bad-json = The recipe in the answer cannot be read: { $detail }
import-paste-invalid = The recipe in the answer is not complete: { $reason }
import-paste-more-than-one = The answer held more than one recipe; the first one is shown.
import-line-sub = Sub-recipe: { $recipe }
import-section-main = Main recipe
import-section-add = Add to the main recipe
import-section-used-in = Used in { $recipes }.
import-warn-starter-hydration-assumed = The recipe gives no hydration for this starter. { $hydration } is filled in from its name. Check it.
import-warn-starter-from-section = Taken as the starter from “{ $section }”, with its grain and hydration. Check it.
import-line-starter = Starter ingredient from “{ $section }”
import-starter-as = Use this part as
import-starter-as-starter = Starter ingredient
import-starter-as-recipe = Own recipe
import-starter-computed = Worked out from the flour and water here: { $grain }, { $hydration } hydration.
import-starter-seed = The starter it is fed with is not counted.
import-starter-grain = { $grain ->
    [rye] rye
    [spelt] spelt
    [emmer] emmer
    [einkorn] einkorn
    [khorasan] khorasan
    [barley] barley
    [oat] oat
    [buckwheat] buckwheat
    [rice] rice
    [maize] maize
    [millet] millet
    [teff] teff
    [durum] durum
    [sorghum] sorghum
   *[wheat] wheat
}
import-starter-grain-whole = whole { $grain }
import-starter-grain-unknown = grain not clear
import-starter-ingredient = Starter
import-starter-new = New starter
import-starter-existing = { $name } ({ $hydration })
import-starter-name = Name of the new starter

# Recipe page: the latest "Next time" note from a bake record (ADR 0072). $code: 261205-2
recipe-next-time = Next time
recipe-next-time-from = From batch { $code }
