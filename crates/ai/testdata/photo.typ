// A phone photo of a printed recipe: a low-resolution render of another page, scaled up
// (blurred), turned a little and lit unevenly. Pass the render as `--input src=<png>`.
#set page(width: 480pt, height: 640pt, margin: 0pt,
  fill: gradient.linear(rgb("#8a7f70"), rgb("#5e5548"), angle: 35deg))
#place(center + horizon, rotate(-4deg, box(
  fill: white,
  inset: 6pt,
  stroke: 0.5pt + rgb("#bbb"),
  image(sys.inputs.src, width: 400pt),
)))
#place(top + left, rect(width: 100%, height: 100%,
  fill: gradient.radial(rgb("#ffffff00"), rgb("#00000040"), center: (35%, 30%), radius: 90%)))
