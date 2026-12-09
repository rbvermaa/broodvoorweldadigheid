# The journal (F26, ADR 0058).
logboek-title = Journal
logboek-description = What happened each day, and what you wrote down.
logboek-today-link = Write in today’s journal
logboek-empty-title = Nothing in the journal yet
logboek-empty-text = Batches, Bread Drops, prices and your notes will appear here by day.
logboek-older = Older months
logboek-newest = To the newest months
# $month: the month name, $year: 2026
logboek-month = { $month } { $year }
logboek-day-notes = { $n ->
    [one] 1 note
   *[other] { $n } notes
}
logboek-day-events = { $n ->
    [one] 1 event
   *[other] { $n } events
}

logboek-back = Journal
logboek-today = Today
logboek-yesterday = Yesterday
logboek-previous-day = Previous day
logboek-next-day = Next day
logboek-days-label = Other days
logboek-months-label = Other months
logboek-day-quiet = A quiet day, as far as the app knows. Write down what happened.
logboek-day-future = This day is still to come. The journal fills up when it gets here.
logboek-lines-title = Timeline
logboek-scheduled = scheduled
logboek-automatic = automatic
logboek-note-kind = Note
logboek-note-edited = edited
logboek-note-edit = Edit
logboek-note-edit-label = Edit note from { $time }
logboek-note-cancel = Cancel
logboek-note-save = Save
logboek-add-title = Add a note
logboek-future-refused = You can’t write a note for a day that is still to come.
logboek-batch-link = Journal for this day

# Activity lines. $code: batch code, $recipe and $product: names, $pieces: a list such
# as "12 Desem wit, 4 Spelt", $date: a short date.
logboek-event-drop-opened = Bread Drop of { $date } open for orders
logboek-event-drop-closed = Order deadline of the Bread Drop of { $date }
logboek-event-drop-cancelled = Bread Drop of { $date } cancelled
logboek-event-drop-done = Bread Drop of { $date } completed
logboek-event-batch-started = Batch { $code } started: { $recipe }, { $pieces }
logboek-event-batch-mixed = Batch { $code } mixed: { $recipe }
logboek-event-batch-baked = Batch { $code } baked: { $pieces }
# $detail: logboek-record-result and logboek-record-next-time, joined by "; ".
logboek-event-batch-recorded = Batch { $code } ({ $recipe }): { $detail }
# $result: good, okay or poor
logboek-record-result = { $result ->
    [good] turned out good
    [okay] turned out okay
   *[poor] turned out poor
}
logboek-record-next-time = next time: { $text }
logboek-event-batch-label-approved = Labels of batch { $code } approved
logboek-event-recipe-version-frozen = { $recipe } version { $version } frozen
logboek-event-recipe-version-from-batch = { $recipe } version { $version } made from batch { $code }
logboek-event-recipe-version-in-use = { $recipe } version { $version } put into use
logboek-event-recipe-imported = { $recipe } imported from photos
# $from and $to: an ingredient name, or logboek-swapped-sub for a sub-recipe.
logboek-event-recipe-line-swapped = { $recipe } version { $version }: { $from } swapped for { $to }
logboek-swapped-sub = { $name } version { $version }
logboek-event-ingredient-price-added = New price for { $ingredient }: { $price }, from { $date }
logboek-event-ingredient-price-changed = New price for { $ingredient }, from { $date }
logboek-event-product-approved = Allergens of { $product } approved
logboek-event-kitchen-may-contain-approved = Allergen traces in the kitchen approved
logboek-unnamed-staff = A staff member
# $staff: a staff member's name.
logboek-event-staff-signed-in = { $staff } signed in { $method ->
    [passkey] with a passkey
   *[email-link] with an email link
}
logboek-pieces = { $n } { $product }
logboek-pieces-waste = { $n } { $product } ({ $waste } wasted)
