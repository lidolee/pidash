//! Validating path extractors and helpers shared by the audio handlers.

use std::path::PathBuf;

use axum::{
    extract::{FromRequestParts, Path},
    http::request::Parts,
};

use crate::db::{self, PlaylistId, YtId};
use crate::error::AppError;
use crate::{audio, AppState};

// ------------------------------ Extractors ------------------------------

/// `{id}` as a validated [`PlaylistId`]. Anything invalid (`..`, `/`, Unicode, …) gets a 400
/// in the common JSON error envelope BEFORE a handler runs.
pub(super) struct PlaylistPath(pub(super) PlaylistId);

impl<S: Send + Sync> FromRequestParts<S> for PlaylistPath {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let Path(raw) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|e| AppError::BadRequest(e.body_text()))?;
        PlaylistId::parse(&raw)
            .map(Self)
            .map_err(|e| AppError::BadRequest(e.to_string()))
    }
}

/// `{id}/…/{yt_id}` as a validated [`PlaylistId`] and [`YtId`] (400 otherwise).
pub(super) struct TrackPath(pub(super) PlaylistId, pub(super) YtId);

impl<S: Send + Sync> FromRequestParts<S> for TrackPath {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let Path((pl, yt)) = Path::<(String, String)>::from_request_parts(parts, state)
            .await
            .map_err(|e| AppError::BadRequest(e.body_text()))?;
        let pl = PlaylistId::parse(&pl).map_err(|e| AppError::BadRequest(e.to_string()))?;
        let yt = YtId::parse(&yt).map_err(|e| AppError::BadRequest(e.to_string()))?;
        Ok(Self(pl, yt))
    }
}

/// `{yt_id}` as a validated [`YtId`] (400 otherwise).
pub(super) struct VideoPath(pub(super) YtId);

impl<S: Send + Sync> FromRequestParts<S> for VideoPath {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, AppError> {
        let Path(raw) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|e| AppError::BadRequest(e.body_text()))?;
        YtId::parse(&raw)
            .map(Self)
            .map_err(|e| AppError::BadRequest(e.to_string()))
    }
}

// ------------------------------ Helpers ------------------------------

pub(super) fn unknown_playlist() -> AppError {
    AppError::NotFound("unknown playlist".into())
}

pub(super) fn unknown_track() -> AppError {
    AppError::NotFound("unknown song".into())
}

/// The playlist, or 404.
pub(super) fn require_playlist(
    state: &AppState,
    id: &PlaylistId,
) -> Result<db::Playlist, AppError> {
    db::try_get_playlist(&state.db, id.as_str())?.ok_or_else(unknown_playlist)
}

/// Is `id` the source that is playing? The favorites are a source of their own, even where they
/// draw from this playlist.
pub(super) fn is_source(state: &AppState, id: &PlaylistId) -> Result<bool, AppError> {
    Ok(db::ambient_source(&state.db)? == id.as_str())
}

/// Rebuilds the ambient plan. On a database error (500) the old plan stays in place.
pub(super) fn rebuild(state: &AppState) -> Result<(), AppError> {
    audio::try_rebuild_plan(&state.db, &state.plan)?;
    Ok(())
}

/// [`rebuild`] after a change of the songs of `id`, if they can be playing.
pub(super) fn rebuild_for(state: &AppState, id: &PlaylistId) -> Result<(), AppError> {
    audio::try_rebuild_plan_for(&state.db, &state.plan, id)?;
    Ok(())
}

/// Path of a track's cached file if it really is on disk (the same condition under which
/// `resolve_plan` adds it to the plan).
pub(super) fn cached_track_path(t: &db::Track) -> Option<PathBuf> {
    crate::library::file_path(&audio::media_dir(), &t.file).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    #[tokio::test]
    async fn track_routes_validate_both_ids() {
        let app = TestApp::new();
        db::try_insert_playlist(&app.state.db, "p", "P", "").unwrap();
        for uri in [
            "/api/v1/playlists/p/tracks/..%2F..%2Fx",
            "/api/v1/playlists/p/tracks/a.mp3",
            "/api/v1/playlists/..%2Fp/tracks/abc",
        ] {
            let (status, body) = request(&app.router, Method::DELETE, uri, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        }
        for uri in [
            "/api/v1/playlists/%2Fetc/rename",
            "/api/v1/playlists/%2Fetc/modes",
            "/api/v1/playlists/%2Fetc/sync",
            "/api/v1/playlists/%2Fetc/order",
            "/api/v1/playlists/%2Fetc/add",
        ] {
            let (status, _) = request(&app.router, Method::POST, uri, Some(json!({}))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        }
        let (status, _) = request(
            &app.router,
            Method::GET,
            "/api/v1/playlists/..%2Fx/tracks",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}
