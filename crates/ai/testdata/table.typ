// Synthetic recipe, no real data: a clean screenshot of a recipe app with a table.
#set page(width: 390pt, height: auto, margin: 18pt, fill: rgb("#f7f7f5"))
#set text(font: "Inter", size: 10pt)

#text(size: 16pt, weight: "bold")[Spelt-volkoren desembrood]
#v(2pt)
#text(fill: rgb("#666"))[Brood · 2 broden · Deeggewicht: 985,5 g]

#table(
  columns: (1fr, auto, auto),
  stroke: (x, y) => if y == 0 { (bottom: 1pt) } else { (bottom: 0.4pt + rgb("#ccc")) },
  align: (left, right, right),
  inset: 6pt,
  table.header([*Ingrediënt*], [*Gewicht*], [*Bakkers%*]),
  [Speltbloem], [400 g], [80%],
  [Volkoren speltmeel], [100 g], [20%],
  [Water], [360 g], [72%],
  [Desem (100% hydratatie)], [100 g], [20%],
  [Zout], [10,5 g], [2,1%],
  [Honing], [15 g], [3%],
)

#text(weight: "bold")[Werkwijze]
+ Meng bloem en water, autolyse 45 minuten.
+ Voeg desem, zout en honing toe en kneed 8 minuten.
+ Vier keer rekken en vouwen, om de 30 minuten.
+ Bulkrijs tot +50%, ongeveer 4 uur bij 24 °C.
+ Opbollen, in de rijsmand en een nacht in de koelkast.
+ Bak 20 minuten op 250 °C met deksel, daarna 25 minuten op 230 °C zonder.
