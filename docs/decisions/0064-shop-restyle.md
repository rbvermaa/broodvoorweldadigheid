# 0064 Shop style "Rond": pastels, round shapes, friendly type

Status: accepted, 2026-12-06. Supersedes ADR 0023 for the shop. The back office keeps
ADR 0055; emails, labels and PDFs keep ADR 0023 and ADR 0014.

The owner asked for a shop that looks modern and playful, with softer colours and the same
logo, and picked mock-up "variant A" on 2026-12-06. This is slice 1 of 3: tokens, fonts,
base styles and shared components. Slice 2 lays out home, the Bread Drops list and the
drop page; slice 3 the order, checkout, charity, FAQ, contact and account pages.

| Choice | Why |
|---|---|
| New colour tokens, all `shop-*`: `shop-paper` #fbf8f3, `shop-card` #ffffff, `shop-ink` #23201d, `shop-ink-soft` #5d5650, `shop-ink-hover` #3a342f, `shop-line` #e7dfd4, `shop-edge` #857a6e, and six pastels with a darker tone for text: `shop-peach`/`-ink`, `shop-sky`/`-ink`, `shop-sage`/`-ink`, `shop-lilac`/`-ink`, `shop-butter`/`-ink`, `shop-rose`/`-ink` | The mock-up's palette. Existing tokens keep their values, so the back office, emails and labels cannot change. Rose is not in the mock-up: errors and the danger button need a tone too |
| Every text colour is a `[[pair]]` on each background it can sit on: ink and soft ink on paper, card, line and every pastel; each tone on its pastel, on card and on paper; rose ink (errors) and sage ink (saved) on every pastel; paper on ink, on the hover ink, on rose ink and on sage ink | The build checks them. All of the mock-up's colours pass AA as they are; none had to be darkened |
| `shop-edge` is the edge of fields, the stepper, choice pills and pickup options: 4.19:1 on card, 3.96:1 on paper and at least 3.1:1 on every pastel, declared as large-text pairs. The mock-up used the light `shop-line` there | WCAG 1.4.11 asks 3:1 for the edge of a control. `shop-line` (1.3:1) stays for separators and for buttons, which their text identifies |
| One pastel per section: peach for Bread Drops, sky for how it works and info, sage for charities, lilac for order and checkout, butter for highlights and the logo disc. A section sets `data-tone` on a `.panel` (`l::panel`). The tone colours the panel, its eyebrow, the chosen pill or pickup moment and a stepper button under the pointer | The design rules forbid custom properties, so the mock-up's `--tone` switch is one small set of rules per tone at the end of `design/shop.css`. A test checks each tone has them |
| Fonts: Baloo 2 (headings, weight 700, sentence case) and Figtree (body, 17px), both SIL OFL 1.1, as variable woff2 from `nix/fonts.nix`, pinned to the google/fonts commit Oswald already uses. Their OFL texts sit next to them in the Nix output. Oswald and Inter stay for the back office, emails, labels and PDFs | Self-hosted like the other two: the CSP stays `default-src 'self'` and no page asks another host for a font. A test checks every stylesheet and shop page |
| Baloo 2 is cut down to Latin with `hb-subset` (harfbuzz): 30 kB instead of 180 kB. Figtree is 28 kB whole | Baloo 2 also holds Devanagari. `hb-subset` is a C tool from nixpkgs; the usual subsetter is Python, which this repo does not use. Neither font reserves its name, so the OFL allows a subset under the same name |
| In CSS the family is called "Baloo", not "Baloo 2" | The design rules read any digit in a stylesheet as a literal size. Renaming our own `@font-face` alias leaves the check as it is |
| `design/shop.css`, linked by `base.html` after `components.css`. Page rules start with `.shop-page` (the body), content rules with `.shop`; element rules use `:where(.shop)` so a component class still wins. `base.html` sets `class="shop-page shop"` on the body. `app.css`, `components.css` and `staff.css` are not changed | The same layering as ADR 0055: the shared component classes get a second look inside a scope. The back office still loads the three unchanged files, so it cannot look different |
| `base.html` gains the blocks `shop_style`, `body_attrs` and `footer`. `staff/layout.html` empties the first two. The staff sign-in pages now extend `staff/login_layout.html`, which empties them too and holds the old header and footer | Staff HTML stays the same apart from asset hashes. The sign-in pages used the shop's frame; they keep the Stempel look until the back office gives them a frame of their own |
| The gallery body is only `.shop-page`; its shop samples sit in a `.shop` div and the back-office samples outside it | One page can show both looks without the shop rules reaching a `.staff-shell` |
| Shape: cards (`.card`, product tiles, the featured drop, the cart, the dialog, drop rows) are white, 22px round (`radius.shop-card`), with `shadow.shop-card` and no border. Buttons stay pills: ink with paper text, or white with a light edge. Fields are 14px round (`radius.shop-field`). Alerts are a pastel per kind without a border | The mock-up's geometry |
| Status pills have a dot: a `<span class="pill-dot">` in the markup, in `fb::pill` and the drop status | The design rules refuse `content: ""` (text in CSS), so the dot cannot be a pseudo-element |
| New macros: `brand::disc` (the logo on a pastel disc; `mix-blend-mode: multiply` lets the pastel show through the PNG's white), `l::panel`, `l::card`, `fb::pill`, `f::stepper` and `pick::choice_pills`. The stepper's buttons call `stepUp`/`stepDown` from `design/app.js`; without JavaScript it is a number field | Ready for slices 2 and 3. The gallery shows each of them |
| The header has a menu: Bread Drops, Vragen, Contact and the account link, with `aria-current` (`Layout::site_current`). `.site-nav-basket` is the filled pill for a basket link, on the drop page and the checkout (`Layout::with_basket`) | The cart belongs to one Bread Drop, so there is no basket to link to from every page |
| Focus is a 3px `shop-sky-ink` outline with a 3px offset, at least 6.3:1 on every shop background. No transitions or animations | The mock-up's focus ring. With no motion there is nothing to switch off for `prefers-reduced-motion` |

## Slice 2: home, the Bread Drops list and the drop page (2026-12-06)

| Choice | Why |
|---|---|
| `base.html` has a block `main_class`; home, `/drops` and the drop page set `site-main-bands`, so their panels run from edge to edge. `.wrap` is as wide as the header: the reading width below lg, the page width from lg. `l::band` is `l::panel` with a `.wrap` inside | The mock-up's bands. Slice 1 gave `.wrap` the page width on every screen, which was wider than the header between md and lg |
| Home: the standard header with the menu; a hero with the headline, a lead text and "Bekijk de Bread Drops", and the logo on a round peach disc (below the text on a phone, beside it from md). The mock-up's blob needs border radii that are not tokens; a disc is close enough | Home had only the logo as its header |
| The lead text says "Bij een Bread Drop met een goed doel gaat alles wat je betaalt naar het goede doel", not the mock-up's "Alles wat je betaalt gaat naar het goede doel van die Bread Drop" | A drop can be a normal sale (F4c), and the customer can move the donation to another charity (F4d) |
| Home, peach panel: the earliest open drop with its date as the heading, a card with status, facts and one Bestellen button, and its menu as product cards without a form (`p::product_tile(product, false)`). The other drops follow as the list. Without an open drop the panel is only the list | Owner, 2026-12-06: show the open drop with its menu above the list |
| The menu on home keeps "Bevat", "Kan sporen bevatten van" and the ingredients on every card | The spec asks for allergen information for every product in the shop; a card without it would be a product listed without it |
| Home, sky panel "Zo werkt het": three numbered cards: order before the bestel-deadline and pay online; we bake on the bakdatum; pick up at the chosen ophaalmoment and place. The mock-up's "zo blijft er niets over" and "haal op in Frederiksoord" are left out | Counter sales exist next to pre-orders, and a pickup location need not be in Frederiksoord |
| Changed 2026-12-06: the three cards show a number and a title only. With an open drop the third card adds its first pickup moment, `za 12 dec 11:00–12:00`, and `en 1 ander moment` (or `en N andere momenten`) when the drop has more. Every pickup moment in the drop facts (home card, drop page, checkout) now starts with its date | Owner, 2026-12-06. A range over several moments could cover hours when nobody is there, so the line names one moment and counts the rest. The date has no comma, like the bestel-deadline next to it |
| Bread Drops list (`dr::drop_rows`): each row has the date (the link), the bestel-deadline and the charity's name; pickup time and place are only on the drop page. From md one row of headings (Ophalen, Bestellen tot, Goed doel) sits above aligned columns. On a phone there is no heading row and each value has a small label. A planned drop that opens later adds "vanaf …" after its deadline | Owner, 2026-12-06. This replaces the row of ADR 0054 |
| The date under "Ophalen" is the day of the first pickup moment, which is the bakdatum unless a moment was moved to another day | The heading says pickup, so the date must be one |
| The list stays a `ul`. The heading row is `aria-hidden`; each value carries its own label (visible on a phone, visually hidden from md, and "Ophalen" always hidden before the date) | A table loses its roles when its rows become cards on a phone. Every row reads the same way on every width |
| Drop page: one peach panel with the facts on a card, the menu as cards and the cart beside it from md (`.drop-split`; below it on a phone). The shop menu gets a "Mandje" pill that jumps to the cart (`Layout::with_basket`), without a count | htmx swaps only the cart, so a count in the header would go stale |
| Product card: a photo slot on butter, lilac or sky with the croissant icon, then name, description, allergens, ingredients, "Nog N over" or an "Uitverkocht" pill, and price and `f::stepper` on one row above "In je mandje". The stepper's `max` is the number left; its buttons name the product | No product has a photo yet: `photo_path` is in the database but nothing sets or serves it. The form posts the same fields as before, so it works without JavaScript |
| No "Bijna op" tag and no "nog N broden" on the featured drop | Neither the spec nor the data has a threshold for "almost gone" or a total per drop. No angle token was added |
| New size tokens: `shop-hero-art` (the logo on home from lg) and `shop-photo` (the height of the photo slot) | The design rules allow no `aspect-ratio` numbers |

## Slice 3: checkout, order, donations and the other pages (2026-12-06)

| Choice | Why |
|---|---|
| Every shop page is now one band (`l::page(tone, reading)`): lilac for checkout, the order page, sign-in and "Mijn bestellingen"; sage for the donation page; sky for FAQ, contact, Bread Drop-alerts and error pages; butter for the bread vote. `reading` keeps a page of text or one form at the reading width | One pastel per section, as in slice 1. The vote is a highlight, not an order or an info page |
| Checkout: the form on a card and "Je bestelling" on a card beside it from md, below it on a phone (`split drop-split`). The summary has the lines, the total, the remove buttons, the drop facts, the hold text and the pay button, which submits the form through its `form` attribute | The mock-up. The same fields are required and the same texts are shown; only the order changed: the pickup moment comes first |
| The pickup moment stays a list of round cards (`pick::pickup_picker`), not `choice_pills` | A moment has a day, a time, a place with its address and sometimes "Vol" or "Nog N plekken". That does not fit a pill, and a drop can have several locations |
| The remove buttons on the checkout are plain forms: they go back to the drop page | htmx swapped the whole cart panel, which would replace the summary and its pay button |
| The header shows the "Mandje" pill on the checkout too; it jumps to the summary | On a phone the summary is below the form |
| Order page: the alert, then one card with the order number, the status as a pill, the lines, the total and, while the order is on (waiting or paid), the pickup moment and the charity in the shared drop facts | Owner brief. An expired, failed or cancelled order shows no pickup moment: nobody should come for it |
| The pill uses the texts of "Mijn bestellingen" (`account-status-*`). A failed or expired payment shows "Geannuleerd" even while the order row still waits for its hold to end | The alert above it says the order is off; the pill must not contradict it |
| "Mijn bestellingen" is a list of rows (`o::order_rows`) instead of a table: number and status, then bakdatum and total on a phone; one line in shared columns from md. Every value has a label for screen readers | The table scrolled sideways on a phone. Same pattern as the Bread Drops list |
| Donation page: the total as a dark green block with the number of Bread Drops it covers, a card per charity with its description and amount, the chart and the table per Bread Drop on cards. The table per charity is gone | The cards show the same amounts, and the owner wants each fact once. No tag such as "Deze Bread Drop": the page is about closed drops |
| The bar chart keeps `shop-sage-ink` on a white card. The `chart-stack-*` tokens are not changed | Only the back office draws a stacked bar (costing); its colours must stay |
| Footer: Bread Drop-alerts, Giften (when switched on) and Instagram, all in the style of the menu | The alerts page had no link from any page |
| Removed from `app.css` and `components.css`: `.site-header-hero`, `.drop-feature-title`, `.drop-row-pickup` and `.home-drops` | No template, script or Rust source names them, so no page, email, label or PDF can use them. `.split-aside-first` stays: the `l::split` macro still offers it |

Open:

- Real product photos: a field in the back office and a route that serves them; the card
  has the slot.
- A count in the basket link.
- "Bijna op": needs a threshold from the owner first.
- The Stempel rules in `app.css` and `components.css` now serve only as the base under
  `staff.css` and the sign-in pages. Moving them there would shrink what the shop loads.
