//! What one visitor of the shop can hold without paying.

use std::net::IpAddr;

use db::time::to_micros;
use domain::{CustomerId, OrderId};
use jiff::Timestamp;
use sqlx::PgConnection;

use crate::Error;
use crate::cart::{Cart, CartError};

/// Most pieces of one product in one order placed in the shop. Staff orders keep
/// [`crate::cart::MAX_QTY`].
pub const SHOP_MAX_QTY: u32 = 12;
/// Most orders waiting for payment within their hold for one email address.
pub const MAX_HOLDS_PER_EMAIL: i64 = 2;
/// Most orders waiting for payment within their hold placed from one client address.
pub const MAX_HOLDS_PER_CLIENT: i64 = 4;

pub(crate) fn ensure_shop_qty(cart: &Cart) -> Result<(), CartError> {
    match cart.lines().find(|(_, line)| line.qty > SHOP_MAX_QTY) {
        Some((product, _)) => Err(CartError::TooMany(product)),
        None => Ok(()),
    }
}

/// Refuses a further hold for `customer` or `client` at `now`. The caller holds the
/// customer row lock and the year's order number lock: the first keeps checkouts of one
/// email apart, the second all checkouts, so two at once cannot both take the last hold.
pub(crate) async fn ensure_room_for_hold(
    conn: &mut PgConnection,
    customer: CustomerId,
    client: IpAddr,
    now: Timestamp,
) -> Result<(), Error> {
    let held = sqlx::query!(
        r#"SELECT count(*) FILTER (WHERE o.customer_id = $1) AS "by_email!",
            count(*) FILTER (WHERE c.client = $2) AS "by_client!"
        FROM "order" o LEFT JOIN order_hold_client c ON c.order_id = o.id
        WHERE o.status = 'pending_payment'
            AND o.hold_expires_at > timestamptz 'epoch' + $3::bigint * interval '1 microsecond'
            AND (o.customer_id = $1 OR c.client = $2)"#,
        customer.get(),
        client.to_string(),
        to_micros(now),
    )
    .fetch_one(conn)
    .await?;
    if held.by_email >= MAX_HOLDS_PER_EMAIL || held.by_client >= MAX_HOLDS_PER_CLIENT {
        return Err(Error::TooManyHolds);
    }
    Ok(())
}

pub(crate) async fn remember_client(
    conn: &mut PgConnection,
    order: OrderId,
    client: IpAddr,
) -> Result<(), Error> {
    sqlx::query!(
        "INSERT INTO order_hold_client (order_id, client) VALUES ($1, $2)",
        order.get(),
        client.to_string(),
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes the client address of every order whose hold has ended at `now`: paid,
/// cancelled or run out.
pub(crate) async fn forget_clients(conn: &mut PgConnection, now: Timestamp) -> Result<(), Error> {
    sqlx::query!(
        r#"DELETE FROM order_hold_client c USING "order" o
        WHERE o.id = c.order_id
            AND (o.status <> 'pending_payment'
                OR o.hold_expires_at <= timestamptz 'epoch' + $1::bigint * interval '1 microsecond')"#,
        to_micros(now),
    )
    .execute(conn)
    .await?;
    Ok(())
}
