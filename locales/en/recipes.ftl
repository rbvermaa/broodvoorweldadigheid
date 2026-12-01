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
recipe-footer-dough = Dough
recipe-add-label = + Ingredient
recipe-add-hint = Type a name and pick from the list. Enter grams or a percentage.
recipe-add-submit = Add
recipe-add-new = Add new ingredient ‘{ $name }’
recipe-add-new-submit = Create and add
recipe-add-error-choose = Pick an ingredient or recipe from the list, or create a new ingredient.
recipe-add-error-first-pct = Enter a percentage for the first line.
recipe-line-error-grams = Enter a whole number of grams above 0.
recipe-error-frozen = This version is locked and no longer changes. Edit a new version.
recipe-edit-new-version = Edit new version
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
