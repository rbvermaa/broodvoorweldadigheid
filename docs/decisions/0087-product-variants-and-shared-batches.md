# 0087 Product variants and shared batches (F3, F4, F7, F10, F14a, F15, F16)

Products on the same published menu with the same recipe share a shop card.
The choices use public product names, finished weights, prices and availability.
Each product keeps its own approval, photos, slicing, stock, price and cart line.
Products without a recipe stay separate. Without JavaScript the card lists
every variant with its own form.

For a new mix, Batches groups remaining pieces by Bread Drop and active recipe
version. The baker confirms the quantities and can leave pieces for a later
mix. A changed plan requires a fresh selection. Existing batches are untouched.
The single-product form in ADR 0042 remains available for arbitrary quantities.

One batch copies one version and has one output per selected product.
Add the dough weights before applying loss. The shared batch has one weigh
sheet, code and bake record. Shaping, actual pieces, waste and labels follow
each output. Label downloads for shared mixes include the net weight and
product ID so two sets of files can coexist under the same batch code.
The production list, orders and pickups retain the product split.
Ingredient needs use the batch once after the deadline and include outstanding
pieces. Costs follow good dough weight under ADR 0045.
