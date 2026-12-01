staff-signed-in-as = You’re logged in as
staff-role-owner = owner
staff-role-baker = baker
staff-role-counter = counter
staff-logout = Log out
staff-not-allowed-title = No access
staff-not-allowed-text = This account doesn’t belong to a staff member. Ask the owner to add you.
staff-forbidden-title = No access
staff-forbidden-text = Your role doesn’t give access to this page. Ask the owner if you need it.
staff-unavailable-title = Login isn’t available yet
staff-unavailable-text = Staff login isn’t available yet.
staff-dev-login-title = Developer login
staff-dev-login-text = For local testing only. You log in as the staff member with this number, without a password.
staff-dev-login-id = Staff member number
staff-dev-login-submit = Log in
staff-login-failed-title = Login failed
staff-login-failed-text = Your login attempt expired or isn’t valid. Try again.
staff-login-down-title = Login isn’t working right now
staff-login-down-text = Staff login is down for a moment. Try again in a few minutes.

# Back office: shared
staff-nav-label = Back office
staff-nav-compact = Compact menu
staff-nav-bake-days = Bread Drops
staff-nav-orders = Orders
staff-nav-products = Products
staff-nav-locations = Pickup locations
staff-nav-charities = Charities
staff-nav-customers = Customers
staff-nav-settings = Settings
form-save = Save
form-yes = Yes
form-no = No
form-has-errors = Not everything is filled in correctly. Check the fields below.
form-error-money = Enter an amount, for example 6.50.
form-error-count = Enter a whole number, 0 or more.
form-error-time = Enter a time, for example 11:00.
form-error-date = Enter a date.
form-error-datetime = Enter a date and time.

# Back office: products (F10)
products-caption = All products
products-empty-title = No products yet
products-empty-text = Add your first bread.
product-new = New product
product-name = Name
product-description = Description
product-price = Price incl. VAT
product-price-hint = For pay what you want, this is the suggested amount.
product-vat = VAT
product-pwyw-legend = Pay what you want
product-pwyw = Customer chooses the price
product-min-price-hint = Only needed for pay what you want.
product-min-price = Lowest price
product-max-price = Highest price
product-unit-weight = Weight each (grams)
product-sold-online = In the webshop
product-active = Active
product-allergens = Allergens
product-allergens-hint = Tick what’s in it. After every change, someone must approve the allergens again.
product-ingredient-text = Ingredients
product-ingredient-text-hint = As on the label. Put allergens in capitals.
product-allergen-status = Allergens
product-approved = Approved
product-not-approved = Not approved. Allergens and ingredients only appear in the webshop once approved.
product-approved-by = Approved by { $name } on { $date } at { $time }.
product-approval-cleared-recipe = No longer approved: the recipe changed. Check the allergens and ingredients and approve them again.
product-approval-cleared-ingredient = No longer approved: the allergens or label name of an ingredient in the recipe changed. Check and approve again.
product-approve-link = Review and approve allergens
product-recheck = You changed the allergens or ingredients. Approve them again before they appear in the webshop.
product-error-name = Give the product a name.
product-error-vat = Choose 9% or 21% VAT.
product-error-pwyw = The lowest price must be above €0, and the price between the lowest and highest price.
product-error-price-high = That’s more than { $max }. Did you mean an amount with a decimal point, like 4.50?
product-error-weight = Enter the weight in grams, more than 0.
approve-title = Approve allergens
approve-intro = You’re approving exactly this. After that, customers see it in the webshop.
approve-no-allergens = Contains none of the 14 allergens.
approve-no-may-contain = No traces of allergens.
approve-no-ingredients = No ingredients entered yet.
approve-submit = Yes, this is correct
approve-changed = The allergens or the recipe just changed. Check everything below again before you approve.
approve-back = Back to the product
product-may-contain-kitchen = Traces of allergens apply to the whole kitchen, not per product.
products-description = What you sell, with price, allergens and whether it is in the webshop.
product-new-hint = A name and the weight. You fill in the rest afterwards; everything is saved straight away.
product-unit-weight-hint = It goes on the label, so there is no default.
product-create = Add
product-delete = Delete product
product-deleted = Product deleted.
product-delete-in-use = Can’t delete: a Bread Drop, order, batch or poll uses this product. Untick Active instead.
product-chip-not-approved = Not approved
product-chip-inactive = Inactive
product-chip-offline = Not in the webshop
product-subtitle-weight = { $grams } g
product-approval-title = Allergen approval
product-costing-link = Cost price and margin
kitchen-may-contain-link = Traces of allergens in the kitchen
kitchen-may-contain-title = Traces of allergens in the kitchen
kitchen-may-contain-intro = Allergens we use in the kitchen, but not in every product. Every product shows this list as “may contain traces of”, except what’s already in it.
kitchen-may-contain-hint = After every change, someone must approve the list again.
kitchen-may-contain-unapproved = The kitchen’s traces of allergens aren’t approved yet. Until then, nobody can order in the webshop.
kitchen-may-contain-approve-intro = You’re approving exactly this list. After that, customers see it on every product.
kitchen-may-contain-changed = The list just changed. Check it again before you approve.
kitchen-may-contain-back = Back to the products

# Back office: charities (F4g)
charities-caption = All charities
charities-empty-title = No charities yet
charities-empty-text = Add the first charity.
charity-new = New charity
charity-name = Name
charity-description = Short description
charity-url = Website
charity-url-hint = The full address, with https://
charity-iban = IBAN for transfers
charity-anbi = ANBI number (RSIN)
charity-status = Status
charity-active = Active
charity-archived = Archived
charity-is-archived = This charity is archived. Customers can no longer choose it. Earlier Bread Drops and totals are kept.
charity-archive = Archive
charity-archive-ask = Archive? Customers and new Bread Drops can then no longer choose it. Bread Drops that already have it, and all totals, are kept.
charity-restore = Restore
charities-description = The causes a Bread Drop gives to, with their bank details for transfers.
charity-new-hint = A name and the website. You fill in the rest afterwards; everything is saved straight away.
charity-create = Add
charity-error-name = Give the charity a name.
charity-error-url = Enter the web address, starting with https://

# Back office: pickup locations (F4a)
locations-caption = All pickup locations
locations-empty-title = No pickup locations yet
locations-empty-text = Add the place where customers pick up their bread.
location-new = New pickup location
location-name = Name
location-address = Address
location-notes = Notes
location-error-name = Give the location a name.
location-error-address = Enter the address.
locations-description = Where customers pick up their bread, with the default pickup windows.
location-new-hint = A name and the address. You fill in the rest afterwards; everything is saved straight away.
location-create = Add
location-delete = Delete pickup location
location-deleted = Pickup location deleted.
location-delete-in-use = Can’t delete: a Bread Drop uses this pickup location.
windows-caption = Pickup windows
windows-intro = A new Bread Drop gets these pickup slots and order deadline. You can still change them per Bread Drop.
windows-empty-title = No pickup windows yet
windows-empty-text = Without a pickup window, you can’t plan a webshop Bread Drop here.
window-new = New pickup window
window-heading = Pickup window at { $location }
window-weekday = Day
window-time = Pickup slot
window-starts = From
window-ends = Until
window-deadline = Order deadline
window-deadline-rule = { $days } days before at { $time }
window-days-before = Order deadline: days before pickup
window-days-before-hint = For example 2: for Saturday, ordering closes on Thursday.
window-deadline-time = Order deadline: time
window-back = Back to the location
window-error-weekday = Choose a day.
window-error-order = The pickup slot must end after it starts.
window-error-days = Enter a number of days from 0 to 28.

# Back office: Bread Drops (F1, F1a, F3, F4c)
days-caption = Upcoming Bread Drops
days-description = Plan Bread Drops and see their pickup location, status and charity.
days-empty-title = No Bread Drops planned yet
days-empty-text = Plan your first Bread Drop.
day-heading = Bread Drop { $date }
day-new = New Bread Drop
day-new-intro = The pickup slots and order deadline come from the location’s pickup windows. You can then change them per Bread Drop.
day-create = Create Bread Drop
day-date = Date
day-location = Pickup location
day-status = Status
day-kind = Type
day-charity = Charity
day-charity-hint = Choose nothing for a normal sale without a charity. This can’t change after the first order.
day-no-charity = Normal sale
day-online = Webshop
day-production-only = Production only
day-production-only-label = Production only, not in the webshop
day-status-draft = Draft
day-status-open = Open for orders
day-status-closed = Closed
day-status-cancelled = Cancelled
day-status-done = Done
day-repeated = { $n ->
    [one] 1 Bread Drop created.
   *[other] { $n } Bread Drops created.
}
day-final = This Bread Drop is done or cancelled. You can’t change it any more.
day-slots = Pickup slots
day-no-slots = No pickup slots: this Bread Drop is for production only.
slot-date = Date
slot-add = Add pickup slot
slot-orders = { $n ->
    [one] 1 order
   *[other] { $n } orders
}
slot-move = Move pickup slot
slot-move-text = { $n ->
    [one] There’s already 1 order for this pickup slot.
   *[other] There are already { $n } orders for this pickup slot.
} Let those customers know the time is changing: they get an email with the new pickup slot.
slot-move-confirm = Move and email customers
slot-remove = Remove pickup slot
# $slot: 11:00–12:00, De Proef
slot-remove-text = The pickup slot { $slot } will be removed from this Bread Drop.
slot-error-order = The pickup slot must end after it starts.
# $time: 05:00
slot-error-before-bake = The pickup slot can’t start before baking starts, at { $time } on the bake date.
slot-error-past = This pickup slot would already be over. Choose a time still to come.
slot-error-confirm = Orders have come in for this pickup slot in the meantime. Check if you still want to move it.
slot-error-has-orders = There are orders for this pickup slot. Move the pickup slot or move the orders first.
day-schedule = Times
day-menu-publish = Show menu from
day-menu-publish-hint = Leave empty if the menu isn’t fixed yet.
day-opens = Ordering opens
day-opens-hint = Leave empty to open it yourself with the button above.
day-cutoff = Order deadline
day-moment = { $date } at { $time }
day-lead-time-warning-sourdough = Note: the order deadline ({ $cutoff }) is later than the starter allows. Set the deadline no later than { $latest }.
day-charity-dropped = The original Bread Drop’s charity is archived and wasn’t copied. Choose a charity below, or leave it a normal sale.
day-open = Open ordering
day-open-text = Ordering now opens for { $date }. Customers can order until the order deadline.
day-close = Close ordering
day-close-text = Ordering now closes for { $date }. Customers can’t order after that, not even before the order deadline.
day-close-production = Close Bread Drop
day-close-production-text = { $date } will be closed. You can no longer set times or range for orders; extra production stays possible.
day-copy-title = Copy
day-copy-date = Copy to date
day-copy-hint = Times, pickup slots and range are copied. Extra production isn’t.
day-copy = Copy
day-repeat-weeks = Repeat weekly, number of weeks
day-repeat-hint = Makes a copy on the same day in each of the coming weeks (1 to 52).
day-repeat = Repeat
day-error-location = Choose a pickup location.
day-error-no-window = This location has no active pickup window on { $weekday }. Add a pickup window first, or choose production only.
day-error-date-taken = There’s already a Bread Drop on { $date } at this pickup location.
day-error-charity-unknown = Choose a charity from the list.
day-error-charity-archived = This charity is archived. Choose another charity.
day-error-orders-exist = This Bread Drop already has orders. The charity can no longer change.
day-error-final = This Bread Drop is done or cancelled. You can’t change it any more.
day-error-transition = That’s not possible in this Bread Drop’s current status.
day-error-production-only = A production-only Bread Drop never opens in the webshop.
day-error-deadline-passed = The order deadline has already passed. Set a later order deadline first.
day-error-not-baked = Baking hasn’t started yet.
day-error-deadline-missing = A webshop Bread Drop needs an order deadline.
day-error-opens-production-only = A production-only Bread Drop doesn’t open. Leave this empty.
day-error-opens-after-deadline = Ordering must open before the order deadline.
day-error-menu-after-deadline = The menu must be visible before the order deadline.
day-error-deadline-after-bake = The order deadline must be no later than { $time } on the bake date. That’s when baking starts.
day-error-production-only-open = Close ordering first before you make it a production-only Bread Drop.
day-error-weeks = Enter a number of weeks from 1 to 52.
day-error-no-pickup-slot = This Bread Drop has no pickup slot. Without a pickup slot it can’t go in the webshop.
range-title = Range
range-empty = No products for this Bread Drop yet.
range-product = Product
range-product-hint = Use the bottom row to add a product that isn’t in the range yet.
range-max-qty = Maximum number of this bread
range-max-qty-hint = Leave empty for no maximum.
range-add = Add to range
range-unlimited = unlimited
range-max-head = Maximum
range-ordered = Ordered
range-left = Left
range-actions = Actions
range-table-hint = Change a maximum and press Enter or click outside it; then it’s saved.
day-lists = Lists for this Bread Drop
range-remove = Remove from range
range-remove-confirm = Yes, remove from range
range-remove-text = { $product } will be removed from the range for { $date }. Customers can then no longer order it for this Bread Drop.
range-error-product = Choose a product.

# Back office: extra production (F7a)
extras-title = Extra production
extras-heading = Extra production for { $date }
extras-back = Back to the Bread Drop
extras-capacity = What still fits
extras-extra = Extra
extras-left = Left
extras-add-title = Add extra pieces
extras-add = Add
extra-row-heading = { $product }: { $purpose }
extra-qty = Quantity
extra-purpose = For
extra-note = Note
extra-purpose-freezer = Freezer
extra-purpose-sumup = Sales via SumUp
extra-purpose-samples = Tasting
extra-purpose-other = Other
extra-remove = Delete
extra-remove-confirm = Yes, delete
extra-remove-text = { $qty } × { $product } ({ $purpose }) is removed from production for { $date }. That space opens up again in the webshop.
extra-error-qty = Enter a quantity of 1 or more.
extra-error-purpose = Choose what the extra pieces are for.
extra-error-capacity = { $n ->
    [0] That doesn’t fit: no more of this product fits for this Bread Drop.
    [one] That doesn’t fit: only 1 more piece of this product fits for this Bread Drop.
   *[other] That doesn’t fit: only { $n } more pieces of this product fit for this Bread Drop.
}
extra-error-capacity-line = { $n ->
    [0] That doesn’t fit: no more of this product fits for this Bread Drop.
    [one] That doesn’t fit: this line can be at most 1 piece.
   *[other] That doesn’t fit: this line can be at most { $n } pieces.
}

# Back office: orders (F6)
staff-orders-days-caption = Bread Drops
staff-orders-description = The orders per Bread Drop, from four weeks back.
staff-orders-days-empty = There are no Bread Drops in this period.
staff-orders-day-heading = Orders for { $date }
staff-orders-back = Choose another Bread Drop
staff-orders-caption = Orders
staff-orders-filter-any = All
staff-orders-filter-location = Pickup location
staff-orders-empty-title = No orders
staff-orders-empty-text = No orders match your filter.
staff-order-heading = Order { $number }
staff-order-back = Back to the orders
staff-order-number = Order number
staff-order-customer = Customer
staff-order-email = Email
staff-order-phone = Phone
staff-order-pickup = Pickup slot
staff-order-pieces = Pieces
staff-order-total = Total
staff-order-status = Status
staff-order-status-pending_payment = Awaiting payment
staff-order-status-paid = Paid
staff-order-status-confirmed = Confirmed
staff-order-status-picked_up = Picked up
staff-order-status-cancelled = Cancelled
staff-order-status-refunded = Refunded
staff-order-lines-caption = Products
staff-order-product = Product
staff-order-qty = Quantity
staff-order-price = Price each
staff-order-payments-caption = Payments
staff-order-payment-reference = Reference
staff-order-payment-amount = Amount
staff-order-payment-ok = Received
staff-order-payment-refund-due = Still to refund
staff-order-payment-refunded = { $amount } refunded
staff-order-payment-refund-requested = Being refunded
staff-order-move = Other pickup slot
staff-order-move-save = Move
staff-order-picked-up = Picked up
staff-order-picked-up-text = Order { $number } from { $name } will be marked as picked up.
staff-order-cancel = Cancel order
staff-order-cancel-text = Order { $number } from { $name } will be cancelled. The customer gets an email.
staff-order-cancel-paid-text = Order { $number } from { $name } will be cancelled. We refund { $amount } via Mollie and the customer gets an email.
staff-order-refunds-caption = Refunds
staff-order-refund-requested = Not sent yet
staff-order-refund-done = Sent to Mollie
staff-order-refund-failed = Failed
staff-order-refund-retry = Resend refund
staff-order-refund-retry-text = We ask Mollie again to refund { $amount } for order { $number }.
staff-order-error-status = That’s no longer possible: this order’s status has changed in the meantime.
staff-order-error-day = This Bread Drop is done or cancelled, so this order can no longer change.
staff-order-error-slot = Choose a pickup slot for this Bread Drop.
staff-order-error-slot-full = This pickup slot is full. Choose another.
staff-order-error-invoiced = This order has already been invoiced, so the pickup slot can no longer change.
staff-order-history-caption = History
staff-order-history-when = When
staff-order-history-who = Who
staff-order-history-what = What
staff-order-actor-customer = Customer
staff-order-actor-system = System
staff-order-action-created = Ordered
staff-order-action-paid = Paid
staff-order-action-payment_refused = Payment declined
staff-order-action-payment_status = Payment status updated
staff-order-action-hold_expired = Expired without payment
staff-order-action-cancelled = Cancelled
staff-order-action-picked_up = Picked up
staff-order-action-picked_up_undone = Pickup undone
staff-order-action-pickup_moved = Pickup slot changed
staff-order-action-invoiced = Invoiced
staff-order-action-refund_done = Refund sent
staff-order-action-refund_failed = Refund failed
staff-orders-cancel-day = Cancel Bread Drop
staff-day-cancel-sick = Cancel Bread Drop (sick)
staff-sick-day-heading = Cancel the Bread Drop of { $date }
staff-sick-day-orders = Orders we cancel
staff-sick-day-refunds = Orders that get a refund
staff-sick-day-amount = Total to refund
staff-sick-day-warning = The Bread Drop closes and every open order is cancelled. Paid orders are refunded via Mollie, and every customer gets an email with your message. You can’t undo this.
staff-sick-day-message = Your message to customers
staff-sick-day-message-hint = This goes in the email to every customer.
staff-sick-day-confirm = Cancel Bread Drop
staff-sick-day-error-message = Write a message for your customers.
staff-sick-day-error-done = This Bread Drop is already done, so you can’t call it off any more.
staff-sick-day-cancelled = This Bread Drop is called off. All orders are cancelled and the customers get an email.
staff-sick-day-open-refunds = Refunds that haven’t gone through yet
staff-sick-day-retry = Resend refunds
staff-sick-day-retry-text = We ask Mollie again to send the refunds above. Anything already sent isn’t sent twice.
staff-sick-day-all-done = All refunds have been sent to Mollie.
staff-sick-day-invoiced = These orders are already invoiced and stay as they are: { $numbers }. The customer still gets the email. Adjust the invoice yourself.

# Production list (F7) and pickup list (F8) screens
# $date: Saturday 5 December 2026
lists-production-heading = Production list for { $date }
lists-pickup-heading = Pickup list for { $date }
lists-needs-heading = Shopping list for { $date }
lists-pdf = Open PDF
lists-back-day = Back to the Bread Drop
lists-back-orders = Back to the orders
lists-undo = Not picked up after all

# Report screens (F11, F11b, F11c, F11e)
reports-title = Reports
reports-back = Back to the reports
reports-from = From
reports-to = Up to and including
reports-per = Per
reports-per-day = Day
reports-per-month = Month
reports-per-quarter = Quarter
reports-show = Show
reports-csv = Download as CSV
reports-empty = No data in this period.
reports-amount = Amount
reports-cost = Item
reports-error-date = Enter a valid date.
reports-error-order = The end date is before the start date.
reports-sales-title = Sales by VAT rate
reports-pwyw-title = Pay what you want
# $orders: order numbers, comma separated
reports-estimated = Partly refunded across both VAT rates, split by estimate: { $orders }.
reports-donations-title = Donations
reports-donations-drops-title = Donations per Bread Drop
reports-donations-charities-title = Donations per charity
reports-donations-drops-chart = Donated per Bread Drop
reports-donations-charity-chart = { $charity }: donated per period
reports-contribution-title = Your contribution
reports-contribution-total = What you pay so the charity gets everything
reports-contribution-drops = Per Bread Drop
reports-contribution-charities = Per charity
reports-fees = Mollie fees
reports-ingredients = Ingredients
reports-drop-costs = Other costs
reports-covered = Your contribution
reports-saved-charity = Held, no charity yet
# $amount: €0.38
reports-per-euro = For every €1 the charity got, you paid { $amount }.
reports-unknown-fees = { $n ->
    [one] The Mollie fees for 1 order aren’t known yet, so your contribution is too low.
   *[other] The Mollie fees for { $n } orders aren’t known yet, so your contribution is too low.
}
reports-missing-estimates = No cost price known for: { $products }. So the ingredients count too low.
reports-cost-title = Add costs for a Bread Drop
reports-cost-no-days = There are no Bread Drops with a charity in this period.
reports-cost-day = Bread Drop
reports-cost-kind = Type
reports-cost-packaging = Packaging
reports-cost-energy = Energy
reports-cost-other = Other
reports-cost-note = Note
reports-cost-add = Add costs
reports-error-cost = Enter an amount above zero, for example 2.50.
reports-error-cost-day = Choose a Bread Drop with a charity.
reports-error-cost-kind = Choose a type of cost.
reports-payouts-title = Payouts to charities
reports-payouts-intro = A charity gets everything customers paid, minus refunds. Still to transfer covers Bread Drops up to and including the end date.
reports-payouts-back = Back to the payouts
reports-payout-heading = Payout to { $charity }
reports-payout-facts = Donations in this period
reports-net = Net
reports-corrections = Corrections
reports-nothing-due = Nothing is left to transfer.
reports-transfer-title = Record transfer
reports-transfer-amount-hint = Exactly the amount still to transfer.
reports-transfer-date = Transfer date
reports-transfer-reference = Description or reference
reports-transfers = Transfers
reports-no-transfers = No transfers yet.
# $due: €13.00
reports-error-amount = The amount to transfer now is { $due }.
reports-error-amount-format = Enter an amount, for example 12.50.
reports-error-reference = Enter the transfer’s description or reference.
reports-error-period = The period of this transfer isn’t right. Choose the period again and try again.

# A customer's data request: export or erase (F12, ADR 0031).
staff-customers-intro = Is a customer asking for their data, or to erase it? Find the customer by email address.
staff-customers-email = Email address
staff-customers-search = Search
staff-customers-caption = Customer found
staff-customers-name = Name
staff-customers-orders = Orders
staff-customers-none-title = No customer found
staff-customers-none-text = Nobody ordered with this email address, or the customer was already erased.
staff-customers-export = Download data (JSON)
staff-customers-erase = Erase customer
staff-customers-erase-text = Name, email address and phone number are wiped and the customer is logged out. Orders and donations stay, without a name. The customer gets a confirmation email. You can’t undo this.
staff-customers-erase-confirm = Yes, erase this customer
staff-customers-erased = The customer has been erased.
staff-customers-refused-open = This customer still has an order to be paid or picked up. Erase the customer after pickup.
staff-customers-refused-business = This is a business customer. Their details are on invoices and aren’t erased here.

# Back office: company settings
settings-title = Settings
settings-public-donations-title = Donations page
settings-public-donations-intro = On the donations page, anyone can see how much was raised per Bread Drop and per charity, without names or single amounts. Turn it on when you’re ready; a link then also appears at the bottom of the site.
settings-public-donations = Show donations page on the site
settings-public-donations-view = View the donations page
settings-import-provider-title = Recipe import
settings-import-provider-intro = Which model reads recipe photos, unless you pick another when you import. Claude and Gemini are outside services; they only get the photos, never customer data.
settings-import-provider = Default model for recipe import
settings-import-provider-hint = The import page only offers models that are set up on the server.
settings-import-provider-error = Choose one of the models.
settings-import-provider-local = Local model
settings-import-provider-local2 = Second model server
settings-import-provider-claude = Claude
settings-import-provider-gemini = Gemini
settings-import-provider-not-set-up = (not set up)
# Search above a list (F24)
search-label = Search
search-submit = Search
search-none = Nothing found for “{ $q }”
search-none-text = Try another word, or clear the search box.
search-count = { $n ->
    [0] Nothing found
    [one] 1 found
   *[other] { $n } found
}
