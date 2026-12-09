# Logboek, the bake journal (F26, ADR 0058).
logboek-title = Logboek
logboek-description = Wat er per dag gebeurde, en wat je erbij opschreef.
logboek-today-link = Schrijf in het logboek van vandaag
logboek-empty-title = Nog niets in het logboek
logboek-empty-text = Batches, Bread Drops, prijzen en je notities komen hier per dag te staan.
logboek-older = Oudere maanden
logboek-newest = Naar de nieuwste maanden
# $month: the month name, $year: 2026
logboek-month = { $month } { $year }
logboek-day-notes = { $n ->
    [one] 1 notitie
   *[other] { $n } notities
}
logboek-day-events = { $n ->
    [one] 1 gebeurtenis
   *[other] { $n } gebeurtenissen
}

logboek-back = Logboek
logboek-today = Vandaag
logboek-yesterday = Gisteren
logboek-previous-day = Vorige dag
logboek-next-day = Volgende dag
logboek-days-label = Andere dagen
logboek-months-label = Andere maanden
logboek-day-quiet = Een rustige dag, voor zover de app weet. Schrijf op wat er gebeurde.
logboek-day-future = Deze dag moet nog komen. Het logboek vult zich als het zover is.
logboek-lines-title = Tijdlijn
logboek-scheduled = gepland
logboek-automatic = automatisch
logboek-note-kind = Notitie
logboek-note-edited = bewerkt
logboek-note-edit = Bewerken
logboek-note-edit-label = Notitie van { $time } bewerken
logboek-note-cancel = Annuleren
logboek-note-save = Opslaan
logboek-add-title = Notitie toevoegen
logboek-future-refused = Voor een dag die nog moet komen kun je geen notitie schrijven.
logboek-batch-link = Logboek van deze dag

# Activity lines. $code: batch code, $recipe and $product: names, $pieces: a list such
# as "12 Desem wit, 4 Spelt", $date: a short date.
logboek-event-drop-opened = Bread Drop van { $date } open voor bestellingen
logboek-event-drop-closed = Bestel-deadline van de Bread Drop van { $date }
logboek-event-drop-cancelled = Bread Drop van { $date } geannuleerd
logboek-event-drop-done = Bread Drop van { $date } afgerond
logboek-event-batch-started = Batch { $code } gestart: { $recipe }, { $pieces }
logboek-event-batch-mixed = Batch { $code } gemengd: { $recipe }
logboek-event-batch-baked = Batch { $code } gebakken: { $pieces }
# $detail: logboek-record-result and logboek-record-next-time, joined by "; ".
logboek-event-batch-recorded = Batch { $code } ({ $recipe }): { $detail }
# $result: good, okay or poor
logboek-record-result = { $result ->
    [good] goed gelukt
    [okay] redelijk gelukt
   *[poor] matig gelukt
}
logboek-record-next-time = volgende keer: { $text }
logboek-event-batch-label-approved = Etiketten van batch { $code } goedgekeurd
logboek-event-recipe-version-frozen = { $recipe } versie { $version } vastgezet
logboek-event-recipe-version-from-batch = { $recipe } versie { $version } gemaakt uit batch { $code }
logboek-event-recipe-version-in-use = { $recipe } versie { $version } in gebruik genomen
logboek-event-recipe-imported = { $recipe } geïmporteerd uit foto's
logboek-event-recipe-line-swapped = { $recipe } versie { $version }: { $from } vervangen door { $to }
logboek-swapped-sub = { $name } versie { $version }
logboek-event-ingredient-price-added = Nieuwe prijs voor { $ingredient }: { $price }, vanaf { $date }
logboek-event-ingredient-price-changed = Nieuwe prijs voor { $ingredient }, vanaf { $date }
logboek-event-product-approved = Allergenen van { $product } goedgekeurd
logboek-event-kitchen-may-contain-approved = Sporen van allergenen in de keuken goedgekeurd
logboek-unnamed-staff = Een medewerker
logboek-event-staff-signed-in = { $staff } is ingelogd { $method ->
    [passkey] met een passkey
   *[email-link] met een inloglink
}
logboek-pieces = { $n } { $product }
logboek-pieces-waste = { $n } { $product } ({ $waste } weg)
