# 0080 Product photos and checkout changes (F1a, F3, F4, F10)

ADR 0085 extends this flow with reversible cropping and a private, resized source.

Each product can have a whole-loaf photo and a crumb photo. The editor accepts one JPEG, PNG or WebP at a time through the same authenticated multipart flow as recipe import. HEIC needs conversion first. The server limits uploads to 12 MiB, 25 million pixels and 8192 pixels per side. One blocking task at a time decodes, applies the orientation and re-encodes to JPEG with longest sides up to 640 and 1600 pixels. Neither the original nor its metadata is kept.

The two JPEGs live in PostgreSQL so the database snapshot and table fingerprints cover them together. The public route checks the published menu of the requested Bread Drop. Replacing a photo changes it on every drop. The existing weight is shown as approximate. Taste and texture are optional Dutch text. The allergen approval stays separate.

Checkout uses one form. The pickup and charity controls sit with the total and belong to that form even without JavaScript. Change buttons send the current form fields to a separate basket action and redisplay them. A stock conflict offers a lower quantity or removal. If payment creation failed, the editor excludes this session's replaceable hold from stock and pickup counts. Changing the basket never starts a payment. Only the pay action replaces the hold and checks capacity under the existing locks.
