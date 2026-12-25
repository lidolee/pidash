//! Audio part of API v1: status, playlists, ambient source, volume of the speaker and the live
//! stream as server-sent events (`live::audio_events`).
//!
//! **Security:** every id of a playlist or video in a path goes through the extractors
//! [`PlaylistPath`], [`TrackPath`] and [`VideoPath`], which only let a validated
//! [`PlaylistId`]/[`YtId`] pass (400 otherwise). Before any file system access the entry must
//! exist in the database (404 otherwise). The id of a radio station is looked up in the fixed
//! list of stations.
//!
//! **Errors:** handlers return `Result<Response, AppError>`; a database error becomes a
//! 500, never a silently empty list or a `200 "ok"`.
//!
//! **Live push:** every mutating handler calls `notify_playlists_changed`, so open pages
//! reload at once instead of waiting for the next poll.
//!
//! [`PlaylistPath`]: extract::PlaylistPath
//! [`TrackPath`]: extract::TrackPath
//! [`VideoPath`]: extract::VideoPath
//! [`PlaylistId`]: crate::db::PlaylistId
//! [`YtId`]: crate::db::YtId

mod ambient;
mod extract;
mod playlists;
mod status;
mod tracks;
mod volume;

use std::sync::Arc;

use axum::response::Response;

use crate::error::AppError;
use crate::{live, AppState};

pub(super) use playlists::MAX_PLAYLISTS;

use ambient::{api_ambient_get, api_ambient_set, api_transport};
use playlists::{
    api_playlist_add, api_playlist_delete, api_playlist_modes, api_playlist_rename,
    api_playlist_reorder_lists, api_playlist_sync, api_playlists,
};
use status::{api_downloads, api_nowplaying, api_radio_favorite, api_radio_list, api_status};
use tracks::{
    api_favorite_play, api_favorites, api_playlist_add_url, api_playlist_reorder, api_track_delete,
    api_track_favorite, api_track_play, api_track_retry, api_tracks,
};
use volume::{api_volume_down, api_volume_get, api_volume_mute, api_volume_set, api_volume_up};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{delete, get, post};
    axum::Router::new()
        .route("/api/v1/status", get(api_status))
        .route(
            "/api/v1/playlists",
            get(api_playlists).post(api_playlist_add),
        )
        // Order of the playlists in the overview. axum matches the static segment "reorder"
        // before the {id} parameter.
        .route(
            "/api/v1/playlists/reorder",
            post(api_playlist_reorder_lists),
        )
        .route("/api/v1/playlists/{id}", delete(api_playlist_delete))
        .route("/api/v1/playlists/{id}/rename", post(api_playlist_rename))
        .route("/api/v1/playlists/{id}/modes", post(api_playlist_modes))
        .route("/api/v1/playlists/{id}/sync", post(api_playlist_sync))
        // Tracks: list, append a video or playlist URL (browser extension), reorder, delete.
        .route("/api/v1/playlists/{id}/tracks", get(api_tracks))
        .route("/api/v1/playlists/{id}/add", post(api_playlist_add_url))
        .route("/api/v1/playlists/{id}/order", post(api_playlist_reorder))
        .route(
            "/api/v1/playlists/{id}/tracks/{yt_id}",
            delete(api_track_delete),
        )
        // Favorite is only a mark; play starts this very track.
        .route(
            "/api/v1/playlists/{id}/tracks/{yt_id}/favorite",
            post(api_track_favorite),
        )
        .route(
            "/api/v1/playlists/{id}/tracks/{yt_id}/play",
            post(api_track_play),
        )
        .route(
            "/api/v1/playlists/{id}/tracks/{yt_id}/retry",
            post(api_track_retry),
        )
        .route(
            "/api/v1/ambient",
            get(api_ambient_get).post(api_ambient_set),
        )
        .route("/api/v1/volume", get(api_volume_get).post(api_volume_set))
        .route("/api/v1/volume/up", post(api_volume_up))
        .route("/api/v1/volume/down", post(api_volume_down))
        .route("/api/v1/volume/mute", post(api_volume_mute))
        // Live stream (SSE): unnamed volume snapshots plus the named events `nowplaying`
        // and `playlists`.
        .route("/api/v1/audio/events", get(live::audio_events))
        // Transport (play/pause/next) and the current track.
        .route("/api/v1/audio/transport", post(api_transport))
        .route("/api/v1/audio/nowplaying", get(api_nowplaying))
        .route("/api/v1/downloads", get(api_downloads))
        .route("/api/v1/favorites", get(api_favorites))
        .route("/api/v1/favorites/{yt_id}/play", post(api_favorite_play))
        // Built-in internet radio stations; one is selected through /ambient `source`.
        .route("/api/v1/radio", get(api_radio_list))
        .route("/api/v1/radio/{id}/favorite", post(api_radio_favorite))
}

type ApiResult = Result<Response, AppError>;

#[cfg(test)]
mod tests {
    use crate::bus::LiveEvent;
    use crate::db;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};

    pub(super) fn app_with_track(file: &str) -> TestApp {
        let app = TestApp::new();
        db::try_insert_playlist(&app.state.db, "p", "P", "").unwrap();
        db::try_upsert_track(&app.state.db, "p", "abc", Some("A"), file, 1, Some(9)).unwrap();
        app
    }

    // ----------------- HTTP: live push and now playing -----------------

    #[tokio::test]
    async fn mutating_handlers_announce_playlist_changes() {
        let app = app_with_track("abc.mp3");
        let mut rx = app.state.infra.live.subscribe();
        let calls: [(Method, &str, Option<Value>, &str); 6] = [
            (
                Method::POST,
                "/api/v1/playlists",
                Some(json!({"name": "New", "url": ""})),
                "created",
            ),
            (
                Method::POST,
                "/api/v1/playlists/p/rename",
                Some(json!({"name": "Q"})),
                "renamed",
            ),
            (
                Method::POST,
                "/api/v1/playlists/p/modes",
                Some(json!({"shuffle": false})),
                "modes",
            ),
            (
                Method::POST,
                "/api/v1/playlists/reorder",
                Some(json!({"order": ["p"]})),
                "reordered",
            ),
            (
                Method::POST,
                "/api/v1/playlists/p/order",
                Some(json!({"order": ["abc"]})),
                "order",
            ),
            (
                Method::POST,
                "/api/v1/ambient",
                Some(json!({"source": "local"})),
                "ambient",
            ),
        ];
        for (m, uri, body, reason) in calls {
            let (status, b) = request(&app.router, m, uri, body).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {b}");
            assert_eq!(
                rx.try_recv().unwrap(),
                LiveEvent::Playlists(reason),
                "{uri}"
            );
        }
        let (status, _) = request(
            &app.router,
            Method::DELETE,
            "/api/v1/playlists/p/tracks/abc",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            rx.try_recv().unwrap(),
            LiveEvent::Playlists("track_deleted")
        );
        // Unknown track: 404, not a silent 200.
        let (status, _) = request(
            &app.router,
            Method::DELETE,
            "/api/v1/playlists/p/tracks/abc",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sse_route_sends_named_events() {
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let app = TestApp::new();
        let resp = app
            .router
            .clone()
            .oneshot(crate::test_support::build_request(
                Method::GET,
                "/api/v1/audio/events",
                None,
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut body = resp.into_body();
        let mut text = String::new();
        while !text.contains("event: nowplaying") {
            let frame = body.frame().await.unwrap().unwrap();
            if let Ok(d) = frame.into_data() {
                text.push_str(&String::from_utf8_lossy(&d));
            }
        }
        assert!(text.contains("data: {"), "{text}");
    }
}
