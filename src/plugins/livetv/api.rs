//! Live TV API: manage sources (add or remove a YouTube URL), play/stop, and HLS delivery
//! from the running pipeline.
//!
//! - `GET    /api/v1/livetv`             – stored sources
//! - `GET    /api/v1/livetv/stations`    – station directory (Full HD; any size for Lebanon and
//!   Algeria)
//! - `POST   /api/v1/livetv` `{station}` – remember a station from the directory (favorite,
//!   no network), or `{url}` – add a YouTube link (checked by `validate_youtube_url`, title
//!   and live flag from yt-dlp)
//! - `DELETE /api/v1/livetv/{id}`        – remove (stopped first if it is playing)
//! - `POST   /api/v1/livetv/{id}/play`   – play as ambient source `livetv:<id>`
//! - `POST   /api/v1/livetv/stop`        – end Live TV and return to idle
//! - `POST   /api/v1/livetv/trim` `{ms}` – fine-tune the video delay
//! - `GET    /livetv/hls/{file}`         – `live.m3u8` / `seg*.ts` (names strictly checked)
//! - `GET    /livetv/poster/{id}.jpg`    – local thumbnail (a picture right after the click)

use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

use super::view::{KV_TRIM, TRIM_MAX_MS};
use super::{channel, poster, source_for, station, stations, title_of, Ctx};
use crate::db::{self, YtId};
use crate::error::AppError;
use crate::extract::JsonBody;
use crate::media::pipeline;
use crate::playback;

type ApiResult = Result<Response, AppError>;

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::{delete, get, post};
    axum::Router::new()
        .route("/api/v1/livetv", get(api_list).post(api_add))
        .route("/api/v1/livetv/list", post(api_add_list))
        .route("/api/v1/livetv/stations", get(api_stations))
        .route("/api/v1/livetv/stop", post(api_stop))
        .route("/api/v1/livetv/trim", post(api_trim))
        .route("/api/v1/livetv/{id}", delete(api_delete))
        .route("/api/v1/livetv/{id}/play", post(api_play))
        .route("/livetv/hls/{file}", get(hls_file))
        .route("/livetv/poster/{file}", get(poster_file))
}

fn parse_id(raw: &str) -> Result<String, AppError> {
    YtId::parse(raw)
        .map(|y| y.as_str().to_string())
        .map_err(|_| AppError::BadRequest("invalid video id".into()))
}

fn require(state: &Ctx, id: &str) -> Result<db::LiveTvChannel, AppError> {
    channel(&state.db, id)?.ok_or_else(|| AppError::NotFound("unknown Live TV source".into()))
}

#[derive(serde::Serialize)]
struct ChannelDto {
    id: String,
    is_live: bool,
    /// The preview image is here; without one the UI does not ask for it.
    poster: bool,
    /// Listed in the directory: the UI shows the favorite star instead of the menu.
    station: bool,
    /// The video is on the disk: it plays without YouTube.
    stored: bool,
    title: String,
    url: String,
}

impl ChannelDto {
    fn new(c: db::LiveTvChannel, tv: &super::Tv) -> Self {
        Self {
            poster: poster::poster_path(tv.poster_dir(), &c.id).is_file(),
            stored: tv.pipeline.has_stored(&c.id),
            title: title_of(&c),
            station: station(&c.id).is_some_and(|s| s.listed),
            id: c.id,
            is_live: c.is_live,
            url: c.url,
        }
    }
}

async fn api_list(State(state): State<Ctx>) -> ApiResult {
    let list: Vec<ChannelDto> = db::try_livetv_list(&state.db)?
        .into_iter()
        .map(|c| ChannelDto::new(c, &state.tv))
        .collect();
    // Listing or adding never resolves a stream in advance: every request counts toward
    // YouTube's bot detection.
    Ok(Json(list).into_response())
}

#[derive(serde::Serialize)]
struct StationDto {
    id: &'static str,
    title: &'static str,
    group: &'static str,
}

/// The directory in display order (country, then name).
async fn api_stations() -> Response {
    let list: Vec<StationDto> = stations()
        .iter()
        .filter(|s| s.listed)
        .map(|s| StationDto {
            id: &s.id,
            title: &s.title,
            group: &s.group,
        })
        .collect();
    Json(list).into_response()
}

/// Exactly one of the two: a YouTube link or a station id from the directory.
#[derive(serde::Deserialize)]
struct AddReq {
    #[serde(default)]
    url: String,
    station: Option<String>,
    /// The name of the video, when the caller knows it (a hit of the search, which never is a
    /// live stream): then YouTube is not asked.
    #[serde(default)]
    title: String,
    /// Play it at once, also when it was added before.
    #[serde(default)]
    play: bool,
}

/// A video whose name the caller knows: nothing to ask YouTube.
fn named(url: &str, title: &str) -> Option<(String, String, String, bool)> {
    let title = title.trim();
    let id = crate::media::link::extract_yt_id(url).filter(|_| !title.is_empty())?;
    let id = parse_id(&id).ok()?;
    let watch = format!("https://www.youtube.com/watch?v={id}");
    Some((id, watch, title.chars().take(TITLE_MAX).collect(), false))
}

/// Longest name taken from a caller.
const TITLE_MAX: usize = 200;

async fn api_add(State(state): State<Ctx>, JsonBody(b): JsonBody<AddReq>) -> ApiResult {
    let url = b.url.trim().to_string();
    let (id, link, title, is_live) = if let Some(sid) = &b.station {
        let s = station(sid).ok_or_else(|| AppError::NotFound("unknown station".into()))?;
        (s.id.clone(), s.url.clone(), s.title.clone(), true)
    } else {
        crate::media::link::validate_youtube_url(&url).map_err(AppError::BadRequest)?;
        if let Some(known) = named(&url, &b.title) {
            known
        } else {
            let tools = state.tv.tools();
            let m = pipeline::fetch_meta(&tools, &url)
                .await
                .map_err(|e| AppError::Unavailable(format!("yt-dlp: {e}")))?;
            let watch = format!("https://www.youtube.com/watch?v={}", m.id);
            (m.id, watch, m.title, m.is_live)
        }
    };
    let added = db::try_livetv_insert(&state.db, &id, &link, &title, is_live)?;
    if b.play {
        playback::start_feed(&state, &source_for(&id))?;
    }
    if !added {
        if b.play {
            let c = require(&state, &id)?;
            return Ok(Json(ChannelDto::new(c, &state.tv)).into_response());
        }
        return Err(AppError::Conflict("This has already been added".into()));
    }
    db::log_event(
        &state.db,
        "manual",
        "ambient",
        "livetv_add",
        Some(&title),
        Some("ok"),
        "intern",
    );
    state.notify_playlists_changed("livetv");
    let c = require(&state, &id)?;
    // Only the thumbnail. Streams are not resolved in advance: only a click on Play may
    // start yt-dlp, to go easy on YouTube.
    state.tv.ensure_poster(&c.id);
    state.tv.keep_soon();
    Ok((StatusCode::CREATED, Json(ChannelDto::new(c, &state.tv))).into_response())
}

#[derive(serde::Deserialize)]
struct ListReq {
    url: String,
}

/// `POST /api/v1/livetv/list`: adds every video of a playlist. They are fetched to the disk one
/// after the other ([`super::keep`]) and play from there.
async fn api_add_list(State(state): State<Ctx>, JsonBody(b): JsonBody<ListReq>) -> ApiResult {
    let url = b.url.trim();
    crate::media::link::validate_youtube_url(url).map_err(AppError::BadRequest)?;
    let list = pipeline::fetch_list(&state.tv.tools(), url)
        .await
        .map_err(|e| AppError::Unavailable(format!("yt-dlp: {e}")))?;
    let (mut added, found) = (0, list.len());
    for m in list {
        let watch = format!("https://www.youtube.com/watch?v={}", m.id);
        if db::try_livetv_insert(&state.db, &m.id, &watch, &m.title, m.is_live)? {
            added += 1;
        }
    }
    if added > 0 {
        let note = format!("{added} videos");
        db::log_event(
            &state.db,
            "manual",
            "ambient",
            "livetv_add",
            Some(&note),
            Some("ok"),
            "intern",
        );
        state.notify_playlists_changed("livetv");
        state.tv.keep_soon();
    }
    Ok(Json(serde_json::json!({ "added": added, "found": found })).into_response())
}

async fn api_delete(State(state): State<Ctx>, Path(raw): Path<String>) -> ApiResult {
    let id = parse_id(&raw)?;
    let c = require(&state, &id)?;
    // A station from the directory keeps playing when it is merely unmarked.
    if station(&id).is_none_or(|s| !s.listed) {
        playback::stop_feed(&state, Some(&source_for(&id)))?;
    }
    if !db::try_livetv_delete(&state.db, &id)? {
        return Err(AppError::NotFound("unknown Live TV source".into()));
    }
    db::log_event(
        &state.db,
        "manual",
        "ambient",
        "livetv_remove",
        Some(&c.title),
        Some("ok"),
        "intern",
    );
    state.tv.pipeline.forget(&id);
    state.notify_playlists_changed("livetv");
    Ok((StatusCode::OK, "ok").into_response())
}

async fn api_play(State(state): State<Ctx>, Path(raw): Path<String>) -> ApiResult {
    let id = parse_id(&raw)?;
    require(&state, &id)?;
    playback::start_feed(&state, &source_for(&id))?;
    Ok((StatusCode::OK, "ok").into_response())
}

async fn api_stop(State(state): State<Ctx>) -> ApiResult {
    super::stop(&state)?;
    Ok((StatusCode::OK, "ok").into_response())
}

#[derive(serde::Deserialize)]
struct TrimReq {
    ms: i64,
}

async fn api_trim(State(state): State<Ctx>, JsonBody(b): JsonBody<TrimReq>) -> ApiResult {
    if !(-TRIM_MAX_MS..=TRIM_MAX_MS).contains(&b.ms) {
        let max = TRIM_MAX_MS;
        return Err(AppError::BadRequest(format!(
            "ms must be between -{max} and {max}"
        )));
    }
    db::try_kv_set(&state.db, KV_TRIM, &b.ms.to_string())?;
    Ok(Json(serde_json::json!({ "ms": b.ms })).into_response())
}

/// `GET /livetv/hls/{file}`: see [`pipeline::serve_hls`].
async fn hls_file(State(state): State<Ctx>, Path(name): Path<String>) -> Response {
    pipeline::serve_hls(state.tv.dir(), &name).await
}

/// `GET /livetv/poster/{id}.jpg`: thumbnail from its own directory (only valid YouTube ids, at
/// most [`poster::MAX_BYTES`]). 404 if missing; the client then falls back to
/// i.ytimg.com. `no-cache`, because the picture is renewed during playback.
async fn poster_file(State(state): State<Ctx>, Path(name): Path<String>) -> Response {
    let Some(id) = poster::poster_id(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = poster::poster_path(state.tv.poster_dir(), id);
    let ok = tokio::fs::metadata(&path)
        .await
        .is_ok_and(|m| m.is_file() && m.len() <= poster::MAX_BYTES);
    match (ok, tokio::fs::read(&path).await) {
        (true, Ok(bytes)) => {
            let mut r = Response::new(axum::body::Body::from(bytes));
            let h = r.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            r
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path as FsPath, PathBuf};
    use std::sync::Arc;

    use axum::http::{header, Method, StatusCode};
    use serde_json::json;
    use tokio::sync::mpsc::UnboundedReceiver;

    use super::super::{id_of, of, poster, view, LiveTv};
    use crate::audio::AudioCmd;
    use crate::db;
    use crate::media::pipeline::Status;
    use crate::test_support::{build_request, request, send, TestApp};
    use crate::{playback, AppState};

    const AJE: &str = "gCNeDWCI0vo";

    struct App {
        router: axum::Router,
        state: Arc<AppState>,
        rx: UnboundedReceiver<AudioCmd>,
        dir: PathBuf,
        _tmp: tempfile::TempDir,
    }

    /// Fake yt-dlp: prints the `--print` line with the metadata (id from `v=`); every call is
    /// appended as a line to `<root>/calls`.
    fn fake_ytdlp(root: &FsPath) -> PathBuf {
        let p = root.join("yt-dlp");
        crate::test_support::write_script(
            &p,
            &format!("#!/bin/sh\necho \"$*\" >> '{}/calls'\nfor a in \"$@\"; do url=\"$a\"; done\nid=\"${{url##*v=}}\"\nprintf '%s\\tTrue\\tAl Jazeera English | Live\\n' \"$id\"\n", root.display()),
        );
        p
    }

    fn app() -> App {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hls");
        std::fs::create_dir_all(&dir).unwrap();
        let tools = crate::tools::Tools::for_test(fake_ytdlp(tmp.path()), tmp.path().to_path_buf());
        let own = Arc::new(LiveTv::new(dir.clone(), tools, false));
        let app = TestApp::with_plugin(own);
        App {
            router: app.router,
            state: app.state,
            rx: app.audio_rx,
            dir,
            _tmp: tmp,
        }
    }

    fn drain(rx: &mut UnboundedReceiver<AudioCmd>) -> Vec<String> {
        let mut v = Vec::new();
        while let Ok(c) = rx.try_recv() {
            v.push(match c {
                AudioCmd::AmbientPause(b) => format!("pause:{b}"),
                AudioCmd::AmbientStop => "stop".into(),
                AudioCmd::AmbientLoop(_) => "loop".into(),
                _ => "other".into(),
            });
        }
        v
    }

    fn source(state: &AppState) -> String {
        db::try_kv_get(&state.db, "ambient_source")
            .unwrap()
            .unwrap_or_default()
    }

    // ---------------- CRUD ----------------

    #[tokio::test]
    async fn sources_add_list_duplicate_and_remove() {
        let a = app();
        let (st, body) = request(&a.router, Method::GET, "/api/v1/livetv", None).await;
        assert_eq!((st, body), (StatusCode::OK, json!([])));

        let url = format!("https://www.youtube.com/watch?v={AJE}");
        let (st, body) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv",
            Some(json!({ "url": url })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        assert_eq!(body["id"], AJE);
        assert_eq!(
            body["title"], "Al Jazeera English",
            "station name instead of the YouTube title"
        );
        assert_eq!(body["is_live"], true);
        assert_eq!(
            body["url"],
            format!("https://www.youtube.com/watch?v={AJE}")
        );

        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv",
            Some(json!({ "url": url })),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        let (_, body) = request(&a.router, Method::GET, "/api/v1/livetv", None).await;
        assert_eq!(body.as_array().unwrap().len(), 1);

        let (st, _) = request(
            &a.router,
            Method::DELETE,
            &format!("/api/v1/livetv/{AJE}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = request(
            &a.router,
            Method::DELETE,
            &format!("/api/v1/livetv/{AJE}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        let (_, body) = request(&a.router, Method::GET, "/api/v1/livetv", None).await;
        assert_eq!(body, json!([]));
    }

    /// Adding asks yt-dlp exactly ONCE (title) and does not resolve the stream.
    #[tokio::test]
    async fn adding_does_not_resolve_in_advance() {
        let a = app();
        let url = format!("https://www.youtube.com/watch?v={AJE}");
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv",
            Some(json!({ "url": url })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let calls = std::fs::read_to_string(a._tmp.path().join("calls")).unwrap();
        let lines: Vec<&str> = calls.lines().collect();
        assert_eq!(lines.len(), 1, "{calls}");
        assert!(
            lines[0].contains("--skip-download"),
            "metadata only: {calls}"
        );
        assert!(!of(&a.state).tv.is_cached(AJE));
    }

    /// Directory: a station plays without being marked; marking and unmarking work without yt-dlp
    /// (even while YouTube is paused), and unmarking does not stop playback.
    #[tokio::test]
    async fn station_play_mark_and_unmark_without_yt_dlp() {
        let a = app();
        of(&a.state).tv.tools().gate().trip_now();
        let list = request(&a.router, Method::GET, "/api/v1/livetv/stations", None)
            .await
            .1;
        let list = list.as_array().unwrap();
        let find = |id: &str| list.iter().find(|s| s["id"] == id);
        assert_eq!(
            find("tv-daserste"),
            Some(&json!({"id": "tv-daserste", "title": "Das Erste", "group": "Germany"}))
        );
        assert!(find("CQ3KsEbsYHs").is_none(), "Full HD only");

        let play = "/api/v1/livetv/tv-daserste/play";
        let (st, _) = request(&a.router, Method::POST, play, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            db::ambient_source(&a.state.db).unwrap(),
            "livetv:tv-daserste"
        );
        let dto = of(&a.state)
            .tv
            .dto(&a.state.db, "livetv:tv-daserste", 0, 1000)
            .unwrap();
        assert_eq!((dto.title.as_str(), dto.station), ("Das Erste", true));

        let body = |id: &str| Some(json!({ "station": id }));
        for (id, want) in [
            ("tv-daserste", StatusCode::CREATED),
            ("tv-daserste", StatusCode::CONFLICT),
            ("tv-nosuch", StatusCode::NOT_FOUND),
        ] {
            let (st, b) = request(&a.router, Method::POST, "/api/v1/livetv", body(id)).await;
            assert_eq!(st, want, "{id}: {b}");
        }
        for want in [StatusCode::OK, StatusCode::NOT_FOUND] {
            let path = "/api/v1/livetv/tv-daserste";
            let (st, _) = request(&a.router, Method::DELETE, path, None).await;
            assert_eq!(st, want);
        }
        assert_eq!(
            db::ambient_source(&a.state.db).unwrap(),
            "livetv:tv-daserste"
        );
        assert!(!a._tmp.path().join("calls").exists(), "no yt-dlp");
    }

    /// Adding while YouTube is paused: a clear message, no process.
    #[tokio::test]
    async fn adding_while_youtube_is_paused_starts_no_yt_dlp() {
        let a = app();
        of(&a.state).tv.tools().gate().trip_now();
        let url = format!("https://www.youtube.com/watch?v={AJE}");
        let (st, body) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv",
            Some(json!({ "url": url })),
        )
        .await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(body.to_string().contains("YouTube paused"), "{body}");
        assert!(!a._tmp.path().join("calls").exists(), "no yt-dlp");
    }

    /// Restart with Live TV as the stored source: do not resolve it, but stop and restore the
    /// previous source.
    #[tokio::test]
    async fn startup_does_not_resume_live_tv() {
        let mut a = app();
        db::try_livetv_insert(
            &a.state.db,
            "dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "YouTube",
            true,
        )
        .unwrap();
        db::try_kv_set(&a.state.db, "ambient_source", "livetv:dQw4w9WgXcQ").unwrap();
        db::try_kv_set(&a.state.db, playback::KV_PREV_SOURCE, "radio:srf1").unwrap();
        drain(&mut a.rx);
        assert!(playback::stop_feed_at_start(&a.state));
        assert_eq!(source(&a.state), "radio:srf1");
        assert_eq!(drain(&mut a.rx), vec!["stop"], "paused");
        assert!(id_of(&a.state.plan.read().source).is_none());
        assert!(!a._tmp.path().join("calls").exists(), "no yt-dlp");
        // Another source: nothing to do.
        assert!(!playback::stop_feed_at_start(&a.state));
        assert_eq!(source(&a.state), "radio:srf1");
        // A station that does not use YouTube keeps playing.
        let own = super::super::stations()[0].id.clone();
        db::try_kv_set(&a.state.db, "ambient_source", &format!("livetv:{own}")).unwrap();
        assert!(!playback::stop_feed_at_start(&a.state));
        assert_eq!(source(&a.state), format!("livetv:{own}"));
        // Not even if an update takes it out of the directory: its address is stored.
        let gone = "tv-gone";
        let url = "https://tv.example/live.m3u8";
        db::try_livetv_insert(&a.state.db, gone, url, "Gone", true).unwrap();
        db::try_kv_set(&a.state.db, "ambient_source", &format!("livetv:{gone}")).unwrap();
        assert!(!playback::stop_feed_at_start(&a.state));
        assert_eq!(source(&a.state), format!("livetv:{gone}"));
    }

    #[tokio::test]
    async fn only_youtube_https_urls_and_valid_ids() {
        let a = app();
        for bad in [
            "http://www.youtube.com/watch?v=gCNeDWCI0vo",
            "https://evil.example/watch?v=gCNeDWCI0vo",
            "--exec=rm youtube.com",
            "",
        ] {
            let (st, _) = request(
                &a.router,
                Method::POST,
                "/api/v1/livetv",
                Some(json!({ "url": bad })),
            )
            .await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{bad:?}");
        }
        for path in ["/api/v1/livetv/..%2Fx/play", "/api/v1/livetv/a.b/play"] {
            let (st, _) = request(&a.router, Method::POST, path, None).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{path}");
        }
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv/aaaaaaaaaaa/play",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }

    // ---------------- Source switching ----------------

    #[tokio::test]
    async fn live_tv_replaces_radio_and_stop_returns_to_idle() {
        let mut a = app();
        db::try_livetv_insert(
            &a.state.db,
            AJE,
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "AJE",
            true,
        )
        .unwrap();
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/ambient",
            Some(json!({ "source": "radio:srf1" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(a
            .state
            .plan
            .read()
            .stream
            .as_deref()
            .unwrap()
            .starts_with("http"));
        drain(&mut a.rx);

        let (st, _) = request(
            &a.router,
            Method::POST,
            &format!("/api/v1/livetv/{AJE}/play"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(source(&a.state), format!("livetv:{AJE}"));
        {
            let plan = a.state.plan.read();
            assert_eq!(
                plan.stream.as_deref(),
                Some("livetv:gCNeDWCI0vo"),
                "the engine plays Live TV sound instead of the radio"
            );
            assert!(plan.files.is_empty());
        }
        assert_eq!(drain(&mut a.rx), vec!["pause:false"]);
        // This is what the engine reports while Live TV is playing.
        a.state.now_playing.write().source = format!("livetv:{AJE}");

        let (st, _) = request(&a.router, Method::POST, "/api/v1/livetv/stop", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(source(&a.state), "radio:srf1", "previous source restored");
        assert_eq!(drain(&mut a.rx), vec!["stop"], "paused: nothing plays");
        let np = request(&a.router, Method::GET, "/api/v1/audio/nowplaying", None)
            .await
            .1;
        assert!(np["livetv"].is_null(), "no Live TV left in the status");
        // The paused engine does not update the status, so `source` must not stay on livetv:….
        assert_eq!(
            np["source"], "radio:srf1",
            "the status shows the restored source"
        );

        // Stop without Live TV playing changes nothing.
        let (st, _) = request(&a.router, Method::POST, "/api/v1/livetv/stop", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(source(&a.state), "radio:srf1");
        assert!(drain(&mut a.rx).is_empty());
    }

    #[tokio::test]
    async fn other_sources_replace_live_tv() {
        let a = app();
        db::try_livetv_insert(
            &a.state.db,
            AJE,
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "AJE",
            true,
        )
        .unwrap();
        request(
            &a.router,
            Method::POST,
            &format!("/api/v1/livetv/{AJE}/play"),
            None,
        )
        .await;
        // The generic source switch works as well.
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/ambient",
            Some(json!({ "source": "radio:srf1" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_ne!(
            a.state.plan.read().stream.as_deref(),
            Some("livetv:gCNeDWCI0vo")
        );
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/ambient",
            Some(json!({ "source": format!("livetv:{AJE}") })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            a.state.plan.read().stream.as_deref(),
            Some("livetv:gCNeDWCI0vo")
        );
        // An unknown Live TV source is not a valid source.
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/ambient",
            Some(json!({ "source": "livetv:aaaaaaaaaaa" })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn removing_the_playing_source_stops_it_first() {
        let mut a = app();
        db::try_livetv_insert(
            &a.state.db,
            "aaaaaaaaaaa",
            "https://www.youtube.com/watch?v=aaaaaaaaaaa",
            "Video",
            true,
        )
        .unwrap();
        request(
            &a.router,
            Method::POST,
            "/api/v1/livetv/aaaaaaaaaaa/play",
            None,
        )
        .await;
        drain(&mut a.rx);
        let (st, _) = request(
            &a.router,
            Method::DELETE,
            "/api/v1/livetv/aaaaaaaaaaa",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(source(&a.state), "local");
        assert_eq!(a.state.plan.read().stream, None);
        assert_eq!(drain(&mut a.rx), vec!["stop"]);
    }

    // ---------------- HLS route ----------------

    const PL: &str = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:5.000000,\n#EXT-X-PROGRAM-DATE-TIME:2026-11-17T00:04:06.541+0100\nseg000000.ts\n";

    #[tokio::test]
    async fn hls_playlist_has_type_no_store_and_utc_pdt() {
        let a = app();
        std::fs::write(a.dir.join("live.m3u8"), PL).unwrap();
        std::fs::write(a.dir.join("seg000000.ts"), b"\x47TS").unwrap();
        let r = send(
            &a.router,
            build_request(Method::GET, "/livetv/hls/live.m3u8?g=3", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.headers[header::CONTENT_TYPE],
            "application/vnd.apple.mpegurl"
        );
        assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
        let text = r.body.as_str().unwrap();
        assert!(
            text.contains("#EXT-X-PROGRAM-DATE-TIME:2026-11-16T23:04:06.541Z"),
            "{text}"
        );

        let r = send(
            &a.router,
            build_request(Method::GET, "/livetv/hls/seg000000.ts", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.headers[header::CONTENT_TYPE], "video/mp2t");
        assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    }

    #[tokio::test]
    async fn hls_route_refuses_traversal_and_other_files() {
        let a = app();
        // Bait: a file next to the HLS directory and a wrong extension inside it.
        std::fs::write(a.dir.parent().unwrap().join("secret.m3u8"), "classified").unwrap();
        std::fs::write(a.dir.join("notes.txt"), "x").unwrap();
        std::fs::write(a.dir.join("seg1.mp4"), "x").unwrap();
        for uri in [
            "/livetv/hls/..%2Fsecret.m3u8",
            "/livetv/hls/%2e%2e%2fsecret.m3u8",
            "/livetv/hls/../secret.m3u8",
            "/livetv/hls/notes.txt",
            "/livetv/hls/seg1.mp4",
            "/livetv/hls/secret.m3u8",
            "/livetv/hls/live.m3u8", // does not exist (yet)
            "/livetv/hls/seg999.ts", // does not exist
            "/livetv/hls/",
            "/livetv/hls/a/seg1.ts",
        ] {
            let r = send(&a.router, build_request(Method::GET, uri, None)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
            assert_ne!(r.body.as_str(), Some("classified"), "{uri}");
        }
    }

    #[tokio::test]
    async fn thumbnail_needs_a_valid_id_and_respects_the_size_limit() {
        let a = app();
        let pd = of(&a.state).tv.poster_dir().to_path_buf();
        assert_ne!(pd, a.dir, "a separate directory, not the one HLS cleans up");
        std::fs::create_dir_all(&pd).unwrap();
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpg.resize(4096, 7);
        std::fs::write(pd.join("gCNeDWCI0vo.jpg"), &jpg).unwrap();
        std::fs::write(pd.parent().unwrap().join("secret.jpg"), b"classified").unwrap();
        let r = send(
            &a.router,
            build_request(Method::GET, "/livetv/poster/gCNeDWCI0vo.jpg", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.headers[header::CONTENT_TYPE], "image/jpeg");
        assert_eq!(r.headers[header::CACHE_CONTROL], "private, no-cache");
        // The list says which images are here, so that nobody asks for the others.
        for id in ["gCNeDWCI0vo", "aaaaaaaaaaa"] {
            let url = format!("https://www.youtube.com/watch?v={id}");
            db::try_livetv_insert(&a.state.db, id, &url, id, true).unwrap();
        }
        let (_, list) = request(&a.router, Method::GET, "/api/v1/livetv", None).await;
        for ch in list.as_array().unwrap() {
            assert_eq!(ch["poster"], ch["id"] == "gCNeDWCI0vo", "{ch}");
        }
        for uri in [
            "/livetv/poster/aaaaaaaaaaa.jpg", // does not exist
            "/livetv/poster/..%2Fsecret.jpg",
            "/livetv/poster/secret.jpg",
            "/livetv/poster/gCNeDWCI0vo.png",
            "/livetv/poster/gCNeDWCI0vo",
        ] {
            let r = send(&a.router, build_request(Method::GET, uri, None)).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{uri}");
        }
        // A file that is too large is not served.
        let f = std::fs::File::create(pd.join("aaaaaaaaaaa.jpg")).unwrap();
        f.set_len(poster::MAX_BYTES + 1).unwrap();
        let r = send(
            &a.router,
            build_request(Method::GET, "/livetv/poster/aaaaaaaaaaa.jpg", None),
        )
        .await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
    }

    // ---------------- Status DTO ----------------

    #[tokio::test]
    async fn nowplaying_contains_livetv_with_hls_height_and_sync() {
        let a = app();
        db::try_livetv_insert(
            &a.state.db,
            AJE,
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "Al Jazeera English",
            true,
        )
        .unwrap();
        let np = request(&a.router, Method::GET, "/api/v1/audio/nowplaying", None)
            .await
            .1;
        assert!(np["livetv"].is_null());

        request(
            &a.router,
            Method::POST,
            &format!("/api/v1/livetv/{AJE}/play"),
            None,
        )
        .await;
        // The pipeline is still starting: the block is there, but without hls_url/delay.
        let np = request(&a.router, Method::GET, "/api/v1/audio/nowplaying", None)
            .await
            .1;
        assert_eq!(np["livetv"]["id"], AJE);
        assert_eq!(np["livetv"]["title"], "Al Jazeera English");
        assert!(np["livetv"]["hls_url"].is_null());
        assert!(np["livetv"]["sync"]["delay_ms"].is_null());
        assert_eq!(np["livetv"]["sync"]["snap_buffer_ms"], 1000);
        assert_eq!(np["title"], "Al Jazeera English");

        // Pipeline ready and engine anchor set: hls_url, height and measured delay.
        let lt = &of(&a.state).tv;
        let (gen, _tx) = lt.feed().install(true);
        lt.set_status(Some(Status {
            id: AJE.into(),
            generation: gen,
            height: Some(1080),
            video_format: "270".into(),
            audio_format: "234".into(),
            is_live: true,
            ready: true,
            p0_ms: Some(1_000_000),
            restarts: 0,
            last_error: None,
            retry_at_ms: None,
            halted: false,
            cached: false,
        }));
        let now = chrono::Utc::now().timestamp_millis();
        // Frame 480000 (PDT 1 010 000) has just reached the mixer.
        lt.feed().report(gen, now, 480_000);
        db::try_kv_set(&a.state.db, view::KV_TRIM, "25").unwrap();
        let np = request(&a.router, Method::GET, "/api/v1/audio/nowplaying", None)
            .await
            .1;
        let l = &np["livetv"];
        assert_eq!(l["hls_url"], format!("/livetv/hls/live.m3u8?g={gen}"));
        assert_eq!(l["height"], 1080);
        assert_eq!(l["is_live"], true);
        assert_eq!(l["sync"]["trim_ms"], 25);
        let delay = l["sync"]["delay_ms"].as_i64().unwrap();
        assert_eq!(delay, now - 1_010_000 + 1000 + 25);
        let server = l["sync"]["server_ms"].as_i64().unwrap();
        assert!((server - now).abs() < 5_000);
        assert_eq!(l["state"], "playing");
        assert!(l["error"].is_null());
    }

    /// When yt-dlp fails YouTube's bot check, the UI must say so instead of showing "Starting"
    /// forever.
    #[tokio::test]
    async fn nowplaying_reports_start_and_error_state() {
        let a = app();
        db::try_livetv_insert(
            &a.state.db,
            AJE,
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "Al Jazeera English",
            true,
        )
        .unwrap();
        request(
            &a.router,
            Method::POST,
            &format!("/api/v1/livetv/{AJE}/play"),
            None,
        )
        .await;
        let np = request(&a.router, Method::GET, "/api/v1/audio/nowplaying", None)
            .await
            .1;
        assert_eq!(np["livetv"]["state"], "starting");
        assert!(np["livetv"]["error"].is_null());
        assert_eq!(np["livetv"]["step"], "resolving");
        assert_eq!(np["livetv"]["cached"], true, "direct stream: short start");
        assert_eq!(np["livetv"]["poster_url"], "/livetv/poster/gCNeDWCI0vo.jpg");

        let now = chrono::Utc::now().timestamp_millis();
        of(&a.state).tv.set_status(Some(Status {
            id: AJE.into(),
            generation: 0,
            height: None,
            video_format: String::new(),
            audio_format: String::new(),
            is_live: false,
            ready: false,
            p0_ms: None,
            restarts: 3,
            last_error: Some("yt-dlp: exit code Some(1): ERROR: [youtube] gCNeDWCI0vo: Sign in to confirm you're not a bot.".into()),
            retry_at_ms: Some(now + 10_000),
            halted: false,
            cached: false,
        }));
        let l = request(&a.router, Method::GET, "/api/v1/audio/nowplaying", None)
            .await
            .1["livetv"]
            .clone();
        assert_eq!(l["state"], "error");
        assert_eq!(l["error"], "bot_check");
        let wait = l["retry_in_ms"].as_i64().unwrap();
        assert!((5_000..=10_000).contains(&wait), "{wait}");
        assert!(l["hls_url"].is_null());
        assert!(l.get("blocked_until_ms").is_none(), "no field for a block");
    }

    #[tokio::test]
    async fn trim_is_limited() {
        let a = app();
        let (st, _) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv/trim",
            Some(json!({ "ms": -120 })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(view::trim_ms(&a.state.db), -120);
        for ms in [9000, i64::MIN] {
            let uri = "/api/v1/livetv/trim";
            let (st, _) = request(&a.router, Method::POST, uri, Some(json!({ "ms": ms }))).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{ms}");
        }
        assert_eq!(view::trim_ms(&a.state.db), -120);
    }

    // ---------------- videos kept on the device ----------------

    const SONG: &str = "M7lc1UVf-VE";

    /// Like [`app`], with a video store. The fake yt-dlp names two videos and a live stream for
    /// a playlist, answers a question for the streams of a video (a live stream while the file
    /// `live` exists, a bot check while `down` exists), and notes every call; the fake ffmpeg
    /// writes the file it is asked for.
    fn keeping_app() -> App {
        let tmp = tempfile::tempdir().unwrap();
        let (root, dir) = (tmp.path().to_path_buf(), tmp.path().join("hls"));
        std::fs::create_dir_all(&dir).unwrap();
        let ytdlp = root.join("yt-dlp");
        let r = root.display();
        let script = format!(
            r#"#!/bin/sh
echo "$*" >> '{r}/calls'
case "$*" in *--flat-playlist*) printf 'aaaaaaaaaaa\tnot_live\tOne\nbbbbbbbbbbb\tis_live\tNow\nccccccccccc\tNA\t[Private video]\n{SONG}\tNA\tSong\n'; exit 0;; esac
[ -f '{r}/down' ] && {{ echo "ERROR: Sign in to confirm you're not a bot." >&2; exit 1; }}
live=false; [ -f '{r}/live' ] && live=true
printf '{{"id":"x","is_live":'"$live"',"requested_formats":[{{"format_id":"270","url":"https://v.test/v.m3u8","vcodec":"avc1.640028","acodec":"none","height":1080}},{{"format_id":"234","url":"https://a.test/a.m3u8","vcodec":"none","acodec":"mp4a.40.2"}}]}}\n'
"#
        );
        crate::test_support::write_script(&ytdlp, &script);
        let ffmpeg = "#!/bin/sh\nfor out; do :; done\nprintf video > \"$out\"\n";
        crate::test_support::write_script(&root.join("ffmpeg"), ffmpeg);
        let tools = crate::tools::Tools::for_test(ytdlp, root.clone());
        let own = Arc::new(LiveTv::keeping(
            dir.clone(),
            tools,
            false,
            root.join("videos"),
        ));
        let app = TestApp::with_plugin(own);
        App {
            router: app.router,
            state: app.state,
            rx: app.audio_rx,
            dir,
            _tmp: tmp,
        }
    }

    fn calls(a: &App) -> String {
        std::fs::read_to_string(a._tmp.path().join("calls")).unwrap_or_default()
    }

    async fn stored(a: &App, id: &str) -> bool {
        for _ in 0..200 {
            if !of(&a.state).tv.storing() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        of(&a.state).tv.has_stored(id)
    }

    #[tokio::test]
    async fn a_search_hit_is_added_and_played_without_asking_youtube() {
        let a = keeping_app();
        let hit = json!({ "url": format!("https://www.youtube.com/watch?v={SONG}"), "title": "Song", "play": true });
        let (st, body) =
            request(&a.router, Method::POST, "/api/v1/livetv", Some(hit.clone())).await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        assert_eq!(
            (&body["title"], &body["is_live"], &body["stored"]),
            (&json!("Song"), &json!(false), &json!(false))
        );
        assert_eq!(source(&a.state), format!("livetv:{SONG}"));
        assert_eq!(calls(&a), "", "the name came with the request");

        // Again: it plays, and is not an error. Without "play" it still is.
        playback::stop_feed(&of(&a.state), None).unwrap();
        let (st, _) = request(&a.router, Method::POST, "/api/v1/livetv", Some(hit)).await;
        assert_eq!(
            (st, source(&a.state)),
            (StatusCode::OK, format!("livetv:{SONG}"))
        );
        let again =
            json!({ "url": format!("https://www.youtube.com/watch?v={SONG}"), "title": "Song" });
        let (st, _) = request(&a.router, Method::POST, "/api/v1/livetv", Some(again)).await;
        assert_eq!(st, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn a_playlist_adds_its_videos_and_they_are_fetched_to_the_disk() {
        let a = keeping_app();
        let list = json!({ "url": "https://www.youtube.com/playlist?list=PL123" });
        let (st, body) = request(
            &a.router,
            Method::POST,
            "/api/v1/livetv/list",
            Some(list.clone()),
        )
        .await;
        assert_eq!(
            (st, &body),
            (StatusCode::OK, &json!({ "added": 3, "found": 3 })),
            "the private one is left out"
        );
        let (_, body) = request(&a.router, Method::POST, "/api/v1/livetv/list", Some(list)).await;
        assert_eq!(body, json!({ "added": 0, "found": 3 }));
        let bad = json!({ "url": "https://example.org/playlist?list=PL123" });
        let (st, _) = request(&a.router, Method::POST, "/api/v1/livetv/list", Some(bad)).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // What the worker does for one video: ask once, copy, and then it is there.
        let tv = of(&a.state).tv.clone();
        let url = "https://www.youtube.com/watch?v=aaaaaaaaaaa";
        std::fs::write(a._tmp.path().join("down"), "").unwrap();
        let refused = tv.fetch_for_later("aaaaaaaaaaa", url).await;
        assert!(refused.unwrap_err().contains("not a bot"));
        assert!(!stored(&a, "aaaaaaaaaaa").await);
        // The gate is closed now: YouTube is not asked until it opens again.
        let asked = calls(&a).lines().count();
        assert!(tv.fetch_for_later("aaaaaaaaaaa", url).await.is_err());
        assert_eq!(calls(&a).lines().count(), asked);
        std::fs::remove_file(a._tmp.path().join("down")).unwrap();
        tv.tools().gate().report_success();
        assert_eq!(
            tv.fetch_for_later("aaaaaaaaaaa", url).await,
            Ok(crate::media::pipeline::Later::Started)
        );
        assert!(stored(&a, "aaaaaaaaaaa").await);
        assert_eq!(
            tv.fetch_for_later("aaaaaaaaaaa", url).await,
            Ok(crate::media::pipeline::Later::Nothing)
        );

        // A live stream is never kept.
        std::fs::write(a._tmp.path().join("live"), "").unwrap();
        let live = tv
            .fetch_for_later(SONG, "https://www.youtube.com/watch?v=x")
            .await;
        assert_eq!(live, Ok(crate::media::pipeline::Later::Live));

        // The list says what is on the disk, and removing a video removes its file.
        let (_, body) = request(&a.router, Method::GET, "/api/v1/livetv", None).await;
        let kept: Vec<bool> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["stored"] == true)
            .collect();
        assert_eq!(kept, [true, false, false]);
        let (st, _) = request(
            &a.router,
            Method::DELETE,
            "/api/v1/livetv/aaaaaaaaaaa",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(!tv.has_stored("aaaaaaaaaaa"));
    }
}
