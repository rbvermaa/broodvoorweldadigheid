# 0060 English back office

Status: accepted, 2026-11-30

The owner decided on 2026-11-30: the back office (`/staff`) is in English only, with no
per-user choice. Everything that goes to customers, business customers or charities
stays Dutch.

| Choice | Why |
|---|---|
| A second locale in `locales/en/`, with the **same message ids** as `locales/nl/` and the same file names. `en` holds only the back office's texts; `nl` keeps every text | One id per text keeps templates and code unchanged: a staff page and a shop page call `layout.t("…")` the same way. Split files (`staff-*.ftl`) would have meant renaming hundreds of ids and still left shared texts (allergens, components, error pages) in two places |
| `Translator::dutch()` and `Translator::english()`; `AppState.i18n` is Dutch and `AppState.staff_i18n` is English | Explicit: code that makes a customer document passes `state.i18n`, code that makes a staff page or staff list passes `state.staff_i18n` |
| `Layout::new` and the error pages pick the locale from the request path: English under `/staff` (including staff login and error pages there), Dutch elsewhere. The back office helpers `t`, `t_with` and `t_count` always use English | Every `/staff` page is English without each handler choosing; the path rule is the owner's rule |
| `<html lang>` is `en-GB` under `/staff`, `nl` elsewhere; Typst gets `en` or `nl` | Screen readers and spell checkers; the texts are British English |
| **Stays Dutch** even when staff make it: the shop and account pages, all emails, product and freezer labels (PNG and CSV), the B2B invoice overview PDF and CSV, the sales and donation report CSVs, the public donation page, iCal, the refund description customers see at their bank, and the component gallery (not under `/staff`) | These go to customers, business customers, charities or the accountant |
| **Becomes English**: every `/staff` page, menu, button, message, toast and form error, Vandaag ("Today"), the journal, quick search, the production list, pickup list and shopping list PDFs and CSV (also their file names), and recipe version notes made by promoting a batch | Staff-only |
| User data (product, ingredient, recipe and charity names, notes) stays as typed | It is data, not UI text |
| **English formats on staff pages**: `1,234.56`, `€1,234.50`, `-€4.50`; dates `Monday 30 November 2026`, `Mon 30 Nov`, `Sat 9 Jan 2027`, and `5 Dec 2026` in table cells; times stay 24-hour `11:00–12:00`. Dutch pages and documents keep `1.234,56`, `€ 1.234,50` and `05-12-2026` | One consistent locale per page. Formatting lives on `Locale` and `Translator` (`decimal`, `money`, `compact_date`); the free functions `i18n::decimal`, `money` and `numeric_date` stay Dutch |
| Staff form fields show `6.50` (no thousands separator) and accept both `6.50` / `1,234.50` and `6,50` / `1.234,50`; grams accept `25,000` and `25.000`; percentages accept `0.5` and `0,5` | Dutch staff may still type a comma; an amount that is ambiguous (`1,234` for money) is refused, not guessed |
| Staff PDFs pass `lang` to Typst from the translator | Hyphenation follows the text |
| Glossary in English: Bread Drop(s), bake date, order deadline, pickup slot, order, batch, recipe version, starter. `crates/i18n/tests/glossary.rs` refuses Dutch glossary words and "bake day", "pick-up", "pickup time" in `en` | Same terms everywhere |

Tests:

- `crates/i18n/tests/english.rs`: every `en` file has an `nl` twin; every `en` message
  exists in `nl` with the same variables and message references; English formats.
- `apps/server/tests/design_rules.rs`: every Dutch id named in a staff source (staff
  templates, shared components, page frame, `backoffice/`, staff login, the production
  crate's staff PDFs) exists in `en`, and every `en` id is used by one. `DUTCH_FROM_STAFF`
  lists the ids staff code sends to customers (`refund-description`).
- Server tests render staff pages in English with `lang="en"` and check that the shop,
  emails, labels and invoices stay Dutch.

Limits:

- The shop product card shown as a preview on a staff product page is in English.
- A staff page that is shown at a non-`/staff` path would be Dutch; there is none.
