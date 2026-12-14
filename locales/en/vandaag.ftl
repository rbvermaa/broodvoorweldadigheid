# Today, the back-office home (F25, ADR 0057).
vandaag-title = Today
vandaag-stages = Bread Drops this week
vandaag-finished = Finished
vandaag-review = Review the Bread Drop
vandaag-plan = Check readiness
vandaag-missed = Scheduled opening missed
vandaag-stage-details = View the Bread Drop
vandaag-selling = Taking orders
vandaag-needs = Check ingredients
vandaag-prepare = Prepare dough and mix
vandaag-baking = Bake and close
vandaag-attention = { $n ->
    [0] Nothing urgent
    [one] 1 thing needs attention
   *[other] { $n } things need attention
}
vandaag-tiles-label = What needs attention

vandaag-allergens-label = Allergens
vandaag-allergens-text = { $n ->
    [0] All products are approved.
    [one] product awaiting allergen approval.
   *[other] products awaiting allergen approval.
}
vandaag-allergens-action = Go to products

vandaag-labels-label = Labels
vandaag-labels-text = { $n ->
    [0] No labels blocked.
    [one] label blocked in this Bread Drop’s batches.
   *[other] labels blocked in this Bread Drop’s batches.
}
vandaag-labels-action = Go to batches

vandaag-costing-label = Cost price
vandaag-costing-text = { $recipe } without a recipe, { $cost } without a known cost price.
vandaag-costing-action = Go to cost prices

vandaag-deadline-label = Order deadline
vandaag-not-ready = Bread Drop { $drop } isn’t ready to open: { $n ->
    [one] one thing
   *[other] { $n } things
} to fix first.
vandaag-not-ready-link = See what to fix
vandaag-deadline-text = Until { $date } at { $time }, for the Bread Drop on { $drop }.
vandaag-deadline-action = Go to the Bread Drop
vandaag-deadline-none-value = –
vandaag-deadline-none = No order deadline planned.
vandaag-deadline-none-action = Go to Bread Drops
vandaag-countdown-days = { $days } d { $hours } h
vandaag-countdown-hours = { $hours } h { $minutes } min
vandaag-countdown-minutes = { $minutes } min

vandaag-invoices-label = To invoice
vandaag-invoices-text = { $n ->
    [0] No open orders on account.
    [one] order on account, { $total } in total.
   *[other] orders on account, { $total } in total.
}
vandaag-invoices-action = Go to business customers

vandaag-drop-heading = Bread Drop { $date }
vandaag-drop-heading-none = Bread Drop
vandaag-drop-today = Today
vandaag-drop-none = No Bread Drop planned.
vandaag-drop-empty = Nothing ordered or planned yet.
vandaag-drop-links = For this Bread Drop
vandaag-drop-production = Production list
vandaag-drop-batches = Batches
vandaag-drop-pickup = Pickup list
vandaag-pickups = Today’s pickups
vandaag-drop-legend-made = Usable
vandaag-drop-legend-busy = In a batch
vandaag-progress-summary = { $made } / { $target }
vandaag-progress-detail = ordered { $ordered } · extra { $extras } · in batch { $busy }
vandaag-progress-described = { $made } of { $target } usable, { $busy } in a batch
vandaag-yield = { $baked } baked · { $rejected } rejected · { $usable } usable
vandaag-short-orders = Short for orders by { $pieces }
vandaag-short-extras = Short for extras by { $pieces }

vandaag-note-title = Note for the journal
vandaag-note-label = Note
vandaag-note-hint = No customer names.
vandaag-note-temp = Kitchen temperature (°C)
vandaag-note-humidity = Humidity (%)
vandaag-note-submit = Save
vandaag-note-empty = Write a note or enter a reading.
vandaag-note-too-long = A note is 2000 characters at most.
vandaag-note-invalid = This note contains a character that isn’t allowed.
vandaag-note-temp-invalid = Enter a temperature from 0 to 50, with at most one decimal.
vandaag-note-humidity-invalid = Enter a whole number from 0 to 100.
vandaag-notes-title = Today in the journal
vandaag-notes-none = No notes today yet.
vandaag-note-temp-value = { $temp } °C
vandaag-note-humidity-value = { $humidity }%
vandaag-note-byline = { $name }, { $time }
vandaag-note-removed-author = Removed staff member
vandaag-margin-label = Margin
vandaag-margin-text = { $negative } negative, { $thin } thin.
vandaag-margin-action = Go to cost prices
vandaag-refunds-title = Refunds to do
vandaag-refunds-intro = Money that has to go back to a customer. Open the order to refund it or to try again.
vandaag-refunds-caption = Refunds to do
vandaag-refunds-order = Order
vandaag-refunds-amount = Amount
vandaag-refunds-why = Why
vandaag-refunds-state = State
vandaag-refunds-waiting = Waiting
vandaag-refunds-cancelled = Refund of a cancelled order.
vandaag-refunds-state-due = Not refunded yet
vandaag-refunds-state-failed = Refund failed
vandaag-refunds-state-failed-error = Refund failed: { $error }
vandaag-refunds-state-unsent = Refund not sent
vandaag-refunds-age-minutes = { $minutes } min
vandaag-refunds-age-hours = { $hours } h
vandaag-refunds-age-days = { $days } d
