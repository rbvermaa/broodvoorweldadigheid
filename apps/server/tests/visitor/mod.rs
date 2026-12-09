use std::sync::Arc;

use db::PgPool;
use server::session;
use tower_sessions::Session;

/// A session in the store without a login, as a visitor with a cart has, or as someone
/// planted it in the browser. Returns the `Cookie` header value.
pub async fn stored_session(pool: &PgPool) -> String {
    let session = Session::new(None, Arc::new(session::store(pool.clone())), None);
    session.insert("planted", true).await.expect("insert");
    session.save().await.expect("save session");
    let id = session.id().expect("saved session has an id");
    format!("{}={id}", session::COOKIE_NAME)
}
