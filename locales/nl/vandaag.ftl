# Vandaag, the back-office home (F25, ADR 0057).
vandaag-title = Vandaag
vandaag-stages = Bread Drops deze week
vandaag-finished = Afgerond
vandaag-review = Bekijk het resultaat
vandaag-plan = Controleer of alles klaar is
vandaag-missed = Geplande opening gemist
vandaag-stage-details = Bekijk de Bread Drop
vandaag-selling = Bestellen kan
vandaag-needs = Controleer de ingrediënten
vandaag-prepare = Deeg voorbereiden en mengen
vandaag-baking = Bakken en afronden
vandaag-attention = { $n ->
    [0] Niets dringends
    [one] 1 ding vraagt aandacht
   *[other] { $n } dingen vragen aandacht
}
vandaag-tiles-label = Wat aandacht vraagt

vandaag-allergens-label = Allergenen
vandaag-allergens-text = { $n ->
    [0] Alle producten zijn goedgekeurd.
    [one] product wacht op goedkeuring van allergenen.
   *[other] producten wachten op goedkeuring van allergenen.
}
vandaag-allergens-action = Naar producten

vandaag-labels-label = Etiketten
vandaag-labels-text = { $n ->
    [0] Geen etiketten geblokkeerd.
    [one] etiket geblokkeerd in de batches van deze Bread Drop.
   *[other] etiketten geblokkeerd in de batches van deze Bread Drop.
}
vandaag-labels-action = Naar batches

vandaag-costing-label = Kostprijs
vandaag-costing-text = { $recipe } zonder recept, { $cost } zonder bekende kostprijs.
vandaag-costing-action = Naar kostprijzen

vandaag-deadline-label = Bestel-deadline
vandaag-not-ready = Bread Drop { $drop } is nog niet klaar om te openen: { $n ->
    [one] één ding
   *[other] { $n } dingen
} om eerst te regelen.
vandaag-not-ready-link = Bekijk wat er moet
vandaag-deadline-text = Tot { $date } { $time }, voor de Bread Drop van { $drop }.
vandaag-deadline-action = Naar de Bread Drop
vandaag-deadline-none-value = –
vandaag-deadline-none = Geen bestel-deadline gepland.
vandaag-deadline-none-action = Naar Bread Drops
vandaag-countdown-days = { $days } d { $hours } u
vandaag-countdown-hours = { $hours } u { $minutes } min
vandaag-countdown-minutes = { $minutes } min

vandaag-invoices-label = Te factureren
vandaag-invoices-text = { $n ->
    [0] Geen bestellingen op rekening open.
    [one] bestelling op rekening, samen { $total }.
   *[other] bestellingen op rekening, samen { $total }.
}
vandaag-invoices-action = Naar zakelijke klanten

vandaag-drop-heading = Bread Drop { $date }
vandaag-drop-heading-none = Bread Drop
vandaag-drop-today = Vandaag
vandaag-drop-none = Er staat geen Bread Drop gepland.
vandaag-drop-empty = Nog niets besteld of gepland.
vandaag-drop-links = Bij deze Bread Drop
vandaag-drop-production = Productielijst
vandaag-drop-batches = Batches
vandaag-drop-pickup = Afhaallijst
vandaag-pickups = Vandaag ophalen
vandaag-drop-legend-made = Bruikbaar
vandaag-drop-legend-busy = In een batch
vandaag-progress-summary = { $made } / { $target }
vandaag-progress-detail = besteld { $ordered } · extra { $extras } · in batch { $busy }
vandaag-progress-described = { $made } van { $target } bruikbaar, { $busy } in een batch
vandaag-yield = { $baked } gebakken · { $rejected } afgekeurd · { $usable } bruikbaar
vandaag-short-orders = { $pieces } tekort voor bestellingen
vandaag-short-extras = { $pieces } tekort voor extra productie

vandaag-note-title = Notitie voor het logboek
vandaag-note-label = Notitie
vandaag-note-hint = Geen namen van klanten.
vandaag-note-temp = Keukentemperatuur (°C)
vandaag-note-humidity = Luchtvochtigheid (%)
vandaag-note-submit = Opslaan
vandaag-note-empty = Schrijf een notitie of vul een meting in.
vandaag-note-too-long = Een notitie is hooguit 2000 tekens.
vandaag-note-invalid = Deze notitie bevat een teken dat niet kan.
vandaag-note-temp-invalid = Vul een temperatuur in van 0 tot 50, met hooguit één decimaal.
vandaag-note-humidity-invalid = Vul een heel getal in van 0 tot 100.
vandaag-notes-title = Vandaag in het logboek
vandaag-notes-none = Nog geen notities vandaag.
vandaag-note-temp-value = { $temp } °C
vandaag-note-humidity-value = { $humidity }%
vandaag-note-byline = { $name }, { $time }
vandaag-note-removed-author = Verwijderde medewerker
vandaag-margin-label = Marge
vandaag-margin-text = { $negative } negatief, { $thin } dun.
vandaag-margin-action = Naar marges
vandaag-refunds-title = Terug te betalen
vandaag-refunds-intro = Geld dat terug moet naar een klant. Open de bestelling om het terug te betalen of het opnieuw te proberen.
vandaag-refunds-caption = Terug te betalen
vandaag-refunds-order = Bestelling
vandaag-refunds-amount = Bedrag
vandaag-refunds-why = Waarom
vandaag-refunds-state = Stand
vandaag-refunds-waiting = Wacht al
vandaag-refunds-cancelled = Terugbetaling van een geannuleerde bestelling.
vandaag-refunds-state-due = Nog niet terugbetaald
vandaag-refunds-state-failed = Terugbetaling mislukt
vandaag-refunds-state-failed-error = Terugbetaling mislukt: { $error }
vandaag-refunds-state-unsent = Terugbetaling niet verstuurd
vandaag-refunds-age-minutes = { $minutes } min
vandaag-refunds-age-hours = { $hours } u
vandaag-refunds-age-days = { $days } d
