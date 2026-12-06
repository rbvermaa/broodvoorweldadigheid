# 0065 Drop alerts can be switched off; the shop links to the newsletter

Status: accepted, 2026-12-06. Adds to ADR 0021.

Owner, 2026-12-06: the shop's SMTP relay is for transactional mail only, and the mailing
list stays on the owner's existing newsletter system for now. So the shop's own drop
alerts (F9a) get a switch, and the shop can link to the newsletter's sign-up page. The
owner switches the alerts back on later.

The newsletter is run by the owner outside this system. The shop only links to it: no
embedded form, no script, no request to another host, and no subscriber or customer data
goes from the shop to it. The CSP stays as it is.

| Choice | Why |
|---|---|
| Two settings on `/staff/settings`, each saving on its own (ADR 0056): "Bread Drop alerts from the shop" (`company.drop_alerts`, default on; off since the amendment below) and "Newsletter sign-up link" (`company.newsletter_url`, empty by default) | On by default keeps the behaviour and the tests of ADR 0021; the owner switches it off |
| The link must be `https://` plus a host name with a dot, plain ASCII without spaces or quotes, at most 300 characters; empty means no link. `catalog::company::NewsletterUrl` checks it, and a database check refuses anything not starting with `https://` | It becomes an `href` on every shop page. No new crate for one field |
| With a link set, the footer of every shop page shows "Nieuwsbrief" with `rel="noopener"`, whether alerts are on or off. With alerts on, the sign-up page stays as it is | The two can run side by side while the owner moves over |
| Off: the alert step of the jobs tick queues nothing and writes no `drop_alert_sent` row | Nothing is recorded as sent that was not |
| Off: `GET` and `POST /meldingen` answer 200 with a page that says alerts go through the newsletter, with the link when set. The link to the sign-up page on the bread vote page becomes the newsletter link (or goes). The account page hides the drop-alert checkbox unless the address is subscribed, and never signs anyone up | No dead ends, and no new subscribers for a list that sends nothing |
| Off: confirmation links and unsubscribe links (page and one-click POST) work as before. Subscribers are kept | People must always be able to unsubscribe; the list is there when the owner switches back on |
| Switching off deletes the drop alerts still pending in the outbox. Other mail (sign-up confirmations, order mail) is not touched | Off means no more bulk mail through the relay. Alerts normally leave within the minute they are queued, so this only catches retries |
| Switching on writes a `drop_alert_sent` row with 0 recipients for every alert that is due at that moment: "menu published" for a draft whose menu time has passed, "ordering open" for an open drop or a draft whose opening time has passed. Only moments after the switch-on alert: a menu that goes online later, a drop that opens later | No burst of stale mail. A manual opening has no stored time, so "after the switch" cannot be compared against a timestamp; marking what is due at the switch gives the same rule without one |
| `jobs::drop_alerts::switch` does both in one transaction that locks the company row `FOR UPDATE`; queuing one alert reads it `FOR SHARE` first | An alert being queued while the owner switches is either committed and then withdrawn, or sees the switch and queues nothing |
| The shop pages read both settings through a cache of 30 seconds per server, like the donation page switch; the sign-up routes read the database | A footer link costs no query per page; the routes follow the switch at once |

Consequences:

- Switching off and on again by mistake drops alerts that were pending or due in between.
  They are not sent later.
- A subscriber who confirms while alerts are off is told the news goes through the
  newsletter.

Amended 2026-12-06 (owner): the alerts are **off until the owner switches them on**. The
owner starts with the external newsletter, so a fresh install must not send or take
sign-ups by itself. A second migration sets the column default to false and sets the
existing row to false; there is no production data yet, so nobody's choice is overwritten.
The first migration is left as it was. Tests that need the alerts switch them on first.
While the server cannot read the setting it shows the shop as with alerts off.

| Choice | Why |
|---|---|
| With alerts off, the bake day page in the back office shows a card "Newsletter mail": the subject and plain text of the alert the shop would have sent, each with a Copy button. With alerts on the card is not shown | The owner pastes each Bread Drop mail into the newsletter by hand. Hidden when on: the shop sends the mail itself, and one rule is simpler than a collapsed card |
| The text comes from `Composer::drop_mail`, which builds the same parts as `Composer::drop_alert` from one `notify::DropNews`; `jobs::drop_alerts::news` fills it for both. It ends before the footer: no unsubscribe link, no "why you get this", no company line | The copy and the real alert cannot drift. The newsletter tool adds its own footer and unsubscribe link |
| Kinds offered: "menu published" for a draft whose menu goes online before ordering opens (the tick sends no menu alert otherwise), "ordering open" for an open drop or a draft with an opening time; none for production-only drops, after the deadline, or once ordering has closed. A drop without a pickup slot gets a line saying the mail needs one. When the mail cannot be composed (a shop address without https) the card says so and the page still opens | The owner can prepare the newsletter before the moment itself; the alert tick only sends at the moment |
| The alert's menu lines now carry the price ("Desem wit, € 6,50"; for pay what you want "kies zelf je prijs (wij stellen € 6,50 voor)") | The owner asked for prices in the mail, and the alert and the copy share the text |
| With alerts off the empty votes page says only "Kijk later nog eens." | Its usual line offers the Bread Drop alerts, which the shop is not sending |
