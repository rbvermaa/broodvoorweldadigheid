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
