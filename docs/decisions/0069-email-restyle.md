# 0069 Emails to customers get the shop's look

Status: accepted, 2026-12-07. Supersedes the email part of ADR 0023 and of ADR 0064 for
emails to customers. Extends ADR 0014.

The owner asked for emails that look like the restyled shop (ADR 0064). Only the HTML
part changes. The plain-text part, the subjects, the words, the headers and the links
stay as they were.

| Choice | Why |
|---|---|
| Two layouts: `templates/email/shop.html` for customers and `templates/email/staff.html` (the old layout, unchanged) for staff. `EmailKind::is_for_customers` picks one | The same split as the shop restyle: the back office kept its look. The HTML of staff emails is byte for byte the same |
| The contact form message keeps the old look | It goes to the bakery, not to a customer |
| The test mail of `make mail-test` gets the shop look | The owner sends it to check what customers will see |
| Colours, sizes and fonts still come from `design/tokens.toml` through `design/email.css` (ADR 0014). The shop layout has its own rules, `mail-*`, that use the `shop-*` tokens | One source for the shop and its emails. A changed token changes both |
| Paper background (`shop-paper`), a white card with a 1px `shop-line` edge and 22px corners, a peach band with the name and `#payitforward`, facts and the baker's message in a paper box with 14px corners, a calm centred footer. In the facts box each label sits above its value | The shop's shapes. Peach is the tone of Bread Drops and of the hero on home. No shadow: Gmail does not draw one, and the edge does the same job. Label and value side by side did not fit a 320px phone at 17px |
| The order lines are 16px, a long product name may break inside a word, and the note under a name follows a line break | Four columns must fit a 320px phone; for the same reason the card has 16px of padding at its sides. Outlook on Windows ignores `display: block` on a span |
| Space around the boxes, the order lines and the button is padding on a wrapping cell, not a margin | Outlook on Windows drops the margin of a table |
| The heading is sentence case, 32px, in the heading font. Body text is 17px | As in the shop |
| The main link is a pill: ink with paper text. It is a table cell with the link inside, and `mso-padding-alt` on the cell | Outlook on Windows ignores padding on a link; this keeps the button's size there |
| The card is 600px wide (new token `size.email`). A table inside conditional comments gives it that width in Outlook on Windows | Word ignores `max-width`. A test checks that the two widths agree |
| The classic Outlook on Windows draws square corners | Its Word engine has no `border-radius`. The new Outlook renders like a browser |
| No font files and no links to fonts. Body text uses the shop's stack: Figtree, then Segoe UI and the system font. Headings use the new token `font.email-heading`: Baloo 2, Baloo, `ui-rounded`, Trebuchet MS, Segoe UI. Every cell with text names its font | Gmail and Outlook load no web fonts. A reader who has the font sees it; Apple Mail shows a round system face; the rest see a plain sans. The shop's own stack says "Baloo", the alias of our `@font-face`, which no reader has installed. Arial Rounded MT Bold is left out: it is one bold face, and weight 700 on top can smear it. Outlook on Windows does not always pass a font on to a nested table |
| No logo image; the name stays text | `notify` does not know the public URL, and adding it touches every caller. The PNG has a white background, which would be a white square on the peach band (the shop hides it with `mix-blend-mode`, which email lacks). Many clients block images until the reader allows them, and a local stack would link to localhost. Nothing in the email is fetched from anywhere |
| `color-scheme` stays `light`, now with `supported-color-schemes` too. Every rule that sets a background sets its text colour with it | Apple Mail then keeps the light look. Gmail and Outlook darken emails on their own; with both colours on the same element they change together and the text stays readable. Known limit: a client that keeps dark backgrounds leaves the ink button on a darkened card, where its shape is hard to see; its text stays readable |
| Every text colour on a background is a `[[pair]]` in the tokens, which the build holds to WCAG AA. A test reads `design/email.css` and fails on a combination that is not a pair | Emails are not checked in a browser. Only ink and soft ink are used for text, on paper, card and peach, and paper on ink for the button |
| A test composes one email of every kind and checks that each link is in both parts exactly once, that only drop alerts carry `List-Unsubscribe`, and that no email holds an image, a stylesheet, a script or a remote URL | The restyle must not drop a link or add remote content |

How to look at them: the snapshot files in `crates/notify/tests/snapshots/*-html.snap`
hold the HTML of every kind; without the four header lines such a file opens in a
browser. On a local stack Mailpit shows every email the stack sends.

Open:

- Not tried in a real Outlook, Gmail or Apple Mail yet. `make mail-test` sends the test
  mail to check. Look first at a 320px phone, at dark mode and at Outlook on Windows.
- A logo in emails needs a version of the PNG with a transparent or peach background and
  the public URL in `notify`.

## The Bread Drop row (2026-12-07)

| Choice | Why |
|---|---|
| The order confirmation and the order on account leave out the row "Bread Drop" when the ophaalmoment is on the bakdatum, in the HTML and in the text. When the two dates differ, both rows stay | Owner, 2026-12-07: the same date twice, one under the other. Staff can move a moment to another day, and then the bakdatum is news |
| The dates are compared in Amsterdam time | The ophaalmoment is shown in that time |
| The reminder, the moved pickup and the drop alert are unchanged | They never had a Bread Drop row. The two cancel mails name the bakdatum in a sentence and show no ophaalmoment |
