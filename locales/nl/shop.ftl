# Webshop: drop calendar, menu, cart, checkout and order status (F1a, F4, F4b, F4c, F5)
drops-title = Bread Drops
drop-heading = Bread Drop { $date }
drops-intro = Hier zie je wanneer we bakken. Bestel voor de bestel-deadline en haal je brood op tijdens het ophaalmoment.
drops-empty-title = Nog geen Bread Drops gepland
drops-empty-text = Kijk binnenkort nog eens.
drops-ical = Zet de Bread Drops in je agenda
drop-status-open = Open
drop-status-sold-out = Uitverkocht
drop-status-closed = Gesloten
drop-status-cancelled = Gaat niet door
drop-label-pickup = Ophalen
drop-label-order-until = Bestellen tot
drop-label-order-from = Bestellen vanaf
drop-label-deadline = Bestel-deadline
drop-label-charity = Goed doel
# $when: short date and time, such as "do 10 dec 20:00"
drop-opens-from = bestellen kan vanaf { $when }
drop-order-button = Bestellen
home-drops-title = Komende Bread Drops
drop-menu = Menu
drop-menu-later = Het menu volgt nog.
drop-state-planned = Bestellen kan nog niet voor deze Bread Drop.
# $when: short date and time, such as "ma 7 dec 09:00"
drop-state-opens = Bestellen kan vanaf { $when }.
drop-state-deadline-passed = De bestel-deadline is voorbij. Bestellen kan niet meer voor deze Bread Drop.
drop-state-closed = Bestellen kan niet meer voor deze Bread Drop.
drop-state-sold-out = Deze Bread Drop is uitverkocht.
drop-state-cancelled = Deze Bread Drop gaat niet door.
# $date: short date, such as "za 19 dec"
drop-next-open = Bestellen kan nu voor de Bread Drop van { $date }.
drop-next-upcoming = De volgende Bread Drop is op { $date }.
drop-back = Alle Bread Drops
cart-product = Product
cart-remove = Weghalen: { $product }
cart-sliced = { $product } gesneden
cart-sliced-save = Opslaan
cart-added = In je mandje gedaan.
cart-removed = Uit je mandje gehaald.
cart-updated = Je mandje is bijgewerkt.
cart-unchanged = Dit zat al zo in je mandje.
cart-replaced = Je mandje had brood van een andere Bread Drop. Dat hebben we eruit gehaald.
cart-error-qty = Kies een aantal van 0 tot en met { $max }.
cart-error-price = Vul een bedrag in, zoals 4,50.
cart-error-price-low = Kies minstens { $min }.
cart-error-price-high = Kies hoogstens { $max }.
cart-error-unavailable = Dit product kun je nu niet bestellen.
cart-line-unavailable = Niet meer beschikbaar
cart-error-closed = Bestellen kan niet meer voor deze Bread Drop.
cart-error-capacity = Er { $n ->
    [one] is er nog maar 1
   *[other] zijn er nog maar { $n }
} over.
# "Bestel hetzelfde": the last order as the basket of an open drop. $qty: pieces, $product: name
again-line = { $qty } × { $product }
# $lines: again-line items joined with commas
again-summary = Vorige keer bestelde je: { $lines }
again-hint = Je betaalt weer de prijs die je vorige keer koos. Kan dat niet meer, dan vullen we de richtprijs in. Je kunt alles nog aanpassen voordat je betaalt.
again-button = Bestel hetzelfde
again-filled = Je mandje is gevuld zoals vorige keer. Kijk het na en reken af.
again-nothing = Van je vorige bestelling kunnen we nu niets in je mandje doen.
again-not-baked = { $product } bakken we deze keer niet.
again-sold-out = { $product } is uitverkocht.
again-lowered = Van { $product } kun je er nu { $qty } bestellen. Dat aantal staat in je mandje.
# $was and $now: amounts, such as "€ 4,50"
again-price-changed = Je prijs voor { $product } van vorige keer ({ $was }) kan nu niet meer. We hebben de richtprijs van { $now } ingevuld.
# $reason: a cart-error message
again-refused = { $product }: { $reason }
product-pwyw-hint = Kies zelf je prijs, tussen { $min } en { $max }. Wij stellen { $suggested } voor.
checkout-title = Afrekenen
checkout-name = Naam
checkout-email = E-mailadres
checkout-email-hint = Hier sturen we je bevestiging naartoe.
checkout-phone = Telefoonnummer
checkout-phone-hint = Alleen voor als we je moeten bellen over je bestelling.
checkout-pickup = Wanneer haal je je bestelling op?
checkout-marketing = Mail me als er een nieuwe Bread Drop is
checkout-pay = Betaal { $amount }
checkout-pay-note = Op de volgende pagina betaal je veilig via Mollie, met { $methods }.
checkout-pay-unknown = Op de volgende pagina betaal je via Mollie.
checkout-pay-none = Voor dit bedrag is er nu geen betaalmethode beschikbaar. Pas je mandje aan of probeer het later opnieuw.
checkout-pay-methods = { $rest } of { $last }
payment-method-ideal = iDEAL
payment-method-wero = Wero
payment-method-creditcard = creditcard
payment-method-bancontact = Bancontact
checkout-remembered = We hebben je gegevens van de vorige keer ingevuld. Niet jij?
checkout-forget = Wis gegevens
checkout-pickup-short = Ophaalmoment
checkout-donation-short = Goed doel
checkout-note = Opmerking voor de bakker
checkout-note-hint = Bijvoorbeeld wie je brood ophaalt, of dat je iets later komt. Hoogstens { $max } tekens.
checkout-note-short = Opmerking
checkout-summary = Je bestelling
checkout-adjust = Pas { $product } aan naar { $n }
checkout-edit = Mandje aanpassen
checkout-less = Eén minder
checkout-more = Eén meer
checkout-remove = Weghalen
checkout-hold = Na het afrekenen houden we je brood 15 minuten voor je vast. Betaal binnen die tijd.
checkout-donation = Waar gaat je donatie naartoe?
checkout-donation-hint = Wil je later kiezen? Dan krijg je een link in je bevestiging. Kies je niet binnen { $months } maanden, dan gaat je donatie naar het goede doel van de eerstvolgende Bread Drop.
checkout-donation-drop = { $charity } (het goede doel van deze Bread Drop)
checkout-donation-save = Bewaar mijn donatie en kies later
checkout-error-name = Vul je naam in.
checkout-error-email = Vul een geldig e-mailadres in.
checkout-error-phone = Dit telefoonnummer klopt niet.
checkout-error-note = Je opmerking is { $chars } tekens. Maak hem korter, hoogstens { $max } tekens.
checkout-error-pickup = Kies een ophaalmoment.
checkout-error-slot-full = Dit ophaalmoment is vol. Kies een ander.
checkout-error-deadline = De bestel-deadline is voorbij. Voor deze Bread Drop kun je niet meer bestellen.
checkout-error-replace-deadline = De bestel-deadline is voorbij, dus je bestelling kun je niet meer wijzigen. Je eerdere bestelling kun je nog ongewijzigd betalen tot je reservering afloopt.
checkout-error-closed = Bestellen kan nu niet voor deze Bread Drop.
checkout-error-capacity = Van { $product } { $n ->
    [one] is er nog maar 1
   *[other] zijn er nog maar { $n }
} over. Pas je mandje aan.
checkout-error-unavailable = Iets in je mandje kun je niet meer bestellen. Pas je mandje aan.
checkout-error-holds = Er wachten al bestellingen op betaling. Rond die betaling eerst af, of probeer het over { $minutes } minuten opnieuw.
checkout-error-holds-link = Ga naar je bestelling die op betaling wacht.
checkout-error-free = Je mandje kost € 0. Dat kun je niet online afrekenen. Kies ook iets met een prijs.
checkout-error-payment = Betalen lukt nu even niet. Probeer het over een paar minuten opnieuw.
checkout-error-form = Kijk dit nog even na:
checkout-error-donation = Kies een goed doel uit de lijst.
payment-description = Bestelling { $number } bij { app-name }
refund-description = Terugbetaling bestelling { $number } bij { app-name }
order-title = Je bestelling
order-number = Bestelnummer { $number }
order-total = Totaal
order-line = { $qty } × { $product }
order-line-sliced = { $product }, gesneden
order-note = Je opmerking voor de bakker
order-status-waiting = We wachten op je betaling. Deze pagina ververst vanzelf.
order-status-open = We wachten op je betaling. Je brood ligt tot { $time } voor je klaar. Heb je het betaalscherm gesloten? Betaal dan opnieuw.
order-status-paid = We hebben je betaling ontvangen. Je krijgt een bevestiging per mail.
order-status-paid-twice = Je hebt twee keer betaald. Het dubbele bedrag betalen we terug.
order-status-paid-twice-refunded = Je hebt twee keer betaald. Het dubbele bedrag hebben we teruggestort.
order-status-failed = Je betaling is niet gelukt. Je brood ligt nog tot { $time } voor je klaar.
order-status-failed-limit = Je betaling is een paar keer niet gelukt, dus opnieuw betalen kan niet meer. Om { $time } komt je brood weer vrij, daarna kun je opnieuw bestellen.
order-status-expired = Je betaling was niet op tijd binnen, dus je brood ligt niet meer voor je klaar. Bestel gerust opnieuw.
order-status-cancelled = Deze bestelling is geannuleerd.
order-status-refund = Je betaling is binnen, maar deze bestelling gaat niet door. We betalen het bedrag terug en sturen je daarover een mail.
order-again = Opnieuw bestellen
order-pay-again = Betaal opnieuw
order-paid-cannot-come = Kun je toch niet komen?
order-paid-contact = Laat het ons weten via het contactformulier.
order-paid-find-again = Deze bestelling vind je terug via de link in je bevestigingsmail, of bij
order-paid-my-orders = Mijn bestellingen
