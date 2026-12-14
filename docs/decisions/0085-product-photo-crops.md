# 0085 Reversible product photos (F4, F10)

The whole loaf and crumb are independent, optional photos. Staff can crop either
on upload or later. Coordinates are fractions of the oriented image in
ten-thousandths. The editor previews the selection locally. The server validates
it and generates both public JPEGs. Shop cards show the entire selection.

The uncropped source is the metadata-free JPEG of up to 1600 pixels from ADR
0080. A full photo already has this JPEG as its large image. A first crop
keeps it in a private column, including on an existing product. Further edits
always start there. Reset restores those bytes, and replacement or removal
discards that source. Database backups include it.

Only staff allowed to upload can read the source. Its revision protects a
later save against a concurrent edit or replacement. Public photo URLs use
the revision to refresh cached thumbnails and enlargements.
