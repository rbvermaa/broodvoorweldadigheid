# 0088 English and Dutch ingredient names during import

F20, F14. A recipe can use a different language from the ingredient list. Creating a
second ingredient would split its prices and leave the new ingredient without its
allergen information.

Keep the vocabulary in the Rust matcher from ADR 0061. An exact match on the stored
name wins. Word order matters when it changes the ingredient, as with milk chocolate
and chocolate milk.
Use whole phrases for ingredients such as almond paste, almond flour and marzipan.
A translation or a match through the label name is a suggestion for the baker to
review. If one ingredient matches by translation and another by label, the baker
chooses between them.

The review page filters each line's existing choices using search terms prepared by
the same matcher. Typing keeps the selected ingredient and the option to create a
new one. Only the chosen ID or the fields for a new ingredient go into the draft.
Without JavaScript the full list and the matching suggestions remain available.
