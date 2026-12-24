//! What the UI learns about live TV: saved stations, titles, fine-tuning and the `livetv` block
//! in Now Playing.

use super::{id_of, is_station, station, Tv, HLS_ROUTE};
use crate::db::{self, Db};
use crate::media::pipeline::PLAYLIST;

/// kv: fine-tuning of the video delay in ms.
pub const KV_TRIM: &str = "livetv_trim_ms";
/// Allowed fine-tuning (±5 s).
pub const TRIM_MAX_MS: i64 = 5000;

/// A saved source or a station from the directory (which also plays without being saved).
pub fn channel(db: &Db, id: &str) -> db::DbResult<Option<db::LiveTvChannel>> {
    let saved = db::try_livetv_get(db, id)?;
    Ok(saved.or_else(|| {
        station(id).map(|s| db::LiveTvChannel {
            id: s.id.clone(),
            url: s.url.clone(),
            title: s.title.clone(),
            is_live: true,
            created_at: 0,
        })
    }))
}

/// Fine-tuning from the kv (default 0, clamped).
pub fn trim_ms(db: &Db) -> i64 {
    db::kv_get(db, KV_TRIM)
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        .clamp(-TRIM_MAX_MS, TRIM_MAX_MS)
}

/// Known stations are named after the station, not after the YouTube title.
pub fn title_of(c: &db::LiveTvChannel) -> String {
    station(&c.id).map_or_else(|| c.title.clone(), |s| s.title.clone())
}

/// `livetv` block of the Now Playing DTO (only if live TV is the active source).
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct LiveTvDto {
    /// Height of the selected video format (e.g. 1080), once resolved.
    pub height: Option<u32>,
    /// HLS playlist, once the pipeline has written a segment.
    pub hls_url: Option<String>,
    pub id: String,
    pub is_live: bool,
    pub sync: SyncDto,
    /// `starting` (resolving or first segment), `playing` (hls_url present) or `error` (last
    /// attempt failed, the next one is running or planned).
    pub state: &'static str,
    /// With `error`: the cause as a fixed key (`bot_check`, `login_required`, `unavailable`,
    /// `timeout`, `network`, otherwise `failed`); full text in the journal.
    pub error: Option<&'static str>,
    /// With `error`: time until the next attempt (ms), if planned; `None` = only silent
    /// attempts at a slow pace, a click tries immediately.
    pub retry_in_ms: Option<i64>,
    /// Startup step for the loading indicator: `resolving` (yt-dlp), `spawning` (ffmpeg until
    /// the first segment), `ready` (playlist available).
    pub step: &'static str,
    /// Started without yt-dlp (stored URLs): expected to take ~1.5 s instead of ~4 s.
    pub cached: bool,
    /// Local preview image (404 until one has been fetched).
    pub poster_url: String,
    /// A station from the directory: `title` is "station · programme" and may be shown on the
    /// dashboard (YouTube titles stay hidden there).
    pub station: bool,
    pub title: String,
}

/// Sync target: the client shows the frame with PDT `server_ms − delay_ms`.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct SyncDto {
    /// `None` = not measurable yet (pipeline starting, no engine anchor).
    pub delay_ms: Option<i64>,
    /// Server clock when the response was created (Unix ms); the client measures the clock
    /// offset by round trip against `GET /api/time`.
    pub server_ms: i64,
    pub snap_buffer_ms: i64,
    pub trim_ms: i64,
}

impl Tv {
    /// "station · programme" while the programme of a station is known.
    pub(super) fn title(&self, ch: &db::LiveTvChannel, now_ms: i64) -> String {
        match self.programme(&ch.id, now_ms) {
            Some(p) => format!("{} · {p}", title_of(ch)),
            None => title_of(ch),
        }
    }

    /// Builds the `livetv` block for the active source `source` (otherwise `None`).
    /// `output_ms`: what the way from the engine to the ear adds.
    pub fn dto(&self, db: &Db, source: &str, now_ms: i64, output_ms: i64) -> Option<LiveTvDto> {
        let id = id_of(source)?;
        let ch = channel(db, id).ok()??;
        let is_station = is_station(id, &ch.url);
        let lt = self;
        let st = lt.status().filter(|s| s.id == id);
        let trim = trim_ms(db);
        Some(LiveTvDto {
            height: st.as_ref().and_then(|s| s.height),
            hls_url: st
                .as_ref()
                .filter(|s| s.ready)
                .map(|s| format!("{}/{}?g={}", HLS_ROUTE, PLAYLIST, s.generation)),
            state: match st.as_ref() {
                Some(s) if s.ready => "playing",
                Some(s) if s.last_error.is_some() => "error",
                _ => "starting",
            },
            error: st
                .as_ref()
                .filter(|s| !s.ready)
                .and_then(|s| s.last_error.as_deref())
                .map(|e| crate::tools::ytgate::error_kind(e).unwrap_or("failed")),
            retry_in_ms: st
                .as_ref()
                .filter(|s| !s.ready)
                .and_then(|s| s.retry_at_ms)
                .map(|t| (t - now_ms).max(0)),
            step: match st.as_ref() {
                Some(s) if s.ready => "ready",
                Some(s) if !s.video_format.is_empty() => "spawning",
                _ => "resolving",
            },
            cached: st
                .as_ref()
                .filter(|s| !s.video_format.is_empty())
                .map_or_else(|| is_station || lt.is_cached(id), |s| s.cached),
            poster_url: format!("/livetv/poster/{id}.jpg"),
            title: lt.title(&ch, now_ms),
            station: is_station,
            id: ch.id,
            is_live: st.as_ref().map_or(ch.is_live, |s| s.is_live || ch.is_live),
            sync: SyncDto {
                delay_ms: lt.delay(now_ms, output_ms, trim),
                server_ms: now_ms,
                snap_buffer_ms: output_ms,
                trim_ms: trim,
            },
        })
    }
}
