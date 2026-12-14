# Back office: batches per bake day (F14a)
batches-title = Batches
# $date: zaterdag 5 december 2026
batches-heading = Batches voor { $date }
batches-back = Terug naar de Bread Drop
batches-caption = Batches van deze Bread Drop
batches-empty-title = Nog geen batches
batches-empty-text = Start hieronder een batch met de hand.
batches-mix-heading = Eén batch { $recipe }
batches-mix-total = Voor alle resterende stuks samen heb je { $kg } kg deeg nodig, zonder extra deeg voor deegverlies.
batches-mix-hint = Verlaag de aantallen om het deeg over meerdere batches te verdelen. Vul 0 in om een maat over te slaan.
batches-mix-size = { $product } ({ $grams } g per stuk) · nog { $n } stuks
batches-mix-start = Eén batch starten
batches-mix-count = Vul een heel getal van 0 tot en met { $max } in.
batches-mix-empty = Vul minstens één stuk in om een batch te starten.
batches-mix-stale = De planning is gewijzigd. Controleer de nieuwe aantallen en gewichten voordat je nog een batch start.
batches-manual-title = Batch met de hand starten
batches-prefill = Batch invullen
batches-manual-product = Product
batches-manual-pieces = Aantal stuks
batches-manual-start = Batch starten
batches-manual-error-product = Kies een product met een recept.
batches-manual-error-pieces = Vul een aantal stuks in van 1 tot 100.000.
batches-manual-error-recipe = Dit product heeft geen recept met regels in gebruik, of geen deeggewicht per stuk.

batch-code = Code
batch-recipe = Recept
batch-pieces = Stuks
batch-dough = Deeg
batch-shaping = Te vormen stuks
batch-output-size = { $product } ({ $grams } g per stuk)
batch-labels-size = { $product } ({ $grams } g netto)
batch-labels-size-id = { $product } ({ $grams } g netto) · #{ $id }
batch-net-dough = Netto deeg
batch-status = Status
batch-status-planned = Gepland
batch-status-adjusted = Aangepast
batch-status-mixed = Gemengd
batch-status-baked = Gebakken
# $name: Desembrood, $n: 3
batch-recipe-version = { $name } versie { $n }
# $kg is preformatted: 12,5
batch-kg = { $kg } kg
# $code: 261205-2
batch-heading = Batch { $code }
batch-back = Alle batches van deze Bread Drop
batch-facts = Over deze batch
batch-recipe-oven = Oventemperaturen volgens recept
batch-recipe-oven-temperatures = Verwarm voor op { $preheat } °C. Bak op { $bake } °C.
# $grams is preformatted: 9.000
batch-lines-caption = Regels voor { $grams } g deeg
batch-line = Ingrediënt
batch-line-base = Recept
batch-line-actual = Deze batch
batch-line-grams = Gram
# $name: Water
batch-line-changed = { $name } (aangepast)
batch-line-added = { $name } (toegevoegd)
batch-line-none = —
# $name: Desem, $n: 2
batch-sub = { $name } versie { $n }
batch-totals-caption = Per ingrediënt
# Alles al opgemaakt: $net 10.800, $pieces 12 ($n is hetzelfde getal), $pct 1,5, $total 10.962
batch-dough-loss = { $net } g voor { $n ->
    [one] 1 stuk
   *[other] { $pieces } stuks
} + { $pct }% verlies = { $total } g
batch-builds-caption = Voordegen om aan te maken
batch-build-preferment = Voordeeg
batch-build-build = Aanmaken
batch-build-use = In dit deeg
batch-build-keep = Overhouden
batch-builds-note = Het deeg krijgt precies wat de regels zeggen; wat je overhoudt komt erbovenop. Maak een vaste extra hoeveelheid één keer per Bread Drop aan, ook als meer batches hetzelfde voordeeg gebruiken.
batch-no-lines = Alle regels staan op 0%. Er valt niets af te wegen.
batch-adjust-title = Aanpassen
batch-adjust-hint = Pas percentages en stuks aan; de grammen rekenen meteen mee. 0% laat een regel weg.
# $name: Water
batch-line-pct = { $name } in %
# $product: Desem wit
batch-output-pieces = { $product }: stuks
batch-reason = Reden
batch-reason-hint = Niet verplicht. Bijvoorbeeld: deze bloem neemt minder water op.
batch-error-pct = Vul een percentage in van 0 tot 1000, bijvoorbeeld 72,5.
batch-error-pieces = Vul een aantal stuks in van 0 tot 100.000.
batch-error-reason = Houd de reden korter dan 200 tekens.
batch-add-title = Ingrediënt toevoegen
batch-add-ingredient = Ingrediënt
batch-add-pct = Percentage
batch-add = Toevoegen
batch-add-error-ingredient = Kies een ingrediënt.
batch-add-error-pct = Vul een percentage in van meer dan 0 tot 1000.
batch-add-error-full = Deze batch heeft al het maximale aantal regels.
# $name: Tarwebloem, $pct: 100%
batch-flour-option = { $name } ({ $pct })
batch-add-from = Haal het van
batch-add-from-none = Niets: komt erbij
batch-add-from-hint = Voor een bloem: verlaag deze bloem met hetzelfde percentage, zodat de bloem op 100% blijft.
batch-add-error-from = Alleen een bloem kan zijn deel van een andere bloem halen.
# $name: Tarwebloem, $pct: 10%
batch-add-error-short = { $name } heeft maar { $pct }. Kies een lager percentage of een andere bloem.
batch-health-caption = Deegcontrole
batch-health-figure = Cijfer
batch-health-same = Gelijk
batch-health-main-flour = Bloem hoofddeeg
batch-health-total-flour = Totaal bloem incl. desem/voordeeg
batch-health-hydration = Hydratatie
batch-health-salt-main = Zout, % van bloem hoofddeeg
batch-health-salt-all = Zout, % van alle bloem incl. desem
# $pct: 120%
batch-flour-over = De bloem in deze batch is samen { $pct }, niet 100%. Elke andere regel is een percentage van 100% bloem en het deeggewicht blijft gelijk, dus dit deeg is droger en minder zout dan de percentages zeggen. Laat het zo als je dat wilt, of laat één bloem het teveel inleveren.
# $pct: 90%
batch-flour-under = De bloem in deze batch is samen { $pct }, niet 100%. Elke andere regel is een percentage van 100% bloem en het deeggewicht blijft gelijk, dus dit deeg is natter en zouter dan de percentages zeggen. Laat het zo als je dat wilt, of laat één bloem het verschil aanvullen.
batch-flour-from = Bloem die verandert
batch-flour-from-hint = Alleen deze bloem verandert, zodat de bloem weer samen 100% is.
batch-flour-fix = Bloem naar 100%
batch-flour-choose = Kies een bloem uit deze batch.
# $name: Roggemeel, $pct: 10%
batch-flour-short = { $name } heeft maar { $pct }. Kies een andere bloem, of pas de regels zelf aan.
batch-fine-note = Regels onder 20 g staan op 0,1 g: weeg ze op een fijne weegschaal. Het deeggewicht hierboven blijft het totaal.
batch-mix = Gemengd
# $code: 261205-2
batch-mix-text = Na het mengen liggen de regels en stuks van batch { $code } vast. Je kunt ze daarna niet meer aanpassen.
batch-mix-saved = Je bevestigt de opgeslagen aantallen van { $pieces }. Sla wijzigingen eerst op.
batch-mix-confirm = Ja, gemengd
batch-locked = Deze batch is gemengd. De regels en stuks liggen vast.
batch-actuals-title = Na het bakken
batch-actuals-hint = Vul per product in hoeveel stuks uit de oven kwamen en hoeveel daarvan afval zijn.
# $product: Desem wit
batch-actual-pieces = { $product }: gebakken stuks
batch-actual-waste = { $product }: waarvan afval
batch-error-waste = Afval kan niet meer zijn dan de gebakken stuks.
batch-error-stale-counts = Iemand heeft deze batch gewijzigd. Controleer de nieuwe aantallen voordat je opnieuw opslaat.
batch-error-empty = Zet minstens één regel op meer dan 0%.
batch-error-not-mixed = Deze batch is nog niet gemengd. Na het mengen vul je de gebakken stuks in.
# $product: Desem wit, $n: 4
batches-unbatched = { $n ->
    [one] 1 stuk { $product } zit nog niet in een batch.
   *[other] { $n } stuks { $product } zitten nog niet in een batch.
}

# Product form: dough per piece, for batches (F14a)
product-dough-weight = Deeg per stuk (gram)
product-dough-weight-hint = Nodig voor batches. Leeg of 0 als het product geen deeg heeft.
product-error-dough-weight = Vul het deeggewicht in gram in, van 0 tot 1.000.000.

# Batch page: save the batch's formula as the next recipe version (F14b)
batch-promote-title = Nieuwe receptversie
batch-promote-hint = Bevalt deze aanpassing? Sla de regels van deze batch op als de volgende versie van het recept. Die wordt een concept; je neemt hem zelf in gebruik.
batch-promote = Opslaan als nieuwe receptversie
# $n: 4
batch-promoted = Opgeslagen als versie { $n } van het recept.
batch-promoted-link = Naar de receptversie
batch-promote-unchanged = Deze batch is gelijk aan het recept. Er is niets om op te slaan.
# $n: 4
batch-promote-draft-exists = Er is al een concept: versie { $n }. Zet dat eerst vast of pas het aan.
# Version notes of a version saved from a batch. $code: 261205-2, $n: 3
batch-promote-note = Opgeslagen uit batch { $code } (gemaakt met versie { $n }).
batch-promote-reasons = Redenen voor de aanpassing:

# Batch page: the bake record (F14a, ADR 0072)
batch-record-title = Bakverslag
batch-record-hint = Meet de deegtemperatuur direct na het mengen. Elk veld wordt apart opgeslagen, ook na het bakken.
batch-record-dough-temp = Eindtemperatuur van het deeg (FDT, °C)
batch-record-water-temp = Watertemperatuur (°C)
batch-record-room-temp = Ruimtetemperatuur (°C)
# $temp: 21,5
batch-record-room-hint = Het logboek heeft { $temp } °C in de keuken die dag.
batch-record-bulk = Bulkrijs
batch-record-bulk-hours = Bulkrijs: uren
batch-record-bulk-minutes = Bulkrijs: minuten
batch-record-oven = Oven
batch-record-oven-hint = Temperatuur, stoom, tijd.
batch-record-result = Resultaat
batch-record-result-good = Goed
batch-record-result-okay = Redelijk
batch-record-result-poor = Matig
batch-record-next-time = Volgende keer
batch-record-next-time-hint = Wat je anders doet. Je ziet het bij de volgende batch van dit recept.
batch-record-notes = Notities
batch-record-error-temp = Vul een temperatuur in van -5 tot 60 °C, zoals 24,5.
batch-record-error-bulk = Vul uren en minuten (0 tot 59) in, tot 72 uur.
# $n: 200
batch-record-error-long = Houd het bij { $n } tekens.
batch-record-warm-dough = Boven de 40 °C: klopt dat?
# $temp: 25,5
batch-record-temp = { $temp } °C
# $h: 4, $m: 05
batch-record-bulk-time = { $h }:{ $m } u
# "Last time" at the top of a batch page. $code: 261205-2, $date: za 5 dec
batch-last-title = Vorige keer: batch { $code }, { $date }
batch-last-dough-temp = Eindtemperatuur van het deeg (FDT)
batch-last-bulk = Bulkrijs
batch-last-result = Resultaat
batch-last-next-time = Volgende keer
batch-last-link = Open die batch

# Batch page: the water temperature helper (ADR 0072)
batch-water-title = Watertemperatuur
batch-water-hint = Bereken hoe warm het water moet zijn om na het mengen de gewenste deegtemperatuur te bereiken. Hier wordt niets opgeslagen.
batch-water-target = Gewenste deegtemperatuur (DDT, °C)
batch-water-target-hint = Van het recept, of anders uit Instellingen.
batch-water-room = Ruimtetemperatuur (°C)
batch-water-flour = Meeltemperatuur (°C)
batch-water-preferment = Temperatuur voordeeg (°C)
batch-water-same-as-room = Leeg: zelfde als de ruimte.
batch-water-friction = Wrijving (°C)
batch-water-friction-hint = Wat de menger toevoegt; 0 als je met de hand mengt. Uit Instellingen.
batch-water-work-out = Uitrekenen
# $temp: 31
batch-water-result = Gebruik water van { $temp } °C.
# $factor: 3, $target: 25, $parts: 21 + 21 + 24 + 0, $water: 9
batch-water-how = { $factor } × { $target } − ({ $parts }) = { $water }
batch-water-ice = Zo koud wordt kraanwater niet: gebruik ijswater, of koel het meel.
batch-water-too-hot = Zulk heet water schaadt het zuurdesem, dus zo haal je de temperatuur niet. Verwarm het meel of de ruimte, of mik lager en geef de bulkrijs meer tijd.
batch-water-use = Gebruik dit
batch-water-room-needed = Vul de ruimtetemperatuur in om de watertemperatuur te zien.
# $field: Ruimtetemperatuur (°C), $error: Vul een temperatuur in van -5 tot 60 °C, zoals 24,5.
batch-water-field-error = { $field }: { $error }
batch-water-error-target = Vul een temperatuur in van 15 tot 35 °C.
batch-water-error-friction = Vul een getal in van 0 tot 30.
