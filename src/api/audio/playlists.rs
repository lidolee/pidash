//! Playlists: list, create, delete, rename, modes, order and sync.

use std::sync::Arc;

use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};

use super::ambient::apply_global_modes;
use super::extract::{
    is_source, rebuild, rebuild_for, require_playlist, unknown_playlist, PlaylistPath,
};
use super::tracks::OrderReq;
use super::ApiResult;
use crate::api::shared::JsonBody;
use crate::db::{self, PlaylistId};
use crate::error::AppError;
use crate::{audio, AppState};

pub(super) async fn api_playlists(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(db::try_list_playlists(&state.db)?).into_response())
}

/// Maximum number of playlists, a hard cap on resource use: each playlist can cache around
/// 100 MP3 files, which costs SD card space and yt-dlp run time.
pub(in crate::api) const MAX_PLAYLISTS: usize = 50;

/// Whether `count` playlists already use up the limit.
fn limit_reached(count: usize) -> bool {
    count >= MAX_PLAYLISTS
}

#[derive(serde::Deserialize)]
pub(super) struct NewPlaylist {
    name: String,
    url: String,
}

#[derive(serde::Serialize)]
struct PlaylistAddedDto {
    id: String,
}

pub(super) async fn api_playlist_add(
    State(state): State<Arc<AppState>>,
    JsonBody(b): JsonBody<NewPlaylist>,
) -> ApiResult {
    let name = b.name.trim();
    let url = b.url.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("name is required".into()));
    }
    // An empty URL makes a manual collection, filled video by video through the browser
    // extension. Otherwise a feature must be able to fetch from it, and it is synced right away.
    let fetcher = match url.is_empty() {
        true => None,
        false => Some(state.plugins.fetcher(url)?),
    };
    if limit_reached(db::try_list_playlists(&state.db)?.len()) {
        return Err(AppError::Conflict(format!(
            "playlist limit reached (max {MAX_PLAYLISTS})"
        )));
    }
    let id = db::try_create_playlist(&state.db, name, url)?;
    // slug() only produces the PlaylistId alphabet; a failure here is a bug.
    let pid = PlaylistId::parse(&id)
        .map_err(|e| AppError::Internal(format!("slug {id:?} is not a PlaylistId: {e}")))?;
    state.notify_playlists_changed("created");
    if let Some(fetcher) = fetcher {
        tokio::spawn(fetcher.sync(&state, pid));
    }
    Ok((StatusCode::OK, Json(PlaylistAddedDto { id })).into_response())
}

/// Deletes a playlist and its cache folder. `id` is a validated [`PlaylistId`] (400
/// otherwise), and an unknown playlist ends in a 404 BEFORE anything touches the file system.
pub(super) async fn api_playlist_delete(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
) -> ApiResult {
    require_playlist(&state, &id)?;
    let yt_ids = db::try_playlist_yt_ids(&state.db, id.as_str())?;
    db::try_delete_playlist(&state.db, id.as_str())?;
    for yt in &yt_ids {
        state.infra.downloads.forget(yt);
    }
    // If it was the active source, fall back to local ambient. Before the files: a browser that
    // hangs up meanwhile ends this function.
    if is_source(&state, &id)? {
        db::try_kv_set(&state.db, db::AMBIENT_SOURCE, db::LOCAL_SOURCE)?;
        rebuild(&state)?;
    } else {
        rebuild_for(&state, &id)?;
    }
    state.notify_playlists_changed("deleted");
    // Library: only delete files that no other playlist uses.
    let removed = crate::library::release_all(&state.db, audio::media_dir(), yt_ids).await?;
    tracing::info!(playlist = %id, removed, "Playlist deleted");
    // Storage location from before the library existed. A failure only leaves stale files
    // behind and is logged as an error.
    if let Err(e) = crate::library::remove_legacy_dir(&audio::media_dir(), &id).await {
        tracing::error!(playlist = %id, error = %e, "Could not delete the old cache folder");
    }
    Ok((StatusCode::OK, "deleted").into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct RenameReq {
    name: String,
}

/// Changes the display name only; order and playback are unaffected. 400 for an empty name,
/// 404 for an unknown playlist.
pub(super) async fn api_playlist_rename(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
    JsonBody(b): JsonBody<RenameReq>,
) -> ApiResult {
    let name = b.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("name is required".into()));
    }
    if !db::try_rename_playlist(&state.db, id.as_str(), name)? {
        return Err(unknown_playlist());
    }
    state.notify_playlists_changed("renamed");
    Ok((StatusCode::OK, "renamed").into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct ModesReq {
    shuffle: Option<bool>,
    #[serde(rename = "loop")]
    loop_on: Option<bool>,
}

/// Effective shuffle/repeat setting of a playlist (fields in alphabetical order).
#[derive(serde::Serialize)]
struct ModesDto {
    #[serde(rename = "loop")]
    loop_on: bool,
    shuffle: bool,
}

/// Sets shuffle/repeat PER playlist. For the active source the change takes effect at once;
/// otherwise it is stored and applies the next time the playlist is selected.
pub(super) async fn api_playlist_modes(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
    JsonBody(b): JsonBody<ModesReq>,
) -> ApiResult {
    if !db::try_set_playlist_modes(&state.db, id.as_str(), b.shuffle, b.loop_on)? {
        return Err(unknown_playlist());
    }
    if is_source(&state, &id)? {
        apply_global_modes(&state, b.shuffle, b.loop_on)?;
    }
    let p = require_playlist(&state, &id)?;
    state.notify_playlists_changed("modes");
    Ok(Json(ModesDto {
        loop_on: p.loop_on,
        shuffle: p.shuffle,
    })
    .into_response())
}

/// Sets the order of the playlists in the overview. This never affects playback, so the plan
/// is not rebuilt. Atomic: a database error rolls everything back and returns 500.
pub(super) async fn api_playlist_reorder_lists(
    State(state): State<Arc<AppState>>,
    JsonBody(b): JsonBody<OrderReq>,
) -> ApiResult {
    db::try_reorder_playlists(&state.db, &b.order)?;
    state.notify_playlists_changed("reordered");
    Ok((StatusCode::OK, "ok").into_response())
}

pub(super) async fn api_playlist_sync(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
) -> ApiResult {
    require_playlist(&state, &id)?;
    let fetcher = state.plugins.fetching()?;
    tokio::spawn(fetcher.sync(&state, id));
    state.notify_playlists_changed("sync");
    Ok((StatusCode::OK, "sync started").into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::LiveEvent;
    use crate::test_support::{request, TestApp};
    use axum::http::Method;
    use serde_json::json;
    use std::path::PathBuf;

    /// What the routes that fetch from outside answer before anything is fetched. None of these
    /// requests starts a download.
    #[tokio::test]
    async fn answers_of_the_fetching_routes_before_anything_is_fetched() {
        let app = TestApp::new();
        db::try_insert_playlist(&app.state.db, "p", "P", "").unwrap();
        let video = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let mut lines = Vec::new();
        for (uri, body) in [
            ("/api/v1/playlists", json!({"name": "", "url": video})),
            (
                "/api/v1/playlists",
                json!({"name": "A", "url": "https://example.com/x"}),
            ),
            (
                "/api/v1/playlists",
                json!({"name": "A", "url": "ftp://youtube.com/x"}),
            ),
            ("/api/v1/playlists", json!({"name": "By hand", "url": " "})),
            ("/api/v1/playlists/none/sync", json!({})),
            ("/api/v1/playlists/..%2Fx/sync", json!({})),
            ("/api/v1/playlists/none/add", json!({"url": video})),
            (
                "/api/v1/playlists/p/add",
                json!({"url": "https://example.com/x"}),
            ),
            ("/api/v1/playlists/p/add", json!({"url": ""})),
            ("/api/v1/playlists/p/tracks/dQw4w9WgXcQ/retry", json!({})),
            ("/api/v1/playlists/none/tracks/dQw4w9WgXcQ/retry", json!({})),
            ("/api/v1/library/import", json!({"playlists": "x"})),
            ("/api/v1/library/import", json!({})),
        ] {
            let (status, answer) =
                request(&app.router, Method::POST, uri, Some(body.clone())).await;
            let error = &answer["error"];
            let said = [&error["code"], &error["message"], &answer];
            let said = said.into_iter().find(|v| !v.is_null()).unwrap();
            lines.push(format!("{uri} {body} -> {} {said}", status.as_u16()));
        }
        let (status, answer) = request(&app.router, Method::GET, "/api/v1/downloads", None).await;
        lines.push(format!("downloads -> {} {answer}", status.as_u16()));
        assert_eq!(lines.join("\n"), EXPECTED.trim());
        assert!(app.state.infra.downloads.snapshot().is_empty());
    }

    const EXPECTED: &str = r#"
/api/v1/playlists {"name":"","url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"} -> 400 "name_required"
/api/v1/playlists {"name":"A","url":"https://example.com/x"} -> 400 "url_youtube"
/api/v1/playlists {"name":"A","url":"ftp://youtube.com/x"} -> 400 "url_https"
/api/v1/playlists {"name":"By hand","url":" "} -> 200 {"id":"by-hand"}
/api/v1/playlists/none/sync {} -> 404 "playlist_unknown"
/api/v1/playlists/..%2Fx/sync {} -> 400 "invalid playlist id"
/api/v1/playlists/none/add {"url":"https://www.youtube.com/watch?v=dQw4w9WgXcQ"} -> 404 "playlist_unknown"
/api/v1/playlists/p/add {"url":"https://example.com/x"} -> 400 "url_youtube"
/api/v1/playlists/p/add {"url":""} -> 400 "url_invalid"
/api/v1/playlists/p/tracks/dQw4w9WgXcQ/retry {} -> 404 "song_unknown"
/api/v1/playlists/none/tracks/dQw4w9WgXcQ/retry {} -> 404 "playlist_unknown"
/api/v1/library/import {"playlists":"x"} -> 400 "import_empty"
/api/v1/library/import {} -> 400 "import_empty"
downloads -> 200 []
"#;

    #[test]
    fn limit_is_reached_exactly_at_the_maximum() {
        assert!(!limit_reached(0));
        assert!(!limit_reached(MAX_PLAYLISTS - 1));
        assert!(limit_reached(MAX_PLAYLISTS));
        assert!(limit_reached(MAX_PLAYLISTS + 1));
    }

    #[test]
    fn playlist_added_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&PlaylistAddedDto {
                id: "lofi-123".into()
            })
            .unwrap(),
            serde_json::to_string(&json!({ "id": "lofi-123" })).unwrap(),
        );
    }

    // ----------------- HTTP: path traversal -----------------

    /// Directory that a traversal attack tries to delete.
    struct Victim(PathBuf);

    impl Victim {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!(
                "pidash-traversal-victim-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("important.txt"), b"do not delete").unwrap();
            Self(d)
        }
    }

    impl Drop for Victim {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn enc(p: &std::path::Path) -> String {
        p.to_string_lossy().replace('/', "%2F")
    }

    #[tokio::test]
    async fn delete_with_traversal_ids_is_400_or_404_and_deletes_nothing() {
        let app = TestApp::new();
        let victim = Victim::new();
        let abs = enc(&victim.0);
        let rel_up = format!("..%2F..%2F..%2F..%2F..%2F..%2F..%2F..{}", enc(&victim.0));
        let cases = [
            "..".to_string(),
            "%2E%2E".to_string(),
            "%2F..%2F".to_string(),
            "..%2F..%2Fetc".to_string(),
            abs,
            rel_up,
            "%C3%A4".to_string(),      // ä
            "%E2%80%AE..".to_string(), // Unicode control character + ..
            "lofi%00".to_string(),     // NUL
            "LOFI".to_string(),        // uppercase is not a slug
        ];
        for c in &cases {
            let (status, body) = request(
                &app.router,
                Method::DELETE,
                &format!("/api/v1/playlists/{c}"),
                None,
            )
            .await;
            assert!(
                status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND,
                "{c}: {status} {body}"
            );
            if status == StatusCode::BAD_REQUEST {
                assert!(body["error"]["message"].is_string(), "{c}: {body}");
            }
            assert!(
                victim.0.join("important.txt").exists(),
                "{c}: victim deleted!"
            );
        }
        // Valid but unknown id: 404, also without touching the file system.
        let (status, _) = request(
            &app.router,
            Method::DELETE,
            "/api/v1/playlists/no-such-playlist",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(victim.0.exists());
    }

    #[tokio::test]
    async fn deleting_a_playlist_notifies_and_falls_back_to_local() {
        let app = TestApp::new();
        let id = format!("delete-test-{}", std::process::id());
        db::try_insert_playlist(&app.state.db, &id, "T", "").unwrap();
        db::try_kv_set(&app.state.db, db::AMBIENT_SOURCE, &id).unwrap();
        let mut rx = app.state.infra.live.subscribe();
        let (status, body) = request(
            &app.router,
            Method::DELETE,
            &format!("/api/v1/playlists/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!("deleted"));
        assert!(db::try_get_playlist(&app.state.db, &id).unwrap().is_none());
        assert_eq!(
            db::try_kv_get(&app.state.db, db::AMBIENT_SOURCE)
                .unwrap()
                .as_deref(),
            Some("local")
        );
        assert_eq!(rx.try_recv().unwrap(), LiveEvent::Playlists("deleted"));
        // Deleting again: 404, not a silent 200.
        let (status, _) = request(
            &app.router,
            Method::DELETE,
            &format!("/api/v1/playlists/{id}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// While the favorites play, another playlist can be deleted or set up without a change of
    /// what plays and how.
    #[tokio::test]
    async fn favorites_play_on_whatever_happens_to_a_playlist() {
        let app = TestApp::new();
        let db = &app.state.db;
        for id in ["a", "b"] {
            db::try_insert_playlist(db, id, id, "").unwrap();
        }
        let source = || db::ambient_source(db).unwrap();
        db::try_kv_set(db, db::AMBIENT_SOURCE, audio::FAVORITES_SOURCE).unwrap();
        db::try_kv_set_flag(db, "ambient_loop", true).unwrap();
        let modes = Some(json!({"loop": false, "shuffle": false}));
        let uri = "/api/v1/playlists/a/modes";
        let (status, _) = request(&app.router, Method::POST, uri, modes).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!db::try_get_playlist(db, "a").unwrap().unwrap().loop_on);
        assert!(db::try_kv_flag(db, "ambient_loop").unwrap());
        assert!(db::try_kv_flag(db, "ambient_shuffle").unwrap());
        let uri = "/api/v1/playlists/b";
        let (status, _) = request(&app.router, Method::DELETE, uri, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(source(), audio::FAVORITES_SOURCE);
    }
}
