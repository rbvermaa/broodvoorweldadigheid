-- FAQ in the shop's words (F4e): "Bread Drop" where the first texts said "bakdag", and
-- four more questions. An answer is replaced only while it still has its first text, and
-- a question is added only when no entry asks it yet, so nothing staff wrote is lost.
UPDATE faq_entry
SET answer_md = E'Kies in de shop een Bread Drop en je brood, en bestel voor de **bestel-deadline** die bij de Bread Drop staat.\n\nJe betaalt meteen online, met iDEAL, Wero, creditcard of Bancontact. Zodra je betaling binnen is, krijg je een bevestiging per mail. Bij het ophalen hoef je niets meer af te rekenen.',
    updated_at = now()
WHERE question = 'Hoe bestel en betaal ik?'
  AND answer_md = E'Kies in de shop een bakdag en je brood, en bestel voor de **bestel-deadline** die bij de bakdag staat.\n\nJe betaalt meteen online, met iDEAL, Wero, creditcard of Bancontact. Zodra je betaling binnen is, krijg je een bevestiging per mail. Bij het ophalen hoef je niets meer af te rekenen.';

UPDATE faq_entry
SET answer_md = E'Bij elk brood in de shop staan de allergenen en waar het sporen van kan bevatten.\n\nTwijfel je? [Stuur ons dan een bericht](/contact) voor je bestelt.',
    updated_at = now()
WHERE question = 'Hoe weet ik welke allergenen erin zitten?'
  AND answer_md = E'Bij elk brood in de shop staan de allergenen en waar het sporen van kan bevatten.\n\nTwijfel je? Stuur ons dan voor je bestelt een bericht via het contactformulier.';

UPDATE faq_entry
SET answer_md = E'Bij een Bread Drop voor een goed doel gaat **het volledige bedrag** dat je betaalt naar het goede doel. De bakkerij betaalt zelf de ingrediënten, de btw en de kosten van de betaling.\n\nBij de Bread Drop zie je welk goed doel meedoet. #payitforward',
    updated_at = now()
WHERE question = 'Waar gaat mijn geld naartoe?'
  AND answer_md = E'Bij een bakdag voor een goed doel gaat **het volledige bedrag** dat je betaalt naar dat goede doel. De bakkerij betaalt zelf de ingrediënten, de btw en de kosten van de betaling.\n\nBij elke bakdag zie je welk goed doel meedoet. #payitforward';

INSERT INTO faq_entry (question, answer_md, position, published)
SELECT new.question,
       new.answer_md,
       (SELECT COALESCE(MAX(position), -1) FROM faq_entry) + new.nr,
       true
FROM (VALUES
    (
        1,
        'Hoe werkt zelf je prijs kiezen?',
        E'Bij sommige broden kies je zelf wat je betaalt. Bij het brood staat een **richtprijs**: het bedrag dat wij voorstellen. Je mag meer of minder betalen, tussen het laagste en het hoogste bedrag dat erbij staat.\n\nAndere producten hebben een vaste prijs.'
    ),
    (
        2,
        'Kan ik mijn bestelling wijzigen of annuleren?',
        E'Dat kun je niet zelf in de shop doen. [Neem contact met ons op](/contact) en zet je bestelnummer erbij.\n\nGaat een Bread Drop niet door? Dan krijg je een mail van ons en krijg je je geld terug.'
    ),
    (
        3,
        'Wat als ik mijn brood niet kan ophalen?',
        E'Lukt het niet om op je ophaalmoment te komen? [Neem contact met ons op](/contact), het liefst zo vroeg mogelijk.'
    ),
    (
        4,
        'Mag iemand anders mijn brood ophalen?',
        E'Wil je dat iemand anders je brood ophaalt? [Neem vooraf contact met ons op](/contact).'
    )
) AS new (nr, question, answer_md)
WHERE NOT EXISTS (SELECT 1 FROM faq_entry old WHERE old.question = new.question);
