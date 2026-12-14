# Production list (F7) and pickup list (F8), on paper
production-title = Productielijst
production-product = Product
production-ordered = Besteld
production-extra-freezer = Vriezer
production-extra-sumup = SumUp
production-extra-samples = Proeverij
production-extra-spare = Reserve
production-extra-other = Overig
production-to-bake = Bakken
production-sum = Totaal
# $n is preformatted: 3
production-sliced = { $product } (waarvan { $n } snijden)
production-empty = Nog niets te bakken.

summary-title = Overzicht Bread Drop
summary-heading = Overzicht Bread Drop · { $date }
summary-products = Stuks per product
summary-date = Bakdatum
summary-previous = Laatste afgeronde Bread Drop per product
summary-counts = Bestellingen opgehaald · { $collected } — Nog op te halen · { $waiting }
summary-payments = Nog te betalen bestellingen · { $pending } — Bestellingen met een openstaande betaling of terugbetaling · { $unresolved }. Deze aantallen kunnen overlappen.
summary-extras = Extra
summary-baked = Gebakken
summary-waste = Afgekeurd
summary-usable = Bruikbaar
summary-collected = Opgehaald
summary-uncollected = Niet opgehaald
summary-unassigned = Zonder bestemming
summary-capacity = Verkocht van aanbod
summary-waste-rate = Aandeel afgekeurd
summary-untracked = Niet vastgelegd
summary-unlimited = Onbeperkt
summary-check = Controleer aantallen
summary-na = —
summary-ratio = { $n } / { $total } ({ $percent }%)
summary-definition = Het verkochte aandeel vergelijkt bestelde stuks met de limiet na extra productie. Het afgekeurde aandeel gaat over alle gebakken stuks. Zonder bestemming zijn de bruikbare stuks na ophalen en vastgelegde bestemmingen. Een streepje betekent dat er geen percentage beschikbaar is.
summary-leftovers = Wat overbleef en notities
summary-leftovers-hint = Leg vast wat er met de overgebleven stuks is gebeurd. Houd niet opgehaalde bestellingen apart tot je weet waar het brood heen ging. Dit verandert de ophaallijst en vriezeretiketten niet.
summary-left = { $product } · { $left } over
summary-freezer = Ingevroren
summary-counter = Los verkocht
summary-given = Weggegeven
summary-discarded = Weggegooid
summary-note = Notitie voor de volgende Bread Drop
summary-note-hint = Maximaal 500 tekens. Laat klantgegevens weg.
summary-note-length = Kort de notitie in tot 500 tekens.
summary-invalid = Vul per product hele getallen in van nul tot het aantal dat over is.
summary-status = Sluit het bestellen en wacht tot de start van het bakken.
summary-unfinished = Controleer of het bestellen is gesloten, het bakken is begonnen en de resultaten van elke batch vastliggen.
summary-paying = Er kan nog een betaling binnenkomen. Wacht tot de betaling binnen is of de reservering verloopt voordat je deze Bread Drop afrondt.
summary-finish = Bread Drop afronden
summary-finish-text = Sla eerst je wijzigingen op. Na het afronden liggen planning, aanbod, extra productie en batches vast. Ophalen, bestemmingen en de notitie kun je nog bijwerken. Niet opgehaalde bestellingen blijven open.
summary-metrics = Verkoop en bestellen
summary-measure = Onderdeel
summary-result = Resultaat
summary-net = Verkoop na terugbetalingen
summary-submissions = Bestelpogingen
summary-stock = Voorraadtekorten
summary-completed = Betaalde webbestellingen / aangemaakte webbestellingen
summary-attempts = Betaalpogingen
summary-failures = Mislukte pogingen
summary-expired = Verlopen reserveringen
summary-sold-out = Van opening tot uitverkocht
summary-minutes = { $minutes } min
summary-repeat = Terugkerende klanten / bekende klanten
summary-saved = Betaalde bestellingen met keuze voor later doneren
summary-interventions = Ingrepen van medewerkers
summary-metrics-hint = Bestelpogingen tellen alleen online betalingen. Een bestelling kan meerdere betaalpogingen hebben. Tijdelijke reserveringen tellen niet mee bij uitverkocht. Terugkerende klanten bestelden al voor een eerdere bakdatum. Beide aantallen laten gewiste klanten, annuleringen en terugbetaalde bestellingen weg. Ingrepen omvatten handmatige bestellingen, verplaatsingen, ongedaan gemaakt ophalen, annuleringen en aangevraagde terugbetalingen.

pickup-list-title = Ophaallijst
# $day: za 31 okt, $range: 11:00–12:00, $location: De Proef
pickup-list-slot = { $day }, { $range } · { $location }
pickup-list-number = Bestelling
pickup-list-customer = Naam
pickup-list-items = Producten
pickup-list-status = Status
pickup-list-done = Opgehaald
pickup-list-empty = Geen bestellingen.
# $qty is preformatted: 2
pickup-list-line = { $qty }× { $product }
pickup-list-line-sliced = { $qty }× { $product }, gesneden
pickup-list-note = Opmerking: { $note }
pickup-list-status-paid = Betaald
pickup-list-status-confirmed = Bevestigd
pickup-list-status-on-account = Op rekening
pickup-list-status-picked-up = Opgehaald
# $done and $total are preformatted: 12, 30
pickup-list-progress = { $done } van { $total } opgehaald
pickup-list-search-clear = Zoekopdracht wissen
pickup-list-remaining = Alleen bestellingen die nog niet zijn opgehaald
pickup-list-date = Ophaaldatum
pickup-list-day-link = Ophalen voor alle Bread Drops
pickup-list-no-remaining = Er staan geen bestellingen meer klaar om op te halen.
pickup-check-pending = { $product } · De allergenen zijn nog niet goedgekeurd. Vraag de bakker om hulp voordat je dit meegeeft.
pickup-check-batch = { $product } · { $code } kan afwijken. Controleer de batchcode en allergenen met de bakker voordat je dit meegeeft.

# Ingredient needs (F15), on screen, on paper and as CSV
needs-title = Boodschappenlijst
needs-basis-recipes = Berekend uit de receptversies die in gebruik zijn, voor bestellingen en extra productie.
needs-basis-batches = Berekend uit de batches van deze Bread Drop. Stuks die nog niet in een batch zitten, tellen mee met de receptversie die in gebruik is.
needs-ingredient = Ingrediënt
needs-amount = Hoeveelheid
needs-sum = Totaal
needs-empty = Nog niets nodig.
needs-doughs = Degen
needs-recipe = Recept
needs-products = Producten
# $recipe: Desem, $version: 3
needs-dough-name = { $recipe } (versie { $version })
# $code: 261031-2, $recipe: Desem, $version: 3
needs-dough-batch = Batch { $code }: { $recipe } (versie { $version })
# $pieces is preformatted: 12
needs-dough-product = { $pieces }× { $product }
# $net en $total zijn gewichten (10,800 kg), $pieces is al opgemaakt (12), $n hetzelfde getal, $pct: 1,5
needs-dough-loss = { $net } voor { $n ->
    [one] 1 stuk
   *[other] { $pieces } stuks
} + { $pct }% verlies = { $total }
needs-dough-loss-column = Met deegverlies
# $starter: een ingrediënt, Desem
needs-starter-water = Water voor { $starter }
# $flour en $total zijn gewichten (928 g, 1,856 kg), $starter een ingrediënt
needs-starter-flour = inclusief { $flour } voor { $total } { $starter }
needs-starter-column = Voor desems
needs-builds = Voordegen om aan te maken
needs-builds-intro = Maak de eerste hoeveelheid aan. De degen gebruiken de tweede en de derde houd je over. In de boodschappenlijst zit ook wat je overhoudt.
needs-build-preferment = Voordeeg
needs-build-build = Aanmaken
needs-build-use = In het deeg
needs-build-keep = Overhouden
needs-missing = Geen recept
needs-missing-intro = Deze producten tellen niet mee in de boodschappenlijst.
needs-product = Product
needs-pieces = Stuks
needs-reason = Waarom
needs-reason-no-recipe = geen recept
needs-reason-no-version = geen versie in gebruik
needs-reason-empty = recept zonder regels of percentages
needs-reason-no-dough-weight = geen deeggewicht per stuk
# $amount is preformatted: 850 or 12,345
needs-grams = { $amount } g
needs-kilograms = { $amount } kg
needs-csv-grams = Gram
# $product: Granola, $pieces: 12, $reason: geen recept
needs-csv-missing = Niet meegeteld ({ $reason }): { $product }, { $pieces } stuks
