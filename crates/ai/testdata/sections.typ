// Synthetic recipe, no real data: a page with a starter, a dough that uses it, a cinnamon
// sugar, a schmear that uses the sugar, an ingredient for the tin and timing, laid out
// in two columns with a baker's percentage next to every weight.
#set page(width: 595pt, height: auto, margin: 28pt, fill: white)
#set text(font: "Libertinus Serif", size: 10pt)

#let part(title, rows) = [
  #text(weight: "bold", upper(title))
  #table(
    columns: (auto, auto, 1fr),
    stroke: (x, y) => if y == 0 { (bottom: 0.6pt) },
    inset: (x: 4pt, y: 3pt),
    [*Baker's %*], [*Gewicht*], [*Ingrediënt*],
    ..rows.flatten(),
  )
]

#text(size: 22pt, weight: "bold")[Kaneelbroodjes]

#text(weight: "bold")[VOOR 8 BROODJES VAN 120 GRAM]

#columns(2, gutter: 24pt)[
  #part("Desem", (
    ([100%], [60 g], [Warm water]),
    ([100%], [60 g], [Volkoren tarwebloem]),
    ([20%], [12 g], [Tarwedesem]),
  ))
  #part("Deeg", (
    ([50%], [200 g], [Tarwebloem]),
    ([50%], [200 g], [Patentbloem]),
    ([12%], [48 g], [Suiker]),
    ([10%], [40 g], [Melkpoeder]),
    ([15%], [60 g], [Eieren]),
    ([35%], [140 g], [Lauw water]),
    ([33%], [132 g], [Gevoede desem (hierboven)]),
    ([2%], [8 g], [Zout]),
    ([1%], [4 g], [Instantgist]),
    ([25%], [100 g], [Boter]),
    ([10%], [40 g], [Zonnebloemolie]),
  ))
  #colbreak()
  #part("Kaneelsuiker", (
    ([100%], [100 g], [Suiker]),
    ([8%], [8 g], [Kaneel]),
    ([2%], [2 g], [Zout]),
  ))
  #part("Kaneelboter", (
    ([100%], [120 g], [Zachte boter]),
    ([100%], [120 g], [Kaneelsuiker (hierboven)]),
  ))
  #text(weight: "bold")[EXTRA]

  50 g zachte boter (voor de vorm)

  #text(weight: "bold")[PLANNING]

  *Dag 1:* desem voeden, deeg maken en laten rijzen, een nacht in de koelkast.

  *Dag 2:* verdelen, vormen, narijzen en bakken.
]

#align(center)[#text(style: "italic")[Recept gaat verder]]
