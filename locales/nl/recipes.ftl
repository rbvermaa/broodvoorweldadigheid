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
recipe-footer-dough = Deeg
recipe-add-label = + Ingrediënt
recipe-add-hint = Typ een naam en kies uit de lijst. Vul gram of procent in.
recipe-add-submit = Toevoegen
recipe-add-new = Nieuw ingrediënt '{ $name }' toevoegen
recipe-add-new-submit = Maken en toevoegen
recipe-add-error-choose = Kies een ingrediënt of recept uit de lijst, of maak een nieuw ingrediënt.
recipe-add-error-first-pct = Vul voor de eerste regel een percentage in.
recipe-line-error-grams = Vul een heel aantal gram in boven 0.
recipe-error-frozen = Deze versie staat vast en verandert niet meer. Bewerk een nieuwe versie.
recipe-edit-new-version = Nieuwe versie bewerken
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
