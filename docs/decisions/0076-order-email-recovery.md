# 0076 Order email recovery

A failed email must leave a successful payment intact (F5, F9). Opening an online drop requires the bakery address and KvK number. The owner can repair missing and failed confirmations from Today. Retrying locks the order and checks eligibility again. A saved donation gets a fresh choice token in the same transaction. An already queued message stays with the automatic sender.

The relay accepting a confirmation records the order ID and time separately. Deleting the outbox body cannot turn an old success into a missing email. The repair list includes uncollected orders until the pickup window ends, including advance business bookings. Cancelled drops and fully refunded charity invoices are excluded. Other failed messages appear in counts. Login links, alerts and expired notices cannot be replayed by staff.

The backup command records a timestamp only when all configured repositories succeed. An absent timestamp means unknown. The web server reads the time without access to the repositories.

The sender takes the order key lock needed by the delivery receipt before it
contacts the relay. It skips orders locked for a move or cancellation. This
keeps those transactions from waiting on each other after SMTP accepts mail.
