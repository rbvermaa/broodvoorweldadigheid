# Back office: the company address for labels
settings-address-title = Bakery details
settings-customer-options = Customer options
settings-pickup-changes = Let signed-in customers change pickup slots before the order deadline
settings-waitlist = Offer one-off email alerts for sold-out bread
settings-kvk = KvK number
settings-kvk-invalid = Enter the eight digits of your KvK number.
settings-address = Address
settings-address-hint = Street, postcode and town on one line. Without an address you can’t make labels.
# $max: 200
settings-address-too-long = Use { $max } characters at most.

# Back office: a product's label settings
# $product: Granola
product-labels-title = Label for { $product }
product-labels-link = Label details
product-labels-intro = What goes on the label besides the allergens and ingredients. A product label needs a shelf life and storage advice; a freezer label needs a freezer life.
product-labels-packaged = Sold packaged (gets a product label)
product-labels-shelf-life = Shelf life (days)
product-labels-shelf-life-hint = Best before = bake date plus this number of days.
product-labels-storage = Storage advice
product-labels-storage-hint = For example: Store in a cool, dry place.
product-labels-freezer-days = Freezer life (days)
product-labels-freezer-days-hint = Best before on the freezer label = freezing date plus this number of days. Empty = no freezer label.
# $max: 3650
product-labels-days-invalid = Enter a whole number of days, from 1 to { $max }.
# $max: 200
product-labels-storage-too-long = Use { $max } characters at most.

# Back office: a batch's label files
batch-labels-link = Labels for the Niimbot
# $code: 261205-2
batch-labels-title = Labels for batch { $code }
batch-labels-intro = Download the PNG and print it with the Niimbot app, or import the CSV into the app. The number of copies is shown.
batch-labels-check = Check this batch’s allergens and ingredients
batch-labels-product = Product label
batch-labels-freezer = Freezer label
batch-labels-copies = Copies: { $n }
batch-labels-file-whole = PNG, { $width } × { $length } mm
batch-labels-file-front = PNG front, { $width } × { $length } mm
batch-labels-file-back = PNG back, { $width } × { $length } mm
batch-labels-file-csv = CSV to import into the Niimbot app
batch-labels-frozen = Pieces in the freezer
batch-labels-frozen-hint = Good pieces from this batch that go into the freezer; one freezer label per piece. 0 removes them.
batch-labels-error-frozen = Enter a whole number, no more than the good pieces.
batch-labels-error-fewer-than-frozen = There are more pieces in the freezer than there would be good pieces. Change the number in the freezer first.
batch-labels-gap-address = There’s no address in the settings yet. No label can be printed.
batch-labels-gap-packaged = This product isn’t sold packaged. Turn that on in the product’s label details.
batch-labels-gap-shelf-life = Fill in the shelf life in the product’s label details first.
batch-labels-gap-storage = Fill in the storage advice in the product’s label details first.
batch-labels-gap-freezer-days = Fill in the freezer life in the product’s label details first.
batch-labels-gap-not-baked = Fill in the pieces out of the oven on the batch first.
batch-labels-gap-no-pieces = This batch has no good pieces.
batch-labels-gap-no-frozen = Enter below how many pieces go into the freezer.
batch-labels-too-long = The text doesn’t fit on the longest label, not even split over front and back.
batch-labels-too-wide = A word on the label is too long for its width. Shorten the product name or the ingredient’s label name.
batch-labels-unprintable = The label has a character that can’t be printed, such as an emoji. Change the product name, the ingredients or the storage advice.
