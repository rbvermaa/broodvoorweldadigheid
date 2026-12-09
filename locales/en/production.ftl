# Production list (F7) and pickup list (F8), on paper
production-title = Production list
production-product = Product
production-ordered = Ordered
production-extra-freezer = Freezer
production-extra-sumup = SumUp
production-extra-samples = Tasting
production-extra-spare = Spare
production-extra-other = Other
production-to-bake = To bake
production-sum = Total
# $n is preformatted: 3
production-sliced = { $product } ({ $n } to slice)
production-empty = Nothing to bake yet.

pickup-list-title = Pickup list
# $day: Sat 31 Oct, $range: 11:00–12:00, $location: De Proef
pickup-list-slot = { $day }, { $range } · { $location }
pickup-list-number = Order
pickup-list-customer = Name
pickup-list-items = Products
pickup-list-status = Status
pickup-list-done = Picked up
pickup-list-empty = No orders.
# $qty is preformatted: 2
pickup-list-line = { $qty }× { $product }
pickup-list-line-sliced = { $qty }× { $product }, sliced
pickup-list-note = Note: { $note }
pickup-list-status-paid = Paid
pickup-list-status-confirmed = Confirmed
pickup-list-status-on-account = On account
pickup-list-status-picked-up = Picked up
# $done and $total are preformatted: 12, 30
pickup-list-progress = { $done } of { $total } picked up
pickup-list-search-clear = Clear search

# Ingredient needs (F15), on screen, on paper and as CSV
needs-title = Shopping list
needs-basis-recipes = Calculated from the recipe versions in use, for orders and extra production.
needs-basis-batches = Calculated from this Bread Drop’s batches. Pieces not yet in a batch are counted with the recipe version in use.
needs-ingredient = Ingredient
needs-amount = Amount
needs-sum = Total
needs-empty = Nothing needed yet.
needs-doughs = Doughs
needs-recipe = Recipe
needs-products = Products
# $recipe: Starter, $version: 3
needs-dough-name = { $recipe } (version { $version })
# $code: 261031-2, $recipe: Starter, $version: 3
needs-dough-batch = Batch { $code }: { $recipe } (version { $version })
# $pieces is preformatted: 12
needs-dough-product = { $pieces }× { $product }
# $net and $total are weights (10.800 kg), $pieces is preformatted (12), $n the same number, $pct: 1.5
needs-dough-loss = { $net } for { $n ->
    [one] 1 piece
   *[other] { $pieces } pieces
} + { $pct }% loss = { $total }
needs-dough-loss-column = With dough loss
# $starter: an ingredient name, Desem
needs-starter-water = Water for { $starter }
# $flour and $total are weights (928 g, 1.856 kg), $starter an ingredient name
needs-starter-flour = includes { $flour } for { $total } { $starter }
needs-starter-column = For starters
needs-builds = Preferments to build
needs-builds-intro = Build the first amount. The doughs use the second and you keep the third. The shopping list includes what you keep.
needs-build-preferment = Preferment
needs-build-build = Build
needs-build-use = Use in the dough
needs-build-keep = Keep
needs-missing = No recipe
needs-missing-intro = These products aren’t counted in the shopping list.
needs-product = Product
needs-pieces = Pieces
needs-reason = Why
needs-reason-no-recipe = no recipe
needs-reason-no-version = no version in use
needs-reason-empty = recipe without lines or percentages
needs-reason-no-dough-weight = no dough weight per piece
# $amount is preformatted: 850 or 12.345
needs-grams = { $amount } g
needs-kilograms = { $amount } kg
needs-csv-grams = Grams
# $product: Granola, $pieces: 12, $reason: no recipe
needs-csv-missing = Not counted ({ $reason }): { $product }, { $pieces } pieces
