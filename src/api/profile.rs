//! `/api/v1/profile`: the owner. Only for the owner ([`crate::login`]).

use std::sync::Arc;

use axum::extract::Extension;
use axum::Json;
use serde::Serialize;

use crate::error::AppError;
use crate::login::Visitor;
use crate::AppState;

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    axum::Router::new().route("/api/v1/profile", axum::routing::get(profile))
}

#[derive(Serialize)]
struct ProfileDto {
    username: String,
}

async fn profile(Extension(v): Extension<Visitor>) -> Result<Json<ProfileDto>, AppError> {
    let none = || AppError::NotFound("Nobody is signed in on this PiDash.".into());
    Ok(Json(ProfileDto {
        username: v.gate.user().ok_or_else(none)?,
    }))
}
