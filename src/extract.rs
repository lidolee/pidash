//! What the handlers of the core and of the plugins read from a request.

use axum::extract::{FromRequest, Request};
use axum::Json;

use crate::error::AppError;

/// JSON body of every handler. Its rejection (syntax, type, missing content type) is always a
/// 400 in the JSON envelope; axum's own `Json` would answer 400, 415 or 422 in plain text,
/// depending on the case.
pub(crate) struct JsonBody<T>(pub T);

impl<S, T> FromRequest<S> for JsonBody<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, AppError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| Self(v))
            .map_err(|e| AppError::BadRequest(e.body_text()))
    }
}

/// Actors a client may *declare* with `?actor=`. `system` is missing on purpose: that is how the
/// server logs its own actions (e.g. snapserver watcher, scheduler), and a client must not
/// impersonate the server.
pub(crate) const DECLARABLE_ACTORS: &[&str] = &["manual", "routine", "automatic"];

/// Optional `actor` query parameter: the client *declares* on whose behalf it acts (dashboard
/// button = `manual`, desk routine = `routine`). If it is missing or not in
/// [`DECLARABLE_ACTORS`], nothing is guessed: `external` (from outside, intent unknown) is
/// logged.
///
/// **Trust model:** this is a *declaration*, not authentication: any internal (LAN) client can
/// claim to be `manual`. For requests from outside the LAN (foreign peer address) the middleware
/// [`crate::web::actor_guard`] removes the parameter before a handler sees it, so they are
/// always logged as `external`.
#[derive(serde::Deserialize, Default)]
#[serde(default)]
pub(crate) struct ActorParam {
    pub(crate) actor: Option<String>,
}

pub(crate) fn declared_actor(ap: &ActorParam) -> &'static str {
    ap.actor
        .as_deref()
        .and_then(|a| DECLARABLE_ACTORS.iter().copied().find(|c| *c == a))
        .unwrap_or("external")
}
