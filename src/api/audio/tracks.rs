//! Tracks of a playlist and the favorites: list, add, reorder, delete, mark, retry and play.

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};

use super::extract::{
    cached_track_path, rebuild, rebuild_for, require_playlist, unknown_track, PlaylistPath,
    TrackPath, VideoPath,
};
use super::ApiResult;
use crate::api::shared::{declared_actor, ActorParam, JsonBody};
use crate::db;
use crate::error::AppError;
use crate::i18n;
use crate::{audio, AppState};

/// A track for the player: the database fields plus the address of its picture. The array
/// order is the track order; `file` tells whether the track is cached.
#[derive(serde::Serialize)]
struct TrackDto {
    yt_id: String,
    title: Option<String>,
    file: String,
    bytes: i64,
    duration: Option<i64>,
    /// Its picture at the feature that fetched it; empty while that is off.
    thumb: String,
    favorite: bool,
    /// Final download error (`tracks.dl_error`), only if set. The live progress
    /// (`DownloadTracker`) exists only in memory and is empty after a restart; without this
    /// field the UI would show a failed track as "Waiting to download…" forever, with no way
    /// to retry.
    #[serde(skip_serializing_if = "Option::is_none")]
    dl_error: Option<String>,
}

/// Address of the picture of a track: the feature that fetches tracks knows it. The core has
/// none of its own, so without that feature the pages show their neutral cover.
fn picture(state: &AppState, id: &str) -> String {
    let fetcher = state.plugins.fetching().ok();
    fetcher.map(|f| f.picture(id)).unwrap_or_default()
}

impl TrackDto {
    fn new(state: &AppState, t: db::Track) -> Self {
        let thumb = picture(state, &t.yt_id);
        Self {
            yt_id: t.yt_id,
            title: t.title,
            file: t.file,
            bytes: t.bytes,
            duration: t.duration,
            thumb,
            favorite: t.favorite,
            dl_error: t.dl_error,
        }
    }
}

/// Tracks of a playlist in order.
pub(super) async fn api_tracks(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
) -> ApiResult {
    require_playlist(&state, &id)?;
    let tracks: Vec<TrackDto> = db::try_tracks_for(&state.db, id.as_str())?
        .into_iter()
        .map(|t| TrackDto::new(&state, t))
        .collect();
    Ok(i18n::json(tracks, &["dl_error"]).into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct AddUrlReq {
    url: String,
}

/// Adds what is at an address, such as a YouTube video or playlist, to the playlist (used by the
/// browser extension). Fetches in the background.
pub(super) async fn api_playlist_add_url(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<AddUrlReq>,
) -> ApiResult {
    require_playlist(&state, &id)?;
    let fetcher = state.plugins.fetcher(&b.url)?;
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "ambient",
        "add",
        Some(&b.url),
        Some("ok"),
        "intern",
    );
    tokio::spawn(fetcher.add(&state, id, b.url));
    state.notify_playlists_changed("track_added");
    Ok((StatusCode::OK, "added (downloading …)").into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct OrderReq {
    pub(super) order: Vec<String>,
}

/// Sets the track order of a playlist. For the active source the plan is rebuilt so that the
/// engine picks up the new order.
pub(super) async fn api_playlist_reorder(
    State(state): State<Arc<AppState>>,
    PlaylistPath(id): PlaylistPath,
    JsonBody(b): JsonBody<OrderReq>,
) -> ApiResult {
    require_playlist(&state, &id)?;
    db::try_set_track_order(&state.db, id.as_str(), &b.order)?;
    rebuild_for(&state, &id)?;
    state.notify_playlists_changed("order");
    Ok((StatusCode::OK, "ok").into_response())
}

/// Deletes a single track from a playlist, including its cached file. 404 for an unknown
/// playlist or track.
pub(super) async fn api_track_delete(
    State(state): State<Arc<AppState>>,
    TrackPath(id, yt): TrackPath,
) -> ApiResult {
    let playlist = require_playlist(&state, &id)?;
    if !db::try_delete_track(&state.db, id.as_str(), yt.as_str())? {
        return Err(unknown_track());
    }
    // "new": nothing was ever fetched for it, so nothing is downloading or ready either.
    if playlist.status != "new" {
        db::try_refresh_stats(&state.db, id.as_str(), None)?;
    }
    if !db::try_yt_referenced(&state.db, yt.as_str())? {
        state.infra.downloads.forget(yt.as_str());
    }
    rebuild_for(&state, &id)?;
    state.notify_playlists_changed("track_deleted");
    // Only delete the file if no other playlist uses the same video.
    let gone = vec![yt.as_str().to_string()];
    crate::library::release_all(&state.db, audio::media_dir(), gone).await?;
    Ok((StatusCode::OK, "deleted").into_response())
}

#[derive(serde::Deserialize)]
pub(super) struct FavoriteReq {
    favorite: bool,
}

/// Response of POST …/favorite.
#[derive(serde::Serialize)]
struct FavoriteDto {
    favorite: bool,
}

/// Marks or unmarks a track as favorite. 400 for invalid ids or body, 404 for an unknown
/// playlist or track.
pub(super) async fn api_track_favorite(
    State(state): State<Arc<AppState>>,
    TrackPath(id, yt): TrackPath,
    JsonBody(b): JsonBody<FavoriteReq>,
) -> ApiResult {
    require_playlist(&state, &id)?;
    if !db::try_set_track_favorite(&state.db, id.as_str(), yt.as_str(), b.favorite)? {
        return Err(unknown_track());
    }
    // The favorites are playing: the list changes with the mark.
    if db::ambient_source(&state.db)? == audio::FAVORITES_SOURCE {
        rebuild(&state)?;
    }
    state.notify_playlists_changed("favorite");
    Ok(Json(FavoriteDto {
        favorite: b.favorite,
    })
    .into_response())
}

/// Response of POST …/play.
#[derive(serde::Serialize)]
struct OkDto {
    ok: bool,
}

/// Retries a failed download: resets the error and the attempts and wakes the worker. 404 if
/// unknown, 409 if the track already has a file or has not failed, or if nothing fetches.
pub(super) async fn api_track_retry(
    State(state): State<Arc<AppState>>,
    TrackPath(id, yt): TrackPath,
) -> ApiResult {
    require_playlist(&state, &id)?;
    let t = db::try_get_track(&state.db, id.as_str(), yt.as_str())?.ok_or_else(unknown_track)?;
    let fetcher = state.plugins.fetching()?;
    if !t.file.is_empty() || t.dl_error.is_none() {
        return Err(AppError::Conflict(
            "This song has not failed – nothing to retry".into(),
        ));
    }
    fetcher.retry(&state, yt.as_str())?;
    state.notify_playlists_changed("retry");
    Ok(Json(OkDto { ok: true }).into_response())
}

/// Plays one track: switches the source to its playlist (as POST /api/v1/ambient does,
/// including the shuffle/repeat modes), resumes and jumps to EXACTLY this track; the playlist
/// continues from there. 404 if unknown, 409 while the track is not cached. Body empty or
/// `{}`.
pub(super) async fn api_track_play(
    State(state): State<Arc<AppState>>,
    TrackPath(id, yt): TrackPath,
    Query(ap): Query<ActorParam>,
) -> ApiResult {
    require_playlist(&state, &id)?;
    let t = db::try_get_track(&state.db, id.as_str(), yt.as_str())?.ok_or_else(unknown_track)?;
    let path = cached_track_path(&t).ok_or_else(|| {
        AppError::Conflict("This song is not downloaded yet – please wait".into())
    })?;
    let actor = declared_actor(&ap);
    crate::playback::set_source(&state, id.as_str(), actor)?;
    // Rebuild the plan BEFORE the jump: the engine only jumps to a file that is in the plan
    // (see audio::decide_jump).
    rebuild(&state)?;
    state.audio.ambient_pause(false);
    state.audio.ambient_jump(path);
    db::log_event(
        &state.db,
        actor,
        "ambient",
        "play",
        Some(yt.as_str()),
        Some("ok"),
        "intern",
    );
    state.notify_playlists_changed("play");
    Ok(Json(OkDto { ok: true }).into_response())
}

/// An entry in the list of favorites (fields in alphabetical order).
#[derive(serde::Serialize)]
struct FavoriteTrackDto {
    duration: Option<i64>,
    file: String,
    playlist_id: String,
    thumb: String,
    title: Option<String>,
    yt_id: String,
}

/// All downloaded favorites, each video once: the source "favorites".
pub(super) async fn api_favorites(State(state): State<Arc<AppState>>) -> ApiResult {
    let list: Vec<FavoriteTrackDto> = db::try_favorite_tracks(&state.db)?
        .into_iter()
        .map(|(pl, t)| FavoriteTrackDto {
            duration: t.duration,
            thumb: picture(&state, &t.yt_id),
            file: t.file,
            playlist_id: pl,
            title: t.title,
            yt_id: t.yt_id,
        })
        .collect();
    Ok(Json(list).into_response())
}

/// Starts the source "favorites" and jumps to this track.
pub(super) async fn api_favorite_play(
    State(state): State<Arc<AppState>>,
    VideoPath(yt): VideoPath,
    Query(ap): Query<ActorParam>,
) -> ApiResult {
    let is_fav = db::try_favorite_tracks(&state.db)?
        .iter()
        .any(|(_, t)| t.yt_id == yt.as_str());
    if !is_fav {
        return Err(unknown_track());
    }
    let path = crate::player::library_file(yt.as_str()).ok_or_else(|| {
        AppError::Conflict("This song is not downloaded yet – please wait".into())
    })?;
    let actor = declared_actor(&ap);
    crate::playback::set_source(&state, audio::FAVORITES_SOURCE, actor)?;
    rebuild(&state)?;
    state.audio.ambient_pause(false);
    state.audio.ambient_jump(path);
    db::log_event(
        &state.db,
        actor,
        "ambient",
        "play",
        Some(yt.as_str()),
        Some("ok"),
        "intern",
    );
    state.notify_playlists_changed("play");
    Ok(Json(OkDto { ok: true }).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::audio::tests::app_with_track;
    use crate::bus::LiveEvent;
    use crate::db::PlaylistId;
    use crate::test_support::{request, TestApp};
    use axum::http::Method;
    use serde_json::{json, Value};
    use std::path::PathBuf;

    fn track(yt: &str, title: Option<&str>, file: &str, dur: Option<i64>, fav: bool) -> db::Track {
        db::Track {
            yt_id: yt.into(),
            title: title.map(str::to_string),
            file: file.into(),
            bytes: 123,
            duration: dur,
            favorite: fav,
            dl_error: None,
        }
    }

    /// As the list of a playlist builds it, with every plugin on.
    fn dto(t: db::Track) -> TrackDto {
        TrackDto::new(&TestApp::new().state, t)
    }

    #[test]
    fn track_dto_has_thumb_duration_and_favorite() {
        let dto = dto(track(
            "dQw4w9WgXcQ",
            Some("Never Gonna"),
            "dQw4w9WgXcQ.mp3",
            Some(252),
            false,
        ));
        let got: Value = serde_json::to_value(&dto).unwrap();
        assert_eq!(
            got,
            json!({
                "yt_id": "dQw4w9WgXcQ",
                "title": "Never Gonna",
                "file": "dQw4w9WgXcQ.mp3",
                "bytes": 123,
                "duration": 252,
                "thumb": "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg",
                "favorite": false,
            }),
        );
    }

    #[test]
    fn track_dto_carries_the_final_error() {
        let mut t = track("zzzzzzzzzz0", None, "", None, false);
        t.dl_error = Some("[youtube] zzzzzzzzzz0: This video is unavailable".into());
        let got: Value = serde_json::to_value(dto(t)).unwrap();
        assert_eq!(
            got["dl_error"],
            json!("[youtube] zzzzzzzzzz0: This video is unavailable")
        );
    }

    #[test]
    fn track_dto_missing_duration_is_null() {
        let got: Value = serde_json::to_value(dto(track("abc", None, "", None, true))).unwrap();
        assert_eq!(got["duration"], json!(null));
        assert_eq!(got["title"], json!(null));
        assert_eq!(got["favorite"], json!(true));
        assert_eq!(
            got["thumb"],
            json!("https://i.ytimg.com/vi/abc/hqdefault.jpg")
        );
    }

    /// After a restart only the database knows about a final failure. The track list must report
    /// it, otherwise the UI shows "Waiting to download…" with no way to retry.
    #[tokio::test]
    async fn track_list_reports_dl_error_and_retry_clears_it() {
        let app = TestApp::new();
        let db = &app.state.db;
        db::try_insert_playlist(db, "t", "T", "").unwrap();
        db::try_upsert_track(db, "t", "zzzzzzzzzz0", None, "", 0, None).unwrap();
        for _ in 0..db::MAX_DOWNLOAD_ATTEMPTS {
            db::try_record_download_failure(db, "zzzzzzzzzz0", "This video is unavailable")
                .unwrap();
        }
        let (s, list) = request(&app.router, Method::GET, "/api/v1/playlists/t/tracks", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(list[0]["dl_error"], json!("This video is unavailable"));

        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/t/tracks/zzzzzzzzzz0/retry",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (_, list) = request(&app.router, Method::GET, "/api/v1/playlists/t/tracks", None).await;
        assert!(list[0].get("dl_error").is_none(), "{list}");
    }

    /// Without the last waiting song nothing is downloading any more, and the size shrinks with
    /// every song. A playlist that nothing was ever fetched for stays "new".
    #[tokio::test]
    async fn deleting_a_song_updates_the_state_of_its_playlist() {
        let app = TestApp::new();
        let db = &app.state.db;
        for (id, status) in [("p", "syncing"), ("n", "new")] {
            db::try_insert_playlist(db, id, id, "").unwrap();
            for (yt, file, bytes) in [("a", "a.mp3", 3), ("b", "b.mp3", 4), ("c", "", 0)] {
                db::try_upsert_track(db, id, yt, None, file, bytes, None).unwrap();
            }
            db::try_set_status(db, id, status, None).unwrap();
        }
        let delete = |uri: &'static str| request(&app.router, Method::DELETE, uri, None);
        let state = |id: &str| {
            let p = db::try_get_playlist(db, id).unwrap().unwrap();
            (p.status, p.message, p.bytes)
        };
        delete("/api/v1/playlists/p/tracks/c").await;
        assert_eq!(state("p"), ("ready".into(), Some("2 songs".into()), 7));
        delete("/api/v1/playlists/p/tracks/a").await;
        assert_eq!(state("p"), ("ready".into(), Some("1 songs".into()), 4));
        delete("/api/v1/playlists/n/tracks/c").await;
        assert_eq!(state("n"), ("new".into(), None, 0));
    }

    // ----------------- HTTP: favorites -----------------

    #[tokio::test]
    async fn favorite_shows_up_in_the_track_list() {
        let app = app_with_track("abc.mp3");
        let mut rx = app.state.infra.live.subscribe();
        let (status, body) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/p/tracks/abc/favorite",
            Some(json!({"favorite": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"favorite": true}));
        assert_eq!(rx.try_recv().unwrap(), LiveEvent::Playlists("favorite"));
        let (_, tracks) =
            request(&app.router, Method::GET, "/api/v1/playlists/p/tracks", None).await;
        assert_eq!(tracks[0]["favorite"], json!(true));
        assert_eq!(tracks[0]["yt_id"], json!("abc"));
        // Undo.
        let (_, body) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/p/tracks/abc/favorite",
            Some(json!({"favorite": false})),
        )
        .await;
        assert_eq!(body, json!({"favorite": false}));
    }

    /// A database error while reading the tracks is a 500, not an empty 200 list.
    #[tokio::test]
    async fn database_error_in_the_track_list_is_500_not_an_empty_list() {
        let app = app_with_track("abc.mp3");
        app.state
            .db
            .lock()
            .execute_batch("DROP TABLE tracks")
            .unwrap();
        let (status, _) =
            request(&app.router, Method::GET, "/api/v1/playlists/p/tracks", None).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn favorite_errors() {
        let app = app_with_track("abc.mp3");
        let post = |uri: &'static str, body: Option<Value>| {
            let r = app.router.clone();
            async move { request(&r, Method::POST, uri, body).await.0 }
        };
        let fav = Some(json!({"favorite": true}));
        assert_eq!(
            post("/api/v1/playlists/x/tracks/abc/favorite", fav.clone()).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post("/api/v1/playlists/p/tracks/zzz/favorite", fav.clone()).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post("/api/v1/playlists/p/tracks/a.b/favorite", fav).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post(
                "/api/v1/playlists/p/tracks/abc/favorite",
                Some(json!({"favorite": "yes"}))
            )
            .await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post("/api/v1/playlists/p/tracks/abc/favorite", Some(json!({}))).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post("/api/v1/playlists/p/tracks/abc/favorite", None).await,
            StatusCode::BAD_REQUEST
        );
    }

    // ----------------- HTTP: play a track -----------------

    #[tokio::test]
    async fn play_unknown_is_404_and_uncached_is_409() {
        let mut app = app_with_track(""); // placeholder: not downloaded yet
        let (status, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/x/tracks/abc/play",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/p/tracks/zzz/play",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, body) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/p/tracks/abc/play",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body["error"]["message"].is_string());
        // The entry names a file that is missing on disk: 409 as well.
        db::try_upsert_track(&app.state.db, "p", "abc", None, "abc.mp3", 1, None).unwrap();
        let (status, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/playlists/p/tracks/abc/play",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        // Source unchanged, no engine command.
        assert_eq!(
            db::try_kv_get(&app.state.db, db::AMBIENT_SOURCE).unwrap(),
            None
        );
        assert!(app.audio_rx.try_recv().is_err());
    }

    /// Creates a library file in the (process-wide) media folder and removes it afterwards. The
    /// yt id must be unique per process and time: the library is shared and parallel tests must
    /// not interfere.
    struct CachedFile {
        path: PathBuf,
    }

    impl CachedFile {
        fn new(yt: &str) -> Self {
            let dir = crate::library::library_dir(&audio::media_dir());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(format!("{yt}.mp3"));
            std::fs::write(&path, b"mp3").unwrap();
            Self { path }
        }
    }

    impl Drop for CachedFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            // Remove the folders created by the test if they are empty now
            // (`remove_dir` fails harmlessly when real media is in there).
            if let Some(lib) = self.path.parent() {
                let _ = std::fs::remove_dir(lib);
                if let Some(media) = lib.parent() {
                    let _ = std::fs::remove_dir(media);
                }
            }
        }
    }

    #[tokio::test]
    async fn play_switches_source_resumes_and_jumps() {
        let mut app = TestApp::new();
        let id =
            PlaylistId::parse(&format!("play-test-{}-{}", std::process::id(), db::now())).unwrap();
        let yt = format!("pt{}x{}", std::process::id(), db::now());
        let _f = CachedFile::new(&yt);
        db::try_insert_playlist(&app.state.db, id.as_str(), "P", "").unwrap();
        db::try_upsert_track(
            &app.state.db,
            id.as_str(),
            &yt,
            Some("A"),
            &format!("{yt}.mp3"),
            3,
            None,
        )
        .unwrap();
        // Playlist modes shuffle off and repeat off are adopted as well.
        db::try_set_playlist_modes(&app.state.db, id.as_str(), Some(false), Some(false)).unwrap();
        let mut live = app.state.infra.live.subscribe();

        let (status, body) = request(
            &app.router,
            Method::POST,
            &format!("/api/v1/playlists/{id}/tracks/{yt}/play"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"ok": true}));
        let db = &app.state.db;
        assert_eq!(
            db::try_kv_get(db, db::AMBIENT_SOURCE).unwrap().as_deref(),
            Some(id.as_str())
        );
        assert_eq!(
            db::try_kv_get(db, "ambient_shuffle").unwrap().as_deref(),
            Some("0")
        );
        assert_eq!(
            db::try_kv_get(db, "ambient_loop").unwrap().as_deref(),
            Some("0")
        );
        // The plan already contains the file, which the jump requires.
        let target = crate::library::library_dir(&audio::media_dir()).join(format!("{yt}.mp3"));
        assert_eq!(app.state.plan.read().files, vec![target.clone()]);
        // Engine commands in order: loop (mode), resume, jump.
        let mut cmds = Vec::new();
        while let Ok(c) = app.audio_rx.try_recv() {
            cmds.push(c);
        }
        assert!(matches!(cmds[0], audio::AudioCmd::AmbientLoop(false)));
        assert!(matches!(cmds[1], audio::AudioCmd::AmbientPause(false)));
        match &cmds[2] {
            audio::AudioCmd::AmbientJump(p) => assert_eq!(p, &target),
            _ => panic!("expected AmbientJump"),
        }
        assert_eq!(live.try_recv().unwrap(), LiveEvent::Playlists("play"));
    }
}
