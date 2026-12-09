# FAQ (F4e) and contact form (F4f).

faq-title = Veelgestelde vragen
faq-empty-title = Nog geen vragen
faq-contact = Staat je vraag er niet bij? Stuur ons een bericht.

contact-title = Contact
contact-intro = Vraag over je bestelling, een Bread Drop of iets anders? Stuur ons een bericht, dan mailen we je terug.
contact-name = Je naam
contact-email = Je e-mailadres
contact-email-hint = We gebruiken dit alleen om je te antwoorden.
contact-message = Je bericht
contact-trap = Laat dit veld leeg
contact-send = Versturen
contact-error-name = Vul je naam in.
contact-error-name-long = Je naam is te lang.
contact-error-email = Vul een geldig e-mailadres in, zoals naam@voorbeeld.nl.
contact-error-message = Vul je bericht in.
contact-error-message-long = Je bericht is te lang. Houd het onder de { $max } tekens.
contact-error-too-fast = Dat ging wel erg snel. Wacht een paar tellen en verstuur het dan opnieuw.
contact-sent-title = Bericht verstuurd
contact-sent-text = Bedankt! We lezen je bericht en mailen je zo snel mogelijk terug.
contact-faq = Bekijk ook de veelgestelde vragen

# Public donation page (F11d).

giften-title = Giften
giften-intro = Op een Bread Drop met een goed doel gaat alles wat je voor je brood betaalt naar dat doel. De BTW, de kosten en de ingrediënten betalen wij zelf.
giften-total = Samen opgehaald
giften-total-drops = { $n ->
    [one] met 1 Bread Drop
   *[other] met { $n } Bread Drops
}
giften-total-hidden = Zodra er genoeg bestellingen zijn, zie je hier hoeveel er is opgehaald.
giften-charities-title = Per goed doel
giften-drops-title = Per Bread Drop
giften-chart = Opgehaald per goed doel
giften-col-charity = Goed doel
giften-col-drop = Bakdatum
giften-col-amount = Opgehaald
giften-unassigned = Nog te verdelen
giften-hidden = Niet apart getoond
giften-privacy = We tonen geen namen en geen losse giften. Bedragen met minder dan { $n } bestellingen erachter tonen we niet apart, zodat niemand een gift kan terugrekenen. Ze tellen wel mee in het totaal.
giften-empty-title = Nog geen giften
giften-empty = Na de eerste Bread Drop met een goed doel zie je hier de totalen.
footer-instagram = Volg ons op Instagram
footer-alerts = Bread Drop-alerts
footer-newsletter = Nieuwsbrief
footer-privacy = Privacy

# Privacy statement (F12, ADR 0031). The numbers come from the code: see site::privacy_args.
privacy-link = Zo gaan we om met je gegevens
privacy-title = Privacy
privacy-intro = Hier lees je welke gegevens we van je bewaren, waarom, wie ze te zien krijgt en hoe lang we ze houden.
privacy-who-title = Wie we zijn
privacy-company-name = { $value }
privacy-company-address = { $value }
privacy-company-kvk = KvK { $value }
privacy-who = Wij zijn verantwoordelijk voor wat er met je gegevens gebeurt. Een vraag? [Stuur ons een bericht](/contact).
privacy-collect-title = Wat we bewaren en waarom
privacy-collect =
    - **Bestellen:** je naam, e-mailadres en, als je wilt, je telefoonnummer. Daarmee zetten we je bestelling klaar, mailen we je over je bestelling en bellen we je als er iets is. We bewaren ook wat je bestelt, je ophaalmoment en je keuze voor een goed doel.
    - **Afrekenen:** het internetadres (IP-adres) van je verbinding, zolang je bestelling op betaling wacht. Zo kan niemand alle broden vasthouden zonder te betalen.
    - **Contactformulier:** je naam, e-mailadres en bericht, om je te antwoorden.
    - **Bread Drop-alerts:** je e-mailadres, om je te mailen over een nieuwe Bread Drop. Pas nadat je dat via een mail hebt bevestigd.
    - **Stemmen op een brood:** je e-mailadres, je keuze en je wens, zodat elk adres één keer stemt.
    - **Inloggen bij Mijn bestellingen:** je e-mailadres, om je een inloglink te sturen.
# Placeholder for the owner: the live host (ADR 0070) and the off-site backup (spec,
# Architecture) are not chosen yet. If either is a hosted service, name it under privacy-share.
privacy-share-title = Wie je gegevens te zien krijgt
privacy-share =
    We verkopen je gegevens niet en gebruiken ze niet voor reclame. Behalve wijzelf krijgen alleen deze diensten iets te zien:

    - **Mollie** verwerkt je betaling. Wij geven Mollie alleen het bedrag en je bestelnummer. Je betaalgegevens vul je bij Mollie zelf in.
    - **Lettermint** verstuurt de e-mails van de webshop, ook je bericht via het contactformulier. Lettermint ziet dus je e-mailadres en wat er in die mails staat.

    We sturen geen klantgegevens naar AI-diensten.
privacy-cookies-title = Cookies
privacy-cookies =
    Gewoon rondkijken kan zonder cookie. Pas als je iets in je mandje legt, afrekent of inlogt, zetten we één cookie. Daarmee onthouden we je mandje, dat je bent ingelogd en, als je zonder inloggen bestelde, je laatste bestelling. Dan staan je naam, e-mailadres en telefoonnummer de volgende keer al klaar; met "Wis gegevens" haal je ze weg.

    Het cookie verloopt { $session_days } dagen nadat je de site voor het laatst gebruikte. We gebruiken geen cookies of scripts van anderen en volgen je niet.
privacy-keep-title = Hoe lang we het bewaren
privacy-keep =
    - **Betaalde bestellingen:** { $years } jaar, want dat vraagt de wet voor de boekhouding.
    - **Bestellingen die nooit betaald zijn:** { $unpaid_days } dagen nadat ze vervielen halen we je naam en telefoonnummer eraf. Heb je verder niets bij ons besteld, dan wissen we ook je e-mailadres.
    - **IP-adres bij het afrekenen:** alleen zolang je bestelling op betaling wacht, ongeveer { $hold_minutes } minuten.
    - **E-mails van de webshop en berichten via het contactformulier:** een kopie blijft { $email_days } dagen in de webshop. Je bericht zelf komt in onze mailbox.
    - **Bread Drop-alerts:** zolang je ze wilt. Bevestig je je aanmelding niet, dan wissen we je adres na { $unconfirmed_days } dagen. Meld je je af, dan blijft alleen je adres staan met de aantekening dat je bent afgemeld. Vraag gerust of we ook dat wissen.
    - **Stemmen:** een stem die je niet bevestigt, wissen we na { $unconfirmed_days } dagen. Bij een bevestigde stem wissen we je e-mailadres en wens { $vote_days } dagen nadat de stemming sloot. Je stem blijft meetellen.
    - **Back-ups:** die zijn versleuteld. Daarin kan iets tot { $years } jaar blijven staan, ook als we het in de webshop al gewist hebben.
privacy-rights-title = Wat je zelf kunt doen
privacy-rights =
    - Besteld bij ons? Log in bij [Mijn bestellingen](/mijn-bestellingen). Daar download je je gegevens en verwijder je je account. Dat kan zodra geen bestelling meer op betaling of ophalen wacht. Betaalde bestellingen blijven dan voor de boekhouding bewaard, zonder je naam, e-mailadres en telefoonnummer.
    - Afmelden voor Bread Drop-alerts doe je met de link onder elke alert.
    - Iets inzien, laten verbeteren of laten wissen? [Stuur ons een bericht](/contact).
    - Ben je het niet eens met hoe we met je gegevens omgaan? Dan kun je een klacht indienen bij de [Autoriteit Persoonsgegevens](https://autoriteitpersoonsgegevens.nl).
