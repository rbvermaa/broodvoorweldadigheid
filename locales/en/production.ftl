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

summary-title = Bread Drop summary
summary-heading = Bread Drop summary · { $date }
summary-products = Pieces by product
summary-date = Bake date
summary-previous = Last completed Bread Drop per product
summary-counts = Orders picked up · { $collected } — Still to collect · { $waiting }
summary-payments = Orders awaiting payment · { $pending } — Orders with an unresolved payment or refund · { $unresolved }. These counts may overlap.
summary-extras = Extras
summary-baked = Baked
summary-waste = Rejected
summary-usable = Usable
summary-collected = Picked up
summary-uncollected = Uncollected
summary-unassigned = Unassigned
summary-capacity = Capacity sold
summary-waste-rate = Rejected share
summary-untracked = Not recorded
summary-unlimited = Unlimited
summary-check = Check counts
summary-na = —
summary-ratio = { $n } / { $total } ({ $percent }%)
summary-definition = Capacity sold counts ordered pieces against the limit after extras. Rejected share uses all pieces baked. Unassigned pieces are usable pieces left after pickups and recorded destinations. A dash means no rate is available.
summary-leftovers = Leftovers and notes
summary-leftovers-hint = Record what happened to the remaining pieces. Keep uncollected orders separate until you know where the bread went. This does not change pickup or freezer labels.
summary-left = { $product } · { $left } left
summary-freezer = Frozen
summary-counter = Counter sales
summary-given = Given away
summary-discarded = Discarded
summary-note = Note for the next Bread Drop
summary-note-hint = Up to 500 characters. Leave out customer details.
summary-note-length = Shorten the note to 500 characters.
summary-invalid = Enter whole numbers from zero up to the number left for each product.
summary-status = Close ordering and wait until baking starts to record leftovers.
summary-unfinished = Check that ordering has closed, baking has started and you have recorded the results of every batch.
summary-paying = A customer can still pay. Wait until the payment arrives or the hold expires before finishing this Bread Drop.
summary-finish = Finish Bread Drop
summary-finish-text = Save your changes first. Finishing locks the schedule, range, extras and batches. You can still update pickups, leftovers and the note. Uncollected orders stay open.
summary-metrics = Sales and ordering
summary-measure = Measure
summary-result = Result
summary-net = Sales after refunds
summary-submissions = Checkout submissions
summary-stock = Stock conflicts
summary-completed = Paid web orders / web orders created
summary-attempts = Payment attempts
summary-failures = Failed attempts
summary-expired = Expired holds
summary-sold-out = Opening to sellout
summary-minutes = { $minutes } min
summary-repeat = Returning customers / known customers
summary-saved = Paid orders that chose to save the donation
summary-interventions = Staff interventions
summary-metrics-hint = Checkout counts online payments only. An order can have several attempts. Sellout excludes temporary holds. Returning customers have an order on an earlier bake date. Both counts exclude erased customers and cancelled or refunded orders. Staff interventions count manual orders, pickup changes, undone pickups, cancellations and refund requests.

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
pickup-list-remaining = Only show orders waiting for pickup
pickup-list-date = Pickup date
pickup-list-day-link = Pickups across Bread Drops
pickup-list-no-remaining = No orders waiting for pickup.
pickup-check-pending = { $product } · Allergen approval pending. Ask the baker before handing it out.
pickup-check-batch = { $product } · { $code } may differ. Check the batch code and allergens with the baker before handing it out.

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
