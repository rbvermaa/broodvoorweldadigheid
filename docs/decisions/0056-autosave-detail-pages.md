# 0056 Detail pages that save as you go

Status: accepted, 2026-11-30. Replaces ADR 0052 for detail pages; 0052 still holds for
the forms that remain.

Slice B of the choc-collab plan (ADR 0055). The owner wants detail pages without a Save
button, like choc-collab: every field saves when you leave it. Ingrediënten is the pilot;
the other areas follow in their own PRs with the same pattern.

## The pattern

| Part | What |
|---|---|
| List page | `page_header(title, description)`, then `list_toolbar(search, new_href, new_label)`: the search from ADR 0051 and a round "+" in the section's accent. `n` opens "Nieuw" (the "+" carries `data-new`) |
| Nieuw | A small form: the name and at most one key field. It creates the object and goes to its detail page with `?nieuw=1`, where the first empty field has `autofocus` |
| Detail page | `detail(back_href, back_label, title, subtitle, chips)` with `detail_main()` and `detail_aside()` inside: one column on a phone, two from `lg`, the aside sticky. The aside holds `derived_card(title)` with `derived_row(label, value)` (values the app works out, read only) and `aside_card(title)` (such as "Gebruikt in"). Quiet links at the bottom of the main column |
| A field | `autosave(name, action, trigger)` wraps one field in its own `<form>` that posts to `/staff/<area>/{id}/veld/{name}`. Fields that only make sense together (role and starter hydration) share one form |
| Triggers | `change` for selects, checkboxes, text and numbers (a text field fires it when you leave it or press Enter, and only when the value changed); `keyup changed delay:600ms, change` for long notes. `submit` always, so Enter and "Opnieuw" save too |
| Server | Validates with the module's own parser and Fluent errors, then changes only that field inside a transaction that reads the row it changes, so two fields saved at once never undo each other |
| Answer | 200 with the field as saved, plus out-of-band updates of what depends on it (the title, the Berekend card). 422 with the field as typed and its error, plus a toast that stays (`role="alert"`). A success shows nothing else: the value is the confirmation |
| Without JavaScript | The same form posts normally, with a "Opslaan" button inside `<noscript>`: 303 back to the detail page, or the whole page with the field's error (422) |
| Delete | `inline_delete(d)`: a quiet link; htmx swaps it for "Verwijderen? Ja / Annuleren" in place. Without htmx the link opens the page with the question. An object that is still used shows why instead of the link, and the server refuses it too (409) |
| Toasts | One region per staff page (`toasts()`), polite. An error toast stays until you close it or the field saves; "Opnieuw" sends the field again. A neutral toast may carry "Ongedaan maken" where an undo exists |

| Choice | Why |
|---|---|
| One `<form>` per field, not `hx-include` | A form works without JavaScript, carries its CSRF field, and Enter submits it. A text field fires `change` only when its value changed, so leaving a field saves nothing new |
| htmx swaps a 422 (app.js) | htmx swaps only 2xx by default. 422 keeps the status honest for tests and for plain posts |
| A swap never throws away typing: app.js remembers what a field form sent; if the field changed since, the answer is not swapped in | You may type on after Enter, or click a second checkbox while the first saves. The newer value is saved by its own request |
| A failed request (network, 500) keeps the field as typed and adds an error toast from a `<template>`; "Opnieuw" submits the field's form again | The value never disappears. The toast says which field did not save |
| The saves of one page go one at a time (`hx-sync="closest .detail-main:queue all"`) and are numbered; an out-of-band header or Berekend from an older answer never replaces a newer one. A link clicked while a save is under way waits for it (typing again cancels that), and leaving with a field that is unsaved or refused asks first (`beforeunload`) | One at a time, the send order is the commit order, so a newer header is never replaced by an older one; with no Save button nothing else tells you an edit was lost |
| Choosing the starter role asks for the hydration in place (422, the hydration field focused with what to fill in, no toast) | Nothing went wrong yet; an alert would read as a failure |
| Approval actions never autosave: allergen approval, vastzetten of a recipe version, label approval stay explicit buttons with their own revision checks | They are decisions, not edits. Editing allergens of an ingredient still clears product approvals through the database trigger, as before |
| Optimistic concurrency only where the module already has it (recipe lines: `seen` stamps) | Ingredients have no revision; a field write is small and changes one column of the row it reads, so last write wins per field |
| Routes are declared `Autosave` (stays in place) or `Detail` (Nieuw) in `apps/server/tests/save_to_list.rs` | The route table from ADR 0052 keeps every POST route accounted for |

## ⌘K

⌘K or Ctrl-K opens a search dialog on every staff page; the rail has a "Zoeken" link to
the same search as a page (`/staff/zoeken`), which also works without JavaScript.
`/staff/zoeken?q=` reuses `backoffice::Search` and `i18n::search_key` (ADR 0051) and
groups results: Bread Drops, producten, ingrediënten, recepten, goede doelen, zakelijk.
Each group needs the permission of its list, and matches the same fields as that list,
except Bread Drops, which match on date and charity but not on pickup location. At most
eight results per group. Arrow keys move through the results; Escape closes.

Customers are never listed: they keep the exact email lookup (ADR 0031). The term is
not logged, the same as in ADR 0051.

## Rolling out

Each area gets its own PR: a `veld/{name}` route with the module's parser, a fragment
template for its fields, a Nieuw form, the detail layout, and its rows in
`save_to_list.rs`. Archiving, where an area has it, uses the inline two-step with an undo
toast. The full edit route of an area is removed when its detail page autosaves.

## Owner decision, 2026-11-30: ingredient allergens save on every click

On an ingredient's page the allergen checkboxes save on every click (option A), like every
other field. A mis-click on an ingredient used in a recipe clears the allergen approval of
the products made with it (database trigger, ADR 0037), so someone has to approve them
again. The owner accepts that: the approval exists to catch exactly such a change, and
the rule stays simple.

## Products (F10, F4b)

| Choice | Why |
|---|---|
| Nieuw asks the name and the weight each | The store needs a weight above 0 and it goes on the label, so there is no safe default |
| A new product starts at €0 and outside the webshop; the page focuses the price | Nothing is sold at a price nobody chose. Ordering also still needs the allergen approval |
| The price and the pay-what-you-want bounds are one field | The bounds are checked against the price |
| A change to the allergens or the ingredient text that takes the approval away answers with a neutral toast ("approve them again") and swaps the approval card | The approval is gone, not refused; an alert would read as a failure |
| The allergen approval card holds a link to the approve page; approving stays a button there, with its revision check | Approving is a decision, not an edit (see above) |
| Delete in place only for a product that no Bread Drop, order, batch or poll names; otherwise the page says to untick Active | Those rows keep their history |
| The recipe is a field too (2026-12-01), in a "Recipe and weight" group with the dough per piece and the weight each. It saves through `recipes::recipes::link_product` / `unlink_product`, needs Production as well as EditAllergens, and a change answers with the neutral "approve again" toast. The group shows the recipe's version in use, the bake loss ((dough − weight) ÷ dough, whole percent, half up; only when the piece weighs no more than its dough) and a warning when a recipe has no dough per piece | The owner could not choose the recipe on the product page. The approval clears through the database trigger, as on the recipe page |
| "Make a product from this recipe" on a recipe's page opens Nieuw with `?recept=`: the name comes from the recipe, and the form also asks the dough per piece. Saving creates the product and links it in one transaction | Nothing exists until it is saved; a recipe has no dough weight per piece of its own, so the field starts empty |

## Business accounts (F11a)

| Choice | Why |
|---|---|
| Nieuw asks the company, the contact (email and name), the KvK number, the invoice address and the invoice email | The contact is the customer the account belongs to and never changes after. The store needs the other three and has no safe default for them. The VAT ID and "May order on account" (on, as before) are set on the page, which focuses the VAT ID |
| A field saves through `invoices::change_account`, which reads the account under a row lock and writes an audit entry per save | Two fields saved at once never undo each other; the audit trail of ADR 0032 stays complete |
| The invoice address saves while you type, answers as typed and is stored trimmed | Same as the long texts of a product |
| Recording an invoice and ordering on account stay buttons on their own pages; the aside links to them | They are decisions, not edits |
| Delete in place only for an account whose customer has no orders on account and no invoices; otherwise the page says to untick "May order on account". The customer stays | Invoices must stay traceable for 7 years. Checkout holds a share lock on the account while it places an order on account, so a delete never slips in between |
| After a delete the customer still cannot be erased (F12): the audit log keeps the account's details, and an erase does not touch it | Status quo: before, an account could not be removed at all. Erasing audit entries is its own decision |
| A plain form such as "Close poll" waits for field saves still under way (app.js), like a link does | Otherwise a queued save could be lost when the page leaves |

## Polls (F9b)

| Choice | Why |
|---|---|
| Nieuw asks the question and the candidates | The candidates never change after (ADR 0039), so they cannot wait for the page |
| A new poll opens at once and closes a week ahead at 20:00 in the bakery; the page focuses the closing time | A closing time is required. A week is a sensible start, and the baker sees and changes it straight away |
| The closing time autosaves only to a time in the future. Closing now is an explicit "Close poll" button (`POST /staff/polls/{id}/close`) | A closed poll never opens again. A date typed half-way into a field that saves on change must not close it by accident |
| A closed poll's page shows no closing time field; title, drop and the public switch still save | Only reopening is refused |
| Delete in place only for a poll nobody voted in, confirmed or not; otherwise the page says to close it | Votes are what the poll is for. A vote being cast holds a lock on the poll row, so a delete never slips in between |

## Charities (F4g)

| Choice | Why |
|---|---|
| Nieuw asks the name and the website | The store needs both |
| No delete: archiving uses the inline two-step, and an archived charity's page has "Restore" as its undo | Charities are archived, never deleted (spec, database trigger) |
| The IBAN is stored without spaces and in capitals, and the field shows it that way after a save | As before; the saved value is the confirmation |

## Pickup locations (F4a)

| Choice | Why |
|---|---|
| Nieuw asks the name and the address | The store needs both |
| Delete in place only for a location no Bread Drop uses; its pickup windows go with it | A Bread Drop's pickup slots keep their location |
| The pickup windows keep their own form and go back to the location | A window is its own object with several fields that are checked together (start before end) |

## Settings, label settings and ingredient prices (F11d, F16, F16a, F18, F18a)

| Choice | Why |
|---|---|
| The settings page saves each field on its own at `/staff/settings/veld/{field}`: the public donation page switch, the address on labels and the margin threshold. It has no id: there is one company | Same pattern as the detail pages; the route table allows this one route without an id |
| A product's label settings page (`/staff/products/{id}/etiket`) saves each field on its own and stays on the page. A field saves through `label_settings::change`, which reads the product row under a lock | The four settings were one form before; two fields saved at once must not undo each other |
| The price of an ingredient is one field: the date it counts from, the price and the weight it is for. A save appends a price to the history and empties the field for the next one; the history updates out of band. Prices are never edited (ADR 0045) | They only make sense together. A correction is a new price; the newest one of a day counts, so the cost history (ADR 0059) stays right. The same price again for the same day adds nothing: Enter sends the field twice (change, then submit) |
| While the price or the weight is still empty, a save answers 204 and changes nothing; the date comes first in the field | Tabbing from the price to the weight is not a mistake, so no error and no toast. The fields stay as typed, so leaving the page still asks first |
| The kitchen may-contain list stays a form with a Save button | Its approval is on the same page and reads the stored list; approving stays a decision (above) |

## Recipes (F14, F17)

| Choice | Why |
|---|---|
| Nieuw asks the name and the kind, creates the recipe with its empty draft version 1, and opens the recipe's page. Nothing gets `autofocus` there: every field is filled, and the next step is the draft's lines, one click away in the version table | The store needs both; the kind decides the label default |
| The name, the kind and the label setting belong to the recipe and save at any time, also when every version is frozen. The label mode and the label name share one form (`veld/label`) | A recipe's name and label are not versioned. Changing the kind is still refused while a frozen version uses the recipe |
| The lead time, the notes and the free-text instructions belong to a version. They post to the same `veld/{field}` route with the version as `versie`, and save only on a draft: a frozen version answers 422 with a toast (htmx) or 409, and keeps what it had | One route shape for the whole area; the version comes from the page, so another tab's new draft is never changed by a stale page |
| The instruction steps keep their row forms (ADR 0049), and switching kind keeps its confirm dialog | A step is a row with several cells and a stamp check, like the ingredient table |
| On free text, switching kind always asks first, and a text save sends the new stamp to the switch dialogs out of band | The text saves as you type, so the page cannot know at load time whether it is empty; an open dialog stays open |
| Vastzetten, taking a version into use and rebalancing the flour stay buttons (`approve_and_lock_actions_never_autosave` and a page test) | They are decisions, not edits |
| Delete in place only for a recipe with no frozen version, no product made from it and no other recipe using it; its draft and instructions go with it. Otherwise the page says why and the server answers 409 | Frozen versions are history and batches use them; a product or sub-recipe would lose its recipe |
