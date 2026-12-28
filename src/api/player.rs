//! Player API: queue, recently played, sleep timer and loudness normalization.
//! The logic is in `crate::player` and the audio engine.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use super::shared::{declared_actor, ActorParam, JsonBody};
use crate::db::{self, YtId};
use crate::error::AppError;
use crate::{player, AppState};

type ApiResult = Result<Response, AppError>;

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{delete, get};
    axum::Router::new()
        .route(
            "/api/v1/audio/queue",
            get(api_queue).post(api_queue_add).delete(api_queue_clear),
        )
        .route("/api/v1/audio/queue/{index}", delete(api_queue_remove))
        .route("/api/v1/audio/recent", get(api_recent))
        .route(
            "/api/v1/audio/sleep",
            get(api_sleep_get).post(api_sleep_set),
        )
        .route(
            "/api/v1/audio/normalize",
            get(api_normalize_get).post(api_normalize_set),
        )
}

/// Title and duration of many videos from any playlist, in ONE query instead of one per row
/// (lists have up to 50 or 200 entries).
fn track_infos(state: &AppState, yts: &[String]) -> Result<db::TrackInfos, AppError> {
    Ok(db::try_track_infos(&state.db, yts)?)
}

fn stem(file: &str) -> String {
    std::path::Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

// ------------------------------ Queue ------------------------------

/// An "up next" entry (fields in alphabetical order). `queue_index` is the position in the
/// queue (only if `queued`), for DELETE …/queue/{index}.
#[derive(Serialize)]
struct UpNextDto {
    duration: Option<i64>,
    queue_index: Option<usize>,
    queued: bool,
    title: Option<String>,
    yt_id: String,
}

#[derive(Serialize)]
struct QueueDto {
    items: Vec<UpNextDto>,
    rev: u64,
}

async fn api_queue(State(state): State<Arc<AppState>>) -> ApiResult {
    let (upcoming, rev) = {
        let np = state.now_playing.read();
        (np.upcoming.clone(), np.queue_rev)
    };
    let yts: Vec<String> = upcoming.iter().map(|u| stem(&u.file)).collect();
    let infos = track_infos(&state, &yts)?;
    let mut qi = 0usize;
    let items = upcoming
        .into_iter()
        .zip(yts)
        .map(|(u, yt)| {
            let (title, duration) = infos.get(&yt).cloned().unwrap_or((None, None));
            let queue_index = u.queued.then(|| {
                qi += 1;
                qi - 1
            });
            UpNextDto {
                duration,
                queue_index,
                queued: u.queued,
                title,
                yt_id: yt,
            }
        })
        .collect();
    Ok(Json(QueueDto { items, rev }).into_response())
}

#[derive(Deserialize)]
struct QueueAddReq {
    yt_id: String,
    /// true = play next, false = add to the end of the queue.
    #[serde(default)]
    next: bool,
}

async fn api_queue_add(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<QueueAddReq>,
) -> ApiResult {
    let yt = YtId::parse(&b.yt_id).map_err(|_| AppError::BadRequest("invalid video id".into()))?;
    refuse_queue_on_a_stream(&state)?;
    let path = player::library_file(yt.as_str())
        .ok_or_else(|| AppError::NotFound("This song is not saved yet".into()))?;
    state.audio.queue_add(path, b.next);
    let what = if b.next { "play_next" } else { "queue_add" };
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "audio",
        what,
        Some(yt.as_str()),
        Some("ok"),
        "intern",
    );
    Ok((StatusCode::OK, "ok").into_response())
}

/// A station and Live TV have no queue: the song would wait unseen and play first in whatever is
/// chosen next.
fn refuse_queue_on_a_stream(state: &AppState) -> Result<(), AppError> {
    if state.plan.read().stream.is_none() {
        return Ok(());
    }
    let text = "The queue is only for playlists, not while a station or Live TV plays";
    Err(AppError::Conflict(text.into()))
}

/// `?yt=` = video of the entry: the engine only removes it if it is still at that position
/// (otherwise the first one with this id). This way a track change between display and click
/// cannot remove the wrong entry.
#[derive(Deserialize)]
struct QueueRemoveQuery {
    yt: String,
}

async fn api_queue_remove(
    State(state): State<Arc<AppState>>,
    Path(index): Path<usize>,
    Query(q): Query<QueueRemoveQuery>,
) -> ApiResult {
    let yt = YtId::parse(&q.yt).map_err(|_| AppError::BadRequest("invalid video id".into()))?;
    state
        .audio
        .queue_remove(index, format!("{}.mp3", yt.as_str()));
    Ok((StatusCode::OK, "ok").into_response())
}

async fn api_queue_clear(State(state): State<Arc<AppState>>) -> ApiResult {
    state.audio.queue_clear();
    Ok((StatusCode::OK, "ok").into_response())
}

// ------------------------------ Recently played ------------------------------

#[derive(Deserialize)]
struct RecentQuery {
    limit: Option<i64>,
}

#[derive(Serialize)]
struct RecentDto {
    duration: Option<i64>,
    played_at: i64,
    source: String,
    title: Option<String>,
    yt_id: String,
}

async fn api_recent(State(state): State<Arc<AppState>>, Query(q): Query<RecentQuery>) -> ApiResult {
    let limit = q.limit.unwrap_or(30).clamp(1, 200);
    let hist = db::try_history_recent(&state.db, limit)?;
    let yts: Vec<String> = hist.iter().map(|h| h.yt_id.clone()).collect();
    let infos = track_infos(&state, &yts)?;
    let items: Vec<RecentDto> = hist
        .into_iter()
        .map(|h| {
            let (title, duration) = infos.get(&h.yt_id).cloned().unwrap_or((None, None));
            RecentDto {
                duration,
                played_at: h.played_at,
                source: h.source,
                title,
                yt_id: h.yt_id,
            }
        })
        .collect();
    Ok(Json(items).into_response())
}

// ------------------------------ Sleep timer ------------------------------

async fn api_sleep_get(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(player::sleep_status(&state)).into_response())
}

/// `{"minutes": 30}` | `{"end_of_track": true}` | `{"off": true}`.
#[derive(Deserialize)]
struct SleepReq {
    minutes: Option<u32>,
    #[serde(default)]
    end_of_track: bool,
    #[serde(default)]
    off: bool,
}

async fn api_sleep_set(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<SleepReq>,
) -> ApiResult {
    let cmd = if b.off {
        player::SleepCmd::Off
    } else if b.end_of_track {
        player::SleepCmd::EndOfTrack
    } else {
        match b.minutes {
            Some(m) if (1..=720).contains(&m) => player::SleepCmd::Minutes(m),
            _ => {
                return Err(AppError::BadRequest(
                    "minutes (1–720), end_of_track or off required".into(),
                ))
            }
        }
    };
    if cmd == player::SleepCmd::EndOfTrack && state.plan.read().stream.is_some() {
        let why = "Only a song has an end to wait for. Please choose a number of minutes.";
        return Err(AppError::Conflict(why.into()));
    }
    let status = player::sleep_set(&state, cmd);
    // The other open pages show the timer too.
    state.notify_playlists_changed("sleep");
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "audio",
        "sleep",
        Some(&format!("{cmd:?}")),
        Some("ok"),
        "intern",
    );
    Ok(Json(status).into_response())
}

// ------------------------------ Loudness normalization ------------------------------

#[derive(Serialize, Deserialize)]
struct NormalizeDto {
    enabled: bool,
}

fn normalize_on(state: &AppState) -> Result<bool, AppError> {
    Ok(db::try_kv_get(&state.db, "normalize")?.as_deref() != Some("0"))
}

async fn api_normalize_get(State(state): State<Arc<AppState>>) -> ApiResult {
    Ok(Json(NormalizeDto {
        enabled: normalize_on(&state)?,
    })
    .into_response())
}

async fn api_normalize_set(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<NormalizeDto>,
) -> ApiResult {
    if normalize_on(&state)? == b.enabled {
        return Ok(Json(NormalizeDto { enabled: b.enabled }).into_response());
    }
    db::try_kv_set(&state.db, "normalize", if b.enabled { "1" } else { "0" })?;
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "audio",
        "normalize",
        Some(if b.enabled { "on" } else { "off" }),
        Some("ok"),
        "intern",
    );
    crate::audio::try_rebuild_plan(&state.db, &state.plan)?;
    Ok(Json(NormalizeDto { enabled: b.enabled }).into_response())
}

#[cfg(test)]
mod tests {
    use crate::db;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    /// A station has no queue: adding to it says so instead of keeping the song for whatever is
    /// chosen next. The engine gets no command, and nothing is logged as done.
    #[tokio::test]
    async fn queueing_is_refused_while_a_station_plays() {
        let mut a = TestApp::new();
        let add = Some(json!({ "yt_id": "aaaaaaaaaaa", "next": true }));
        for source in ["radio:srf1", "livetv:aaaaaaaaaaa"] {
            {
                let mut plan = a.state.plan.write();
                plan.source = source.into();
                plan.stream = Some(source.into());
            }
            let uri = "/api/v1/audio/queue?actor=manual";
            let (s, v) = request(&a.router, Method::POST, uri, add.clone()).await;
            assert_eq!(s, StatusCode::CONFLICT, "{source}");
            assert_eq!(v["error"]["code"], "queue_stream", "{source}: {v}");
            assert!(a.audio_rx.try_recv().is_err(), "{source}");
            assert!(db::list_events(&a.state.db, 9, None, None).is_empty());
        }
        // A playlist plays: the answer is about the song again.
        a.state.plan.write().stream = None;
        let uri = "/api/v1/audio/queue";
        let (s, v) = request(&a.router, Method::POST, uri, add).await;
        assert_eq!(
            (s, &v["error"]["code"]),
            (StatusCode::NOT_FOUND, &json!("song_missing"))
        );
    }

    #[tokio::test]
    async fn normalize_is_only_logged_on_change() {
        let a = TestApp::new();
        for (enabled, events) in [(true, 0), (false, 1), (false, 1), (true, 2)] {
            let body = Some(json!({ "enabled": enabled }));
            let uri = "/api/v1/audio/normalize";
            let (s, v) = request(&a.router, Method::POST, uri, body).await;
            assert_eq!((s, v), (StatusCode::OK, json!({ "enabled": enabled })));
            let seen = db::list_events(&a.state.db, 9, None, None).len();
            assert_eq!(seen, events);
        }
    }

    #[tokio::test]
    async fn recent_lists_newest_first_with_titles() {
        let a = TestApp::new();
        let d = &a.state.db;
        db::try_insert_playlist(d, "p", "P", "").unwrap();
        db::try_upsert_track(
            d,
            "p",
            "aaaaaaaaaaa",
            Some("A"),
            "aaaaaaaaaaa.mp3",
            1,
            Some(60),
        )
        .unwrap();
        db::try_history_add(d, "aaaaaaaaaaa", "p", 100).unwrap();
        db::try_history_add(d, "bbbbbbbbbbb", "p", 200).unwrap();
        let (s, v) = request(&a.router, Method::GET, "/api/v1/audio/recent", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v[0]["yt_id"], "bbbbbbbbbbb");
        assert_eq!(v[0]["title"], json!(null), "an unknown title stays empty");
        assert_eq!(v[1]["title"], "A");
        assert_eq!(v[1]["duration"], 60);
    }

    #[tokio::test]
    async fn queue_rejects_invalid_and_missing_songs() {
        let a = TestApp::new();
        let (s, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/audio/queue",
            Some(json!({"yt_id":"bad id"})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/audio/queue",
            Some(json!({"yt_id":"zzzzzzzzzz9"})),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, v) = request(&a.router, Method::GET, "/api/v1/audio/queue", None).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["items"], json!([]));
    }

    #[tokio::test]
    async fn sleep_timer_validates_input() {
        let a = TestApp::new();
        for body in [json!({}), json!({"minutes": 0}), json!({"minutes": 721})] {
            let (s, _) = request(&a.router, Method::POST, "/api/v1/audio/sleep", Some(body)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
        }
        let (s, v) = request(
            &a.router,
            Method::POST,
            "/api/v1/audio/sleep",
            Some(json!({"off": true})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["remaining_secs"], json!(null));
    }

    /// Radio and Live TV never end by themselves: the timer would wait all night.
    #[tokio::test]
    async fn end_of_track_needs_a_song() {
        let a = TestApp::new();
        let set = || {
            let body = Some(json!({"end_of_track": true}));
            request(&a.router, Method::POST, "/api/v1/audio/sleep", body)
        };
        assert_eq!(set().await.0, StatusCode::OK);
        a.state.plan.write().stream = Some("http://radio".into());
        let (s, v) = set().await;
        assert_eq!(s, StatusCode::CONFLICT);
        assert_eq!(v["error"]["code"], "sleep_needs_song", "{v}");
    }

    #[tokio::test]
    async fn sleep_timer_reaches_the_other_pages() {
        let a = TestApp::new();
        let mut rx = a.state.infra.live.subscribe();
        let body = Some(json!({"minutes": 15}));
        let (s, _) = request(&a.router, Method::POST, "/api/v1/audio/sleep", body).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            rx.try_recv().unwrap(),
            crate::bus::LiveEvent::Playlists("sleep")
        );
    }

    #[tokio::test]
    async fn normalize_setting_is_stored() {
        let a = TestApp::new();
        let (_, v) = request(&a.router, Method::GET, "/api/v1/audio/normalize", None).await;
        assert_eq!(v["enabled"], true, "on by default");
        let (s, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/audio/normalize",
            Some(json!({"enabled": false})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, v) = request(&a.router, Method::GET, "/api/v1/audio/normalize", None).await;
        assert_eq!(v["enabled"], false);
    }
}
