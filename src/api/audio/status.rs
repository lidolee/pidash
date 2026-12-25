//! Read-only overviews: overall status, radio stations, now playing and downloads.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    response::IntoResponse,
    Json,
};

use super::ApiResult;
use crate::api::shared::JsonBody;
use crate::db::{self};
use crate::error::AppError;
use crate::i18n;
use crate::{audio, now_playing, AppState};

// ------------------------------ Radio and status ------------------------------

#[derive(serde::Serialize)]
struct RadioStationDto {
    favorite: bool,
    /// Heading in the player ([`crate::radio::GROUPS`]).
    group: &'static str,
    id: &'static str,
    name: &'static str,
}

/// kv: favorite stations (JSON list of their ids).
const KV_RADIO_FAVORITES: &str = "radio_favorites";

fn favorites_of(stored: Option<String>) -> Vec<String> {
    stored
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}

/// Built-in radio stations. Like a playlist, one is selected through POST /api/v1/ambient
/// with `source` = station id.
pub(super) async fn api_radio_list(State(state): State<Arc<AppState>>) -> ApiResult {
    let favorites = favorites_of(db::try_kv_get(&state.db, KV_RADIO_FAVORITES)?);
    let list: Vec<RadioStationDto> = crate::radio::GROUPS
        .iter()
        .flat_map(|g| g.stations.iter().map(move |s| (g.id, s)))
        .map(|(group, s)| RadioStationDto {
            favorite: favorites.iter().any(|f| f == s.id),
            group,
            id: s.id,
            name: s.name,
        })
        .collect();
    Ok(Json(list).into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct FavoriteReq {
    favorite: bool,
}

/// Marks or unmarks a station as favorite. Only a mark, playback is unaffected.
pub(super) async fn api_radio_favorite(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    JsonBody(b): JsonBody<FavoriteReq>,
) -> ApiResult {
    if crate::radio::station(&id).is_none() {
        return Err(AppError::NotFound("unknown station".into()));
    }
    db::try_kv_update(&state.db, KV_RADIO_FAVORITES, |old| {
        let mut list = favorites_of(old);
        list.retain(|f| *f != id);
        if b.favorite {
            list.push(id.clone());
        }
        vec![(
            KV_RADIO_FAVORITES.into(),
            serde_json::json!(list).to_string(),
        )]
    })?;
    state.notify_playlists_changed("radio");
    Ok(Json(serde_json::json!({ "favorite": b.favorite })).into_response())
}

/// Ambient part of the overall status (fields in alphabetical order).
#[derive(serde::Serialize)]
struct StatusAmbientDto {
    shuffle: bool,
    source: String,
    tracks: usize,
}

/// Space on the media file system.
#[derive(serde::Serialize)]
struct StatusMediaDiskDto {
    avail_bytes: u64,
    free_percent: f64,
    total_bytes: u64,
}

/// Overall status (fields in alphabetical order). `media_disk` is `null` when it could not
/// be measured; the UI then shows "–" instead of an invented number.
#[derive(serde::Serialize)]
struct StatusDto {
    ambient: StatusAmbientDto,
    media_disk: Option<StatusMediaDiskDto>,
    volume_percent: u8,
}

/// Overall status for the dashboard.
pub(super) async fn api_status(State(state): State<Arc<AppState>>) -> ApiResult {
    let source = db::ambient_source(&state.db)?;
    let shuffle = db::try_kv_flag(&state.db, "ambient_shuffle")?;
    let tracks = state.plan.read().files.len();
    let vol = state.settings.read().volume_percent;
    let media_disk = crate::storage::media_disk(&audio::media_dir())
        .await
        .map(|d| StatusMediaDiskDto {
            avail_bytes: d.avail_bytes,
            free_percent: d.free_percent(),
            total_bytes: d.total_bytes,
        });
    Ok(Json(StatusDto {
        ambient: StatusAmbientDto {
            shuffle,
            source,
            tracks,
        },
        media_disk,
        volume_percent: vol,
    })
    .into_response())
}

/// Current ambient track (with its title) and pause state. The same JSON as the SSE event
/// `nowplaying`; both come from `now_playing::dto`.
pub(super) async fn api_nowplaying(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(now_playing::dto(&state))
}

/// Running, waiting and failed downloads (progress per video) for the initial page load;
/// later changes arrive as SSE `event: download`.
pub(super) async fn api_downloads(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    i18n::json(state.infra.downloads.snapshot(), &["error"])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::audio::tests::app_with_track;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    #[test]
    fn status_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&StatusDto {
                ambient: StatusAmbientDto {
                    shuffle: true,
                    source: "lofi".into(),
                    tracks: 12,
                },
                media_disk: Some(StatusMediaDiskDto {
                    avail_bytes: 450,
                    free_percent: 45.0,
                    total_bytes: 1000,
                }),
                volume_percent: 80,
            })
            .unwrap(),
            serde_json::to_string(&json!({
                "ambient": { "source": "lofi", "shuffle": true, "tracks": 12 },
                "media_disk": { "avail_bytes": 450, "free_percent": 45.0, "total_bytes": 1000 },
                "volume_percent": 80,
            }))
            .unwrap(),
        );
    }

    #[tokio::test]
    async fn radio_favorite_is_set_and_cleared() {
        let app = TestApp::new();
        let set_favorite = |id: &'static str, on: bool| {
            let uri = format!("/api/v1/radio/{id}/favorite");
            let router = app.router.clone();
            async move {
                request(&router, Method::POST, &uri, Some(json!({ "favorite": on })))
                    .await
                    .0
            }
        };
        let favorites = || async {
            let (_, body) = request(&app.router, Method::GET, "/api/v1/radio", None).await;
            let list = body.as_array().unwrap().clone();
            let on = list.iter().filter(|s| s["favorite"] == true);
            on.map(|s| s["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert!(favorites().await.is_empty());
        assert_eq!(set_favorite("radio:srf1", true).await, StatusCode::OK);
        assert_eq!(set_favorite("radio:srf1", true).await, StatusCode::OK); // twice counts once
        assert_eq!(favorites().await, ["radio:srf1"]);
        assert_eq!(set_favorite("radio:srf1", false).await, StatusCode::OK);
        assert!(favorites().await.is_empty());
        assert_eq!(
            set_favorite("radio:none", true).await,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn nowplaying_endpoint_returns_the_live_dto() {
        let app = app_with_track("abc.mp3");
        {
            let mut np = app.state.now_playing.write();
            np.source = "p".into();
            np.file = "abc.mp3".into();
            np.position_ms = 1_500;
        }
        let (status, body) =
            request(&app.router, Method::GET, "/api/v1/audio/nowplaying", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"duration": 9, "event": null, "event_test": false, "friday_playlist": false, "lang": "en", "livetv": null, "mecca": null, "paused": false, "position": 1.5, "queue_rev": 0,
                   "source": "p", "stalled": false, "stop_after_current": false, "stream_title": null, "title": "A", "ui_rev": crate::assets::ui_rev(""), "user_paused": false, "yt_id": "abc"})
        );
        assert_eq!(
            body,
            serde_json::to_value(now_playing::dto(&app.state)).unwrap()
        );
    }

    #[tokio::test]
    async fn status_reports_space_on_the_media_file_system() {
        let app = TestApp::new();
        let (s, b) = request(&app.router, Method::GET, "/api/v1/status", None).await;
        assert_eq!(s, StatusCode::OK);
        // No invented value: either measured or null.
        let d = &b["media_disk"];
        if !d.is_null() {
            let p = d["free_percent"].as_f64().unwrap();
            assert!((0.0..=100.0).contains(&p), "{b}");
            assert!(d["avail_bytes"].as_u64().unwrap() <= d["total_bytes"].as_u64().unwrap());
        }
        assert!(
            b["ambient"]["source"].is_string() && b["volume_percent"].is_number(),
            "{b}"
        );
    }
}
