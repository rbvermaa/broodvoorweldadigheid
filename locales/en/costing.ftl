# Back office: ingredient prices, standard cost, batch cost and variance (F16)

staff-nav-costing = Cost prices
costing-title = Cost prices
costing-standard-date = Standard: recipes in use at the prices of { $date }.
costing-back = Back to cost prices

costing-prices-heading = Ingredient prices
costing-prices-caption = Current price per ingredient
costing-prices-empty-title = No ingredients yet
costing-prices-empty-text = Add ingredients first; then you enter their prices here.
costing-col-ingredient = Ingredient
costing-col-price = Price
costing-col-per-kg = Per kg
costing-col-per-gram = Per gram
costing-col-valid-from = Valid from
costing-col-entered = Entered on
costing-no-price = No price
costing-price-for = { $price } per { $weight }
costing-weight-one-kg = kg
costing-weight-kg = { $kg } kg
costing-weight-g = { $grams } g

costing-products-heading = Cost price per product
costing-products-caption = Standard cost price per piece
costing-col-product = Product
costing-col-recipe = Recipe
costing-col-dough = Dough per piece
costing-col-per-piece = Cost price per piece
costing-col-sale-price = Sale price
costing-recipe-version = { $recipe } (version { $n })
costing-why-no-recipe = No recipe
costing-why-no-version = No version in use
costing-why-no-lines = Recipe without lines
costing-why-no-dough = No dough per piece
costing-why-no-price = Price missing

costing-batches-heading = Baked batches
costing-batches-caption = Baked batches from the last { $days } days
costing-batches-empty = No baked batches in this period yet.
costing-col-code = Batch
costing-col-bake-date = Bake date

costing-ingredient-heading = Prices of { $name }
costing-history-caption = All prices, latest first. Prices are never overwritten.
costing-history-empty = No price yet.
costing-new-price = New price
costing-price = Price
costing-price-hint = What you pay, for example 21.37 for a bag.
costing-weight = Weight (grams)
costing-weight-hint = How many grams you get for it, for example 25000 for a 25 kilo bag.
costing-conversion = That’s { $per_kg } per kilo and { $per_gram } per gram.
costing-conversion-empty = Enter price and weight to see the price per kilo and per gram here.
costing-valid-from = Valid from
costing-valid-from-hint = A new price on the same day replaces the previous one from that day.
costing-error-price = Enter an amount from 0 to 100,000 euros, for example 21.37.
costing-error-weight = Enter the weight in whole grams, from 1 to 1,000,000, for example 25000.
costing-error-per-kg-high = That’s more than €100,000 per kg. Is the weight right?
costing-error-valid-from = Choose a date.

costing-product-heading = Cost price of { $name }
costing-product-caption = Ingredients of one piece
costing-col-grams = Grams per piece
costing-col-cost = Cost
costing-total = Total per piece
costing-missing = No price for: { $ingredients }.

costing-batch-heading = Cost of batch { $code }
costing-batch-facts = { $recipe } (version { $n }), bake date { $date }, prices on the bake date.
costing-batch-caption = Ingredients of this batch
costing-col-batch-grams = Grams
costing-batch-total = Actual cost
costing-batch-unweighable = This batch can’t be weighed: a recipe in it has no lines.
costing-batch-per-piece-caption = Cost per good piece
costing-col-planned = Planned
costing-col-good = Good
costing-not-baked = Not baked yet: the variance follows once the pieces are entered.
costing-variance-heading = Variance
costing-variance-caption = Actual minus standard, split into recipe, price and yield
costing-col-part = Part
costing-col-amount = Amount
costing-variance-standard = Standard for the good pieces
costing-variance-recipe = Recipe: adjustments in the batch
costing-variance-price = Price on the bake date versus standard price
costing-variance-yield = Yield: dough that did not become good pieces
costing-variance-actual = Actual cost
costing-variance-total = Variance
costing-variance-no-dough = No planned dough: no variance.
