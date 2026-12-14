# Back office: ingredients and recipes (F14)
staff-nav-ingredients = Ingrediënten
staff-nav-recipes = Recepten

ingredients-caption = Alle ingrediënten
ingredients-empty-title = Nog geen ingrediënten
ingredients-empty-text = Voeg eerst je bloem, water en zout toe.
ingredient-new = Nieuw ingrediënt
ingredient-name = Naam
ingredient-label-name = Naam op het etiket
ingredient-label-name-hint = Zoals in de ingrediëntenlijst, met allergenen in hoofdletters. Leeg laten als het de naam is.
ingredient-role = Telt als
ingredient-role-hint = Bloem, water en desem bepalen de hydratatie en het totaal aan bloem.
ingredient-role-flour = Bloem
ingredient-role-water = Water
ingredient-role-other = Overig
ingredient-role-starter = Desem/starter
ingredient-hydration = Hydratatie desem (%)
ingredient-hydration-hint = Alleen voor desem/starter: gram water per 100 gram bloem. 100 is evenveel bloem als water.
ingredient-error-hydration = Vul de hydratatie van de desem in, van 0 tot 500, bijvoorbeeld 100.
ingredient-starter-flour = Gevoed met
ingredient-starter-flour-hint = De bloem waarmee je deze desem voedt. De boodschappenlijst koopt dan zijn bloem en water, en de kostprijs rekent met die bloem. Het deeg weegt nog steeds de desem.
ingredient-error-starter-flour = Kies een bloem, of laat het leeg.
ingredient-error-role-starter-flour = Een desem wordt met deze bloem gevoed. Kies eerst een andere bloem voor die desem.
# $flour: een ingrediënt, $allergens: een lijst zoals Gluten (rogge)
ingredient-starter-flour-allergens = { $flour } bevat { $allergens }, en dat staat niet bij deze desem. Controleer de allergenen van de desem.
ingredient-supplier = Leverancier
ingredient-allergens = Allergenen
ingredient-allergens-hint = Vink aan wat erin zit.
ingredient-allergens-none = Geen
ingredient-error-name = Geef het ingrediënt een naam.
ingredient-error-duplicate = Er is al een ingrediënt met deze naam.
ingredient-error-role = Kies wat het ingrediënt is.

recipes-caption = Alle recepten
recipes-empty-title = Nog geen recepten
recipes-empty-text = Maak een recept en koppel het aan je producten.
recipe-new = Nieuw recept
recipe-name = Naam
recipe-kind = Soort
recipe-kind-dough = Deeg
recipe-kind-preferment = Voordeeg
recipe-kind-soaker = Weekmengsel
recipe-kind-filling = Vulling
recipe-kind-topping = Topping
recipe-dough-weight = Deeg per stuk (gram)
recipe-dough-weight-hint = Het recept opent op dit gewicht, en een nieuw product ervan begint ermee. Leeg: 700 g.
recipe-dough-weight-error = Vul een heel aantal gram in, van 1 tot 1.000.000, of laat het leeg.
recipe-dough-loss = Deegverlies (%)
recipe-dough-loss-hint = Alleen voor dit recept, van 0 tot 10. Leeg: het deegverlies van de bakkerij uit Instellingen. Nieuwe batches nemen het over; batches die er al zijn veranderen niet.
recipe-dough-loss-error = Vul een percentage in van 0 tot 10, met hooguit één decimaal, of laat het leeg.
recipe-dough-target = Gewenste deegtemperatuur (DDT, °C)
recipe-dough-target-hint = Vul de temperatuur in die je na het mengen wilt bereiken, van 15 tot 35 °C. Laat het veld leeg om de standaardwaarde uit Instellingen te gebruiken. De batchpagina berekent hiermee de watertemperatuur.
recipe-dough-target-error = Vul een temperatuur in van 15 tot 35 °C, of laat het leeg.
recipe-preheat-temp = Voorverwarmtemperatuur (°C)
recipe-preheat-temp-hint = Laat dit veld leeg om voor te verwarmen op de baktemperatuur.
recipe-bake-temp = Baktemperatuur (°C)
recipe-bake-temp-hint = Laat dit veld leeg om te bakken op de voorverwarmtemperatuur. Laat beide velden leeg om geen oventemperaturen op de batchpagina te tonen.
recipe-oven-temp-error = Vul een heel getal in van 1 tot 500 °C, of laat het veld leeg.
recipe-build-extra = Extra aanmaken
recipe-build-extra-hint = Wat je aanmaakt boven op wat de degen gebruiken, om als starter over te houden: gram (100) of een percentage van wat de degen gebruiken (10%). Het telt één keer per Bread Drop. Het deeg zelf verandert niet. Leeg: niets extra.
recipe-build-extra-error = Vul gram in van 1 tot 100.000, of een percentage van 0,1% tot 100% met hooguit één decimaal, of laat het leeg.
recipe-current = Versie in gebruik
recipe-products = Producten
recipe-error-name = Geef het recept een naam.
recipe-error-duplicate = Er is al een recept met deze naam.
recipe-error-kind = Kies een soort.
recipe-label-heading = Op het etiket
recipe-label-mode = Op het etiket van producten met dit recept erin
recipe-label-mode-kind = Volgens de soort
recipe-label-mode-compound = Als samengesteld ingrediënt
recipe-label-mode-merged = Ingrediënten los in de lijst
recipe-label-mode-hint = Volgens de soort staat een vulling of topping er als samengesteld ingrediënt, bijvoorbeeld 'vulling (suiker, kaneel, boter)'. Een deeg, voordeeg of weekmengsel gaat op in de lijst.
recipe-label-name = Naam als samengesteld ingrediënt
recipe-label-name-hint = Bijvoorbeeld 'vulling'. Laat je het leeg, dan is het de naam van het recept.
recipe-label-now-compound = Nu: samengesteld ingrediënt '{ $name }'.
recipe-label-now-merged = Nu: ingrediënten los in de lijst.
recipe-label-clears = Verander je dit, dan moeten producten met dit recept erin hun allergenen opnieuw laten goedkeuren.
recipe-error-label-name = Gebruik hoogstens 80 tekens.
recipe-versions = Versies
recipe-version = Versie
recipe-version-number = Versie { $n }
recipe-version-title = { $name }, versie { $n }
recipe-status = Status
recipe-draft = Concept
recipe-frozen-on = Vastgezet op { $date }
recipe-in-use = In gebruik
recipe-new-version = Nieuwe versie
recipe-products-none = Nog geen producten met dit recept.
recipe-link-product = Product koppelen
recipe-link = Koppelen
recipe-unlink = Ontkoppelen
recipe-new-product = Product maken van dit recept

recipe-draft-info = Dit is een concept. Je kunt het nog aanpassen.
recipe-frozen-info = Deze versie is vastgezet op { $date }. Als je haar aanpast, wordt dat een nieuwe versie.
recipe-edit = Aanpassen
recipe-freeze = Vastzetten
recipe-freeze-confirm = Ja, vastzetten
recipe-freeze-text = Na het vastzetten verandert deze versie niet meer, en de recepten die erin zitten ook niet. Aanpassen maakt dan een nieuwe versie.
recipe-make-current = In gebruik nemen
recipe-hydration = Hydratatie
recipe-main-flour = Bloem hoofddeeg
recipe-total-flour = Totaal bloem incl. desem/voordeeg
recipe-prefermented-flour = Bloem in voordeeg
recipe-wholegrain = Volkoren
recipe-wholegrain-value = { $pct }% van de bloem
recipe-wholegrain-value-partial = { $pct }% van de bloem, zonder bloem uit desem
recipe-wholegrain-note = Op basis van de namen van de ingrediënten.
recipe-lead-time = Doorlooptijd
recipe-lead-time-value = { $hours } uur
recipe-lead-time-hint = Alleen ter informatie, bijvoorbeeld van desem tot bakken. De bestel-deadline hangt er niet van af.
recipe-notes = Notities
recipe-none = –
recipe-main-flour-off = De bloem in het hoofddeeg is samen { $pct } in plaats van 100%. Alle percentages gaan uit van deze bloem.
recipe-flour-off = Alle bloem samen is { $pct } in plaats van 100%. Dit recept heeft geen eigen bloem, dus de percentages gaan uit van de bloem in de desem en de recepten erin.
recipe-flour-rebalance = Bloem herverdelen naar 100%
recipe-flour-only = Dit is de enige bloem, dus die is altijd 100%. Pas de grammen aan om het deeg groter of kleiner te maken.
recipe-flour-too-high = De bloem is samen 100%, en elke andere bloem houdt minstens 0,001%. Deze bloem kan dus hoogstens { $max } zijn. Haal een bloem weg als je die niet meer wilt.
recipe-freeze-flour-off = Vastzetten kan nog niet: de eigen bloem van { $name } (versie { $n }) is samen { $pct } in plaats van 100%. Herverdeel die bloem eerst.
recipe-freeze-flour-open = Open { $name } (versie { $n })
recipe-freeze-flour-off-sub = Vastzetten kan nog niet: de eigen bloem van een recept hierin is samen { $pct } in plaats van 100%. Herverdeel die bloem eerst.
recipe-flour-draft-exists = Er is al een concept: versie { $n }. Herverdeel de bloem daar.
recipe-flour-open-draft = Open het concept (versie { $n })
recipe-flour-already-hundred = De bloem is al samen 100%.
recipe-no-lines = Dit recept heeft nog geen regels.
recipe-empty-sub = Een recept hierin heeft nog geen regels, dus de grammen zijn niet uit te rekenen.
recipe-weight = Deeggewicht (gram)
recipe-weight-error = Vul een heel aantal gram in, van 1 tot 1.000.000.
recipe-calculate = Uitrekenen
recipe-lines-caption = Recept voor { $grams } gram deeg
recipe-line-part = Ingrediënt of recept
recipe-line-pct = Bakkerspercentage
recipe-line-grams = Gram
recipe-edit-title = { $name }, versie { $n } aanpassen
recipe-edit-hint = Tik op de grammen of het percentage om het te wijzigen. Enter of Tab bewaart, Esc zet het terug. Percentages gaan uit van de bloem in het hoofddeeg; die is samen 100%.
recipe-sub-option = { $name } (versie { $n })
recipe-sub-option-draft = { $name } (versie { $n }, concept)
recipe-line-error-pct = Vul een percentage in boven 0 en tot 1000, bijvoorbeeld 2 of 0,5.
recipe-lead-time-error = Vul een heel aantal uur in, van 0 tot 168.
recipe-error-nesting = Een recept kan zichzelf niet bevatten, en recepten kunnen maar drie lagen diep in elkaar zitten.
recipe-error-lines = Een recept heeft hoogstens 60 regels.
recipe-error-line-gone = Een gekozen ingrediënt of recept bestaat niet meer. Kies opnieuw.
ingredient-error-role-frozen = Een vastgezette receptversie of een batch gebruikt dit ingrediënt. Wat het telt als kan daarom niet meer veranderen.
ingredient-error-hydration-frozen = Een vastgezette receptversie of een batch gebruikt deze desem. De hydratatie kan daarom niet meer veranderen.
recipe-starter-detail = Desem { $pct }
recipe-sub-hydration = Hydratatie { $pct }
recipe-warning-starter-hydration = Deze desem heeft geen hydratatie. Vul die in bij het ingrediënt.
recipe-starter-split = Waarvan uit desem: { $flour } g bloem en { $water } g water
recipe-error-kind-frozen = Een vastgezette receptversie gebruikt dit recept. De soort kan daarom niet meer veranderen.
recipe-pieces = Aantal stuks
recipe-pieces-hint = { $name }: { $grams } gram deeg per stuk.
recipe-pieces-product = Product
recipe-pieces-error = Vul een heel aantal stuks in, van 1 tot 10.000.
recipe-col-pct = %
recipe-cell-grams = Gram { $name }
recipe-cell-pct = Bakkerspercentage { $name }
recipe-remove = { $name } weghalen
recipe-toggle = Regels van { $name } tonen
recipe-warning-sub-draft = { $name } versie { $n } is nog een concept en kan nog veranderen.
recipe-warning-zero = Weegt 0 gram bij dit deeggewicht.
recipe-warning-under-tenth = Weegt minder dan 0,1 gram bij dit deeggewicht.
# A line above 0% that weighs less than 0.05 g
recipe-under-tenth = < 0,1
recipe-footer-dough = Deeg
recipe-add-label = + Ingrediënt
recipe-add-hint = Typ een naam en kies uit de lijst. Vul gram of procent in.
recipe-add-submit = Toevoegen
recipe-add-new = Nieuw ingrediënt '{ $name }' toevoegen
recipe-add-new-submit = Maken en toevoegen
recipe-add-error-choose = Kies een ingrediënt of recept uit de lijst, of maak een nieuw ingrediënt.
recipe-swap = { $name } wijzigen
recipe-swap-label = { $name } vervangen door
recipe-swap-hint = Typ een naam en kies uit de lijst. De regel houdt zijn percentage.
recipe-swap-submit = Vervangen
recipe-swap-error-choose = Kies een ingrediënt of recept uit de lijst om { $name } te vervangen.
recipe-add-error-first-pct = Vul voor de eerste regel een percentage in.
recipe-line-error-grams = Vul een heel aantal gram in boven 0.
recipe-error-frozen = Deze versie staat vast en verandert niet meer. Bewerk een nieuwe versie.
recipe-edit-new-version = Nieuwe versie bewerken
recipe-shown-in-use = Versie { $n }, in gebruik
recipe-shown-not-in-use = Er is nog geen versie in gebruik. Dit is de nieuwste versie.
recipe-shown-other-in-use = Versie { $n } is in gebruik, niet deze.
recipe-done = Klaar met aanpassen
recipe-details = Over deze versie
recipe-error-stale = Het recept is intussen veranderd, bijvoorbeeld in een ander scherm. Kijk het na en probeer het opnieuw.
ingredients-description = Alles wat in je recepten gaat, met allergenen en leverancier.
ingredient-new-hint = Een naam en wat het is. De rest vul je daarna in; alles wordt meteen bewaard.
ingredient-add = Toevoegen
ingredient-allergen-count = { $n ->
    [0] Geen allergenen
    [one] 1 allergeen
   *[other] { $n } allergenen
}
ingredient-derived-recipes = In recepten
ingredient-recipe-count = { $n ->
    [0] Geen recepten
    [one] 1 recept
   *[other] { $n } recepten
}
ingredient-derived-price = Prijs nu
ingredient-derived-price-value = { $kg } per kg · { $gram } per gram
ingredient-derived-no-price = Nog geen prijs
ingredient-derived-starter = 100 g desem
ingredient-derived-split = { $flour } g bloem + { $water } g water
ingredient-used-in-none = Nog in geen enkel recept.
ingredient-prices-link = Prijzen
ingredient-delete = Ingrediënt verwijderen
ingredient-deleted = Ingrediënt verwijderd.
ingredient-delete-refused = Verwijderen kan niet: { $reasons }.
ingredient-delete-in-use = { $n ->
    [one] het staat in 1 recept
   *[other] het staat in { $n } recepten
}
ingredient-delete-in-batches = een batch gebruikt het
ingredient-delete-has-prices = er zijn prijzen voor ingevoerd

# Receptpagina's die meteen bewaren (ADR 0056)
recipes-description = Je recepten in bakkerspercentages, met hun versies en de producten die ervan gemaakt worden.
recipe-new-hint = Een naam en de soort. De ingrediënten zet je daarna in versie 1; alles wordt meteen bewaard.
recipe-create = Toevoegen
recipe-error-label-mode = Kies hoe het recept op het etiket staat.
recipe-delete = Recept verwijderen
recipe-deleted = Recept verwijderd.
recipe-delete-refused = Verwijderen kan niet: { $reasons }.
# $names: productnamen, met komma's ertussen
recipe-delete-products = er worden producten van gemaakt ({ $names })
# $names: receptnamen, met komma's ertussen
recipe-delete-used-by = andere recepten gebruiken het ({ $names })
recipe-delete-frozen = { $n ->
    [one] het heeft een vastgezette versie
   *[other] het heeft { $n } vastgezette versies
}

# Recept importeren uit foto's (F20, ADR 0061)
import-title = Importeren uit foto's
import-description = Upload foto's of screenshots van één recept. Een model leest ze in een concept dat je controleert voordat er iets wordt opgeslagen.
import-empty-recipe = Leeg recept beginnen
import-photos = Foto's
import-photos-hint = 1 tot { $max } foto's van één recept, JPEG, PNG of WebP, elk hoogstens { $mb } MB. Op een telefoon kun je ze met de camera maken.
import-read = Foto's lezen
import-error-none = Kies minstens één foto.
import-error-too-many = Kies hoogstens { $max } foto's.
import-error-too-large = { $name } is groter dan { $mb } MB.
import-error-type = { $name } is geen JPEG-, PNG- of WebP-foto. Kies de foto op een iPhone opnieuw: hij gaat dan als JPEG.
import-error-upload = De foto's kwamen niet goed binnen. Probeer minder of kleinere foto's.
import-uploading = Foto's uploaden…
import-reading = Foto's lezen…
import-reading-hint = Dit duurt ongeveer een minuut. Je kunt deze pagina verlaten; het importeren gaat door.
import-failed = De foto's konden niet gelezen worden.
import-failed-reason = Reden: { $reason }
import-interrupted = de server stopte tijdens het lezen.
import-try-again = Opnieuw proberen
import-review = Concept controleren
import-review-hint = Er is nog niets opgeslagen. Controleer elke regel en maak dan het conceptrecept. Je kunt alles daarna nog aanpassen.
import-lines = Ingrediënten
import-line-ingredient = Ingrediënt
import-line-search = Zoek in het Engels of Nederlands
import-search-none = Geen resultaten. Je keuze blijft hetzelfde.
import-search-matches = Resultaten
import-line-new = Nieuw ingrediënt
import-line-name = Naam van het nieuwe ingrediënt
import-line-role = Telt als
import-line-hydration = Hydratatie (%)
import-line-grams = { $grams } g
import-line-read = Gelezen
import-line-warnings = Waarschuwingen
import-line-section = Onder “{ $section }”
import-line-left-out = Weggelaten: er is geen hoeveelheid om mee te rekenen. Voeg hem daarna toe in het recept.
import-total = Totaal zoals gelezen: { $grams } g
import-total-uncounted = { $n ->
    [one] 1 regel zonder gewicht telt niet mee.
   *[other] { $n } regels zonder gewicht tellen niet mee.
}
import-method = Werkwijze
import-notes = Notities
import-create = Conceptrecept maken
import-made = Deze import maakte al { $recipe }.
import-error-choose = Kies een ingrediënt.
import-error-hydration = Een nieuwe desem heeft een hydratatie nodig, van 0 tot 500.
import-error-duplicate-ingredient = Er is al een ingrediënt met deze naam. Kies het uit de lijst.
import-error-name-long = Gebruik hoogstens { $max } tekens.
import-error-name-twice = Deze import maakt al een nieuw ingrediënt met deze naam, maar met een andere rol of hydratatie. Maak ze gelijk, of verander een van de namen.
import-error-too-many-lines = Een recept heeft hoogstens { $max } regels.
import-error-method = De werkwijze is te lang.
import-warn-flour-rescaled = De bloem kwam uit op { $from }; hij is geschaald naar precies 100%.
import-warn-no-main-flour = Dit deel heeft geen bloem: de percentages zijn van de bloem in de desem, van de regel die op 100% staat, of delen van het gewicht.
import-warn-dough-weight-unreadable = Het deeggewicht was niet te lezen.
import-warn-dough-weight-ambiguous = Het deeggewicht kan duizenden of decimalen zijn. Controleer het.
import-warn-total-differs = De foto geeft { $printed } g in totaal, maar de regels zijn samen { $sum } g. De regels tellen. Vergelijk ze met de foto.
import-warn-amount-unreadable = De hoeveelheid was niet als getal te lezen.
import-warn-ambiguous-number = Het getal kan duizenden of decimalen zijn. Controleer het.
import-warn-not-a-weight = “{ $unit }” is geen gewicht. Voeg de grammen toe in het recept.
import-warn-no-pct = Geen percentage voor deze regel.
import-warn-pct-unreadable = Het percentage ernaast was niet te lezen.
import-warn-pct-differs = De foto zegt { $read }, de grammen geven { $computed }. De grammen tellen.
import-warn-pct-out-of-range = Het percentage is 0 of meer dan 1000%.
import-warn-no-match = Geen ingrediënt heeft deze naam, dus wordt een nieuw voorgesteld.
import-warn-ambiguous-match = Meer dan één ingrediënt past. Kies het juiste.
import-warn-similar-name = Gekoppeld op een naam die erop lijkt: { $name }. Controleer het.
import-warn-role-differs = Gelezen als { $read }, maar het ingrediënt telt als { $ingredient }.
import-warn-starter-no-hydration = De hydratatie van deze desem stond niet op de foto's.
import-warn-hydration-unreadable = De hydratatie was niet te lezen.
import-warn-hydration-differs = De foto zegt { $read } hydratatie; de desem heeft { $ingredient }.
import-warn-unresolved-reference = Deze regel gebruikt “{ $section }”, maar geen ander deel van het recept past. Hij blijft een ingrediënt.
import-warn-amount-not-measurable = Het recept geeft hier geen hoeveelheid die je kunt wegen, zoals een snufje, een handvol of een eigroot stuk. Vul de grammen in.
import-warn-section-no-weight = Het hoofdrecept kan geen hoeveelheid voor dit deel berekenen, waarschijnlijk omdat niet elke regel een gewicht heeft. Het wordt een los recept; je kunt het daarna aan het hoofdrecept toevoegen.
import-error-section-no-weight = Dit deel kan niet worden toegevoegd: het hoofdrecept kan de hoeveelheid niet berekenen. Vink het uit, of voeg het daarna aan het hoofdrecept toe.
import-warn-too-deep = De delen hier zitten meer dan drie lagen diep in elkaar, maar recepten kunnen maar drie lagen diep. Vink bij een deel “Toevoegen aan het hoofdrecept” uit, of koppel de delen daarna.
import-switch-hint = Of laat een ander model of andere app dezelfde foto’s lezen.
import-switch = Hiermee lezen
recipe-source = Bron
recipe-source-import = { $date } · { $who } · { $model }
recipe-source-photo = Foto { $n }: { $name }
recipe-source-weight = Bekijk op het gewicht van de foto ({ $grams } g)
import-no-model = Er is op deze server geen model ingesteld. Lees de foto's met de app van Claude of Gemini en plak het antwoord hier.
import-read-with = Lezen met
import-read-with-hint = Een model op de server leest zelf. Met een chat-app kopieer je een prompt, voeg je daar de foto's toe en plak je het antwoord terug.
import-read-with-model = { $name } ({ $model })
import-read-with-claude-app = Claude-app (kopiëren en plakken)
import-read-with-gemini-app = Gemini-app (kopiëren en plakken)
import-read-with-other-app = Andere chat-app (kopiëren en plakken)
import-error-read-with = Kies wie de foto's leest.
import-clip = Screenshots plakken
import-clip-hint = Kopieer een screenshot of foto, houd dan je vinger in dit vak en kies Plak. Op een computer druk je ergens op deze pagina op Cmd+V of Ctrl+V. Elke keer plakken voegt de volgende pagina toe.
import-clip-page = Pagina { $n }
import-clip-added = Pagina { $n } toegevoegd. Plak de volgende pagina, of lees de foto's.
import-clip-remove = Weghalen
import-clip-remove-all = Alles weghalen
import-clip-removed = Foto weggehaald.
import-clip-cleared = Alle foto's weggehaald.
import-clip-full = Je hebt { $max } foto's, het meeste voor één import. Haal er een weg om een andere toe te voegen.
import-clip-not-photo = Dat was geen foto. Kopieer een screenshot of foto en plak die hier.
import-clip-type = Alleen JPEG-, PNG- of WebP-foto's kunnen erbij. Kies deze foto met de knop voor bestanden: hij gaat dan als JPEG.
import-clip-too-large = Die foto is groter dan { $mb } MB.
import-paste-title = Lees de foto's in de chat-app
import-paste-step-prompt = 1. Kopieer deze prompt.
import-paste-step-app = 2. Open de chat-app, voeg dezelfde foto's toe en plak de prompt.
import-paste-step-answer = 3. Plak hier het hele antwoord.
import-paste-prompt = Prompt
import-copy-prompt = Prompt kopiëren
import-open-claude = Claude openen
import-open-gemini = Gemini openen
import-paste-answer = Antwoord uit de chat-app
import-paste-submit = Antwoord lezen
import-paste-fix = Plak dit bericht terug in de chat voor een verbeterd antwoord:
import-paste-fix-label = Bericht voor de chat
import-copy-fix = Bericht kopiëren
import-paste-too-large = Het antwoord is te lang.
import-paste-no-json = Er staat geen recept in het antwoord.
import-paste-bad-json = Het recept in het antwoord is niet te lezen: { $detail }
import-paste-invalid = Het recept in het antwoord is niet compleet: { $reason }
import-paste-more-than-one = Het antwoord bevatte meer dan één recept; het eerste staat hieronder.
import-line-sub = Deelrecept: { $recipe }
import-section-main = Hoofdrecept
import-section-add = Toevoegen aan het hoofdrecept
import-section-used-in = Gebruikt in { $recipes }.
import-warn-starter-hydration-assumed = Het recept geeft geen hydratatie voor deze desem. { $hydration } is ingevuld op basis van de naam. Controleer het.
import-warn-starter-from-section = Overgenomen als de desem uit “{ $section }”, met graan en hydratatie. Controleer het.
import-line-starter = Desem-ingrediënt uit “{ $section }”
import-starter-as = Gebruik dit deel als
import-starter-as-starter = Desem-ingrediënt
import-starter-as-recipe = Eigen recept
import-starter-computed = Berekend uit de bloem en het water hier: { $grain }, { $hydration } hydratatie.
import-starter-seed = De desem waarmee het gevoed wordt telt niet mee.
import-starter-grain = { $grain ->
    [rye] rogge
    [spelt] spelt
    [emmer] emmer
    [einkorn] eenkoorn
    [khorasan] khorasan
    [barley] gerst
    [oat] haver
    [buckwheat] boekweit
    [rice] rijst
    [maize] mais
    [millet] gierst
    [teff] teff
    [durum] durum
    [sorghum] sorghum
   *[wheat] tarwe
}
import-starter-grain-whole = volkoren { $grain }
import-starter-grain-unknown = graan niet duidelijk
import-starter-ingredient = Desem
import-starter-new = Nieuwe desem
import-starter-existing = { $name } ({ $hydration })
import-starter-name = Naam van de nieuwe desem

# Recipe page: the latest "Next time" note from a bake record (ADR 0072). $code: 261205-2
recipe-next-time = Volgende keer
recipe-next-time-from = Uit batch { $code }
