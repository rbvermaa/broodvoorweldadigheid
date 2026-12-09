# 0055 Back-office style after choc-collab

Status: accepted, 2026-11-30. Amends ADR 0023, which now applies to the shop only.

The owner wants the back office to look and work more like choc-collab
(https://github.com/choc-collab/app, MIT), a back office for a single chocolatier. This
is slice A of that plan: the look only. Page layouts, autosave and the dashboard follow
in later slices. The shop keeps style Stempel and is unchanged.

| Choice | Why |
|---|---|
| `design/staff.css`, loaded only by `templates/staff/layout.html` and the gallery. Every selector starts with `.staff-shell`, `.staff-app` or `.staff-rail` (checked by `design_rules`) | The shop cannot pick up the new look by accident. Existing staff pages keep their markup: the shared component classes get a second look inside the shell |
| `base.html` gains empty `head` and `body` blocks. The staff layout replaces the shop header and footer with a side rail | The shop HTML stays byte for byte the same; a test checks shop pages load no staff style |
| Frame tokens: `staff-frame` #ffffff, `staff-nav` #f4f4f2, `staff-text` #000000, `staff-muted` #f5f5f5, `staff-text-muted` #666666, `staff-line` #e0e0e0, `staff-control` #8a8a8a, `staff-destructive` #8c3030 | choc-collab's values. Its border is `rgba(0,0,0,.12)`; tokens are `#rrggbb` only, so `staff-line` is the solid colour it gives on white |
| Fields and controls use `staff-control`, 3.45:1 on white, not the light line | WCAG 1.4.11 asks 3:1 for the edge of a field. Declared as a large-text pair, so the build checks it |
| Status tokens `status-{ok,warn,alert}` with `-bg` and `-edge`: pills, alerts, and a 2px row edge in tables (`Cell::with_edge`) | One set of status colours. The edge colours are decoration next to text, so they have no contrast pair |
| Nine accents `section-{name}-bg` / `-text`: cocoa, peach, sage, blue, lilac, butter, mint, terracotta, taupe. Sage text is #4a663a instead of choc's #4f6b3e | Every accent text is a `[[pair]]` on its background; #4f6b3e is 4.36:1 on sage, below AA. Named `section-`, not `accent-`: the shop has no accent colour |
| `nav::Entry` has an icon and an accent; the layout sets `data-accent` on the shell. staff.css has one rule per accent for primary buttons, the current menu entry, the current tab and the chosen chip; selected items also get an edge in the accent text colour. No accent is black | The design rules forbid custom properties, so choc's `--color-accent` switch becomes one selector list per accent. A test checks each accent has its rule |
| Accent map: Bread Drops (and batches, production) terracotta; recipes peach; ingredients and costing sage; products cocoa; orders blue; customers and Zakelijk lilac; charities and polls butter; pickup locations mint; logboek taupe (ADR 0058); Medewerkers, reports and settings none | The owner's map. Batches and production live under `/staff/bake-days`, so they share its colour |
| Type: Inter only, 14px base, headings weight 450 with tracking -0.02em (-0.03em for h1), table heads 11px uppercase, `.mono-label`, tabular numbers. Letter-spacing tokens may now be negative | choc-collab's type. Other lengths still refuse a minus |
| Shape: pill buttons, tabs and chips; 8px cards, tables and alerts; 6px fields (`radius.input`); 16px dialogs; 1px lines; no stamp borders or soft shadows except the dialog | choc-collab's geometry |
| Focus: 2px dashed black outline on everything focusable; fields get a solid black edge with a 1px inset line instead | choc-collab's rule. Both are black on white or #f4f4f2 |
| Side rail: fixed, icons only below lg (labels stay for screen readers and as a tooltip), icons and labels from lg. A toggle narrows it to icons; app.js sets the `staff_nav=compact` cookie (path `/staff`, a year) and the server reads it, so the next page renders narrow without a flash | No inline scripts are allowed, so the server must know the state. The toggle is a button with `aria-pressed` |
| New macros in `components/staff.html`: `pill`, `mono_label`, `segmented`/`segment`, `chips`/`chip`. Tabs and chips are links with `aria-current` | Server-rendered views and filters are pages, so links fit. Slice B uses them; the gallery shows them now |
| Copied values carry the MIT notice at the top of staff.css and in `THIRD_PARTY_NOTICES.md` | The licence asks for it |

Open:

- The `/staff` entry is still "Medewerkers"; slice C turns it into the Vandaag dashboard.

Changed 2026-12-09: on a touch screen (`pointer: coarse`) buttons, small buttons, fields,
selects, link rows, tabs, chips, toast buttons and the rail's menu rows are at least
`size.target` (44px) high, from one rule set at the end of `design/staff.css`. With a mouse
the denser 36px and 32px sizes stay. The pickup list's own rule from F8 went into it.

Changed 2026-12-09, later: below md (48rem) a bottom bar replaces the rail. It holds
Today, Bread Drops, Orders and Recipes, which a baker opens on a bake or pickup day, and
"More": icon above a short label, size.target plus space.5 high, the current entry marked
with `aria-current`, padded by `env(safe-area-inset-bottom)` (zero while the viewport
meta has no `viewport-fit=cover`, which the shop shares). Orders, not the pickup list:
the pickup list belongs to one Bread Drop and has no address of its own for "the next one".
"More" is a page, `/staff/menu`, not a `<details>` sheet: a page needs no JavaScript, traps
no focus, works the same with a keyboard and a screen reader, and can carry the log-out
form with its CSRF token without putting that on every page. It lists the rest of the
menu in rail order (the rail has no groups), the search, the staff member's name, role,
own links and log out. Both lists come from `nav::entries_for`, and every menu entry now
carries the permission its own page requires, so a role sees no section
it may not open (the rail showed counters links that answered 403); a missing bar section
leaves the bar shorter. On a phone the page, the
toasts and anything scrolled into view (`scroll-margin-bottom`) stay clear of the bar.
