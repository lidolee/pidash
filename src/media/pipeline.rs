//! Picture and sound from a station or a video on the web, as one supervised ffmpeg pipeline.
//! Whoever shows such a source owns an instance: its directory, its sound, its limits.
//!
//! **Signal path:**
//!
//! ```text
//! yt-dlp -j  ──>  video URL (HLS, avc1, ≤1080p) + audio URL (HLS, AAC)
//!                         │
//! ffmpeg -i video -i audio
//!   ├─ -map 0:v -c copy -f hls  ──>  <dir>/live.m3u8 + seg*.ts  (PDT, no transcoding)
//!   └─ -map 1:a -f f32le 48k/2  ──>  stdout ──> pump_pcm ──> Feed ──> Engine
//!                                                      (the same ambient sink as radio:
//!                                                       volume, ducking, adhan, Snapcast)
//! ```
//!
//! A station with its own stream ([`direct`]) plays straight from the broadcaster, everything
//! else goes through yt-dlp.
//!
//! **Synchronization:** on every tick the engine reports which PCM frame is currently at the
//! rodio mixer ([`Feed::report`]). Audio frame 0 and video media time 0 come from the same
//! segment number of the source (both YouTube playlists carry the same `MEDIA-SEQUENCE`/PDT,
//! measured on the Pi), and ffmpeg writes the PDT of a segment as `P0 + Σ EXTINF` (measured),
//! so `PDT(frame n) = P0 + n/48000`. From this follows the delay relative to the server clock
//! with which the client must play its video, see [`sync::delay_ms`].
//!
//! Here are the state an owner sees and the files it serves. [`supervisor`] decides when ffmpeg
//! starts and starts again, [`running`] looks after the one that runs.

mod cache;
mod direct;
mod ffmpeg;
mod hls;
mod running;
pub mod store;
mod supervisor;
mod sync;
#[cfg(test)]
mod testdata;
mod ytdlp;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};

use crate::tools::Tools;

use self::cache::ResolveCache;
use self::sync::delay_ms;
use self::ytdlp::{resolve, Resolved};
use super::feed::Feed;

pub use self::hls::{hls_file, normalize_playlist, HlsFile};
pub use self::ytdlp::{fetch_list, fetch_meta};

/// Name of the playlist in the HLS directory.
pub const PLAYLIST: &str = "live.m3u8";

/// What the owner of a pipeline does alongside it, such as keeping a preview picture. Called
/// from the supervisor's loop: every call returns at once.
pub trait Alongside: Send + Sync + 'static {
    /// The source `id` was selected.
    fn selected(&self, _id: &str) {}
    /// Every round of the supervisor while `want` is selected.
    fn round(&self, _want: &Want) {}
    /// The picture of `id` has been running for a while, and again every few minutes: its
    /// playlist and segments are in `dir`.
    fn picture(&self, _id: &str, _dir: &Path) {}
}

/// Nothing alongside.
impl Alongside for () {}

/// Time constants of the supervisor (tests shorten them).
#[derive(Debug, Clone)]
pub struct Timing {
    /// Check interval.
    pub poll: Duration,
    /// First wait after a failure. Failed resolution: `backoff_min · 1, 2, 4, 8` (2, 4, 8, 16
    /// s), then a halt. A running pipeline aborts: one re-resolution after `backoff_min`.
    pub backoff_min: Duration,
    /// A pipeline must run this long for expiring URLs to count as a planned refresh (otherwise
    /// it counts as an abort).
    pub backoff_max: Duration,
    /// A pipeline must run this long to earn another fast re-resolution after an abort.
    pub stable: Duration,
    /// Interval of the silent attempts once the fast ones are used up: as long as the source
    /// stays selected, PiDash does not give up. See also [`Pipeline::retry_within`].
    pub slow_retry: Duration,
    /// This long without PCM = the pipeline hangs -> restart.
    pub stall: Duration,
    /// This long without a new segment = the picture is frozen (audio and video are often
    /// separate streams, so the audio keeps running) -> restart.
    pub picture_stall: Duration,
    /// Resolve again this long before the googlevideo URLs expire (s).
    pub refresh_margin_secs: i64,
    /// End of a video: the longest the supervisor waits (counting only time that is not held)
    /// for the engine to play the channel empty.
    pub finish_timeout: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_millis(500),
            backoff_min: Duration::from_secs(2),
            backoff_max: Duration::from_secs(120),
            stable: Duration::from_secs(60),
            slow_retry: Duration::from_secs(300),
            stall: Duration::from_secs(25),
            picture_stall: Duration::from_secs(30),
            refresh_margin_secs: 300,
            // Channel (~8 s) + sink + reserve.
            finish_timeout: Duration::from_secs(40),
        }
    }
}

/// Requested source (from the active ambient source + DB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    pub id: String,
    pub url: String,
    /// `url` is the station's own stream ([`direct`]).
    pub direct: bool,
}

/// Public state of the running (or restarting) pipeline.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub id: String,
    /// Generation of the audio channel (new pipeline = new generation).
    pub generation: u64,
    pub height: Option<u32>,
    pub video_format: String,
    pub audio_format: String,
    pub is_live: bool,
    /// `live.m3u8` exists with at least one segment.
    pub ready: bool,
    /// PDT of segment 0 of this pipeline (ms): the origin of the audio frames.
    pub p0_ms: Option<i64>,
    /// Restarts since switching to this source.
    pub restarts: u32,
    pub last_error: Option<String>,
    /// Next attempt after an error (Unix ms), while waiting for it.
    pub retry_at_ms: Option<i64>,
    /// Fast attempts used up (see [`supervisor`]): the UI shows the error. In the background only the silent interval [`Timing::slow_retry`]
    /// continues; a click immediately starts a new series.
    pub halted: bool,
    /// The running pipeline started with stored URLs (fast start).
    pub cached: bool,
}

/// What [`Pipeline::fetch_for_later`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Later {
    /// The copy is running.
    Started,
    /// Nothing to do now: no store, another copy is running, or the video is there already.
    Nothing,
    /// It is a live stream: never kept.
    Live,
}

/// One pipeline: configuration + state; [`Pipeline::run`] is the supervisor.
pub struct Pipeline {
    tools: RwLock<Tools>,
    dir: PathBuf,
    tap: Arc<Feed>,
    /// PCM goes to the engine (audio build) instead of being discarded.
    pcm_to_engine: bool,
    timing: Timing,
    /// See [`Pipeline::retry_within`].
    retry_within: Mutex<Option<Duration>>,
    status: RwLock<Option<Status>>,
    /// yt-dlp results per id (see [`ResolveCache`]).
    cache: Mutex<ResolveCache>,
    /// Last click on play: (counter, id). Each click allows a fresh series of attempts (also
    /// for the source that is already active).
    click: Mutex<(u64, String)>,
    alongside: Arc<dyn Alongside>,
    /// Wakes the supervisor immediately (play/stop) instead of on the next tick.
    wake: tokio::sync::Notify,
    /// Where normal videos are kept, if they are ([`store`]).
    store: Option<Arc<store::Store>>,
}

impl Pipeline {
    pub fn new(
        tap: Arc<Feed>,
        dir: PathBuf,
        tools: Tools,
        pcm_to_engine: bool,
        timing: Timing,
    ) -> Self {
        Self {
            tools: RwLock::new(tools),
            tap,
            pcm_to_engine,
            timing,
            retry_within: Mutex::new(None),
            status: RwLock::new(None),
            cache: Mutex::new(ResolveCache::default()),
            click: Mutex::new((0, String::new())),
            dir,
            alongside: Arc::new(()),
            wake: tokio::sync::Notify::new(),
            store: None,
        }
    }

    /// Keeps normal videos in `store` and plays them from there.
    pub fn keeping(mut self, store: Arc<store::Store>) -> Self {
        self.store = Some(store);
        self
    }

    /// Is the video `id` on the disk (it plays without YouTube)?
    pub fn has_stored(&self, id: &str) -> bool {
        self.store.as_ref().is_some_and(|s| s.has(id))
    }

    /// The owner removed the video `id`: its file goes as well.
    pub fn forget(&self, id: &str) {
        if let Some(store) = &self.store {
            store.forget(id);
        }
        self.cache.lock().invalidate(id);
    }

    /// Fetches the video `id` for later, without playing it: asks YouTube for its streams (as a
    /// download: not while YouTube refuses the device) and starts the copy. One at a time.
    pub async fn fetch_for_later(&self, id: &str, url: &str) -> Result<Later, String> {
        let Some(store) = self.store.as_ref().filter(|s| !s.busy() && !s.has(id)) else {
            return Ok(Later::Nothing);
        };
        let now = chrono::Utc::now().timestamp();
        let known = self.cache.lock().get(id, now);
        let r = match known {
            Some(r) => r,
            None => {
                let purpose = crate::tools::Purpose::Download;
                let r = ytdlp::resolve_as(&self.tools(), purpose, url).await?;
                self.remember(id, r.clone());
                r
            }
        };
        if r.is_live {
            return Ok(Later::Live);
        }
        let started = store.keep(self.tools().ffmpeg(), id, &r);
        Ok(if started {
            Later::Started
        } else {
            Later::Nothing
        })
    }

    /// Is a video being copied to the disk right now?
    pub fn storing(&self) -> bool {
        self.store.as_ref().is_some_and(|s| s.busy())
    }

    /// Removes the kept videos that nobody played for half a year.
    pub fn sweep_store(&self) {
        if let Some(store) = &self.store {
            let gone = store.sweep(std::time::SystemTime::now(), store::KEEP);
            if gone > 0 {
                tracing::info!(
                    gone,
                    "video store: removed what nobody played for half a year"
                );
            }
        }
    }

    /// With something that runs alongside.
    pub fn with(mut self, alongside: Arc<dyn Alongside>) -> Self {
        self.alongside = alongside;
        self
    }

    /// Have the supervisor check immediately (source changed).
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// The user clicked play for `id` (possibly on the source already running): a fresh
    /// attempt, see [`Pipeline::run`]. Wakes the supervisor.
    pub fn user_click(&self, id: &str) {
        {
            let mut c = self.click.lock();
            c.0 += 1;
            c.1 = id.to_string();
        }
        self.wake();
    }

    /// While the picture is urgent: the silent attempts follow each other after `at_most` instead
    /// of [`Timing::slow_retry`]. Also applies to a wait that has already begun; `None` = no
    /// longer urgent.
    pub fn retry_within(&self, at_most: Option<Duration>) {
        *self.retry_within.lock() = at_most;
    }

    /// Interval of the silent attempts now.
    fn slow_retry(&self) -> Duration {
        let slow = self.timing.slow_retry;
        self.retry_within.lock().map_or(slow, |d| d.min(slow))
    }

    /// Is there a usable stored resolution for `id` (start without yt-dlp)?
    pub fn is_cached(&self, id: &str) -> bool {
        self.cache
            .lock()
            .get(id, chrono::Utc::now().timestamp())
            .is_some()
    }

    /// HLS directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[cfg(test)]
    pub(crate) fn feed(&self) -> &Arc<Feed> {
        &self.tap
    }

    pub fn tools(&self) -> Tools {
        self.tools.read().clone()
    }

    pub fn status(&self) -> Option<Status> {
        self.status.read().clone()
    }

    fn remember(&self, id: &str, r: Resolved) {
        let now = chrono::Utc::now().timestamp();
        self.cache
            .lock()
            .put(id, r, now, self.timing.refresh_margin_secs);
    }

    /// Resolution for `id`: from the cache or fresh via yt-dlp (`true` = from the cache).
    /// Stations with their own stream need neither yt-dlp nor the cache.
    async fn resolve_cached(&self, w: &Want) -> Result<(Resolved, bool), String> {
        let (id, url) = (w.id.as_str(), w.url.as_str());
        if w.direct {
            let curl = self.tools.read().curl().to_path_buf();
            return Ok((direct::resolve(&curl, url, &self.dir).await?, false));
        }
        // A video kept on the device needs neither YouTube nor the network.
        if let Some(r) = self.store.as_ref().and_then(|s| s.stored(id)) {
            return Ok((r, true));
        }
        let now = chrono::Utc::now().timestamp();
        if let Some(r) = self.cache.lock().get(id, now) {
            return Ok((r, true));
        }
        let r = resolve(&self.tools(), url).await?;
        self.remember(id, r.clone());
        if let Some(store) = &self.store {
            self.sweep_store();
            store.keep(self.tools().ffmpeg(), id, &r);
        }
        Ok((r, false))
    }

    #[cfg(test)]
    pub(crate) fn set_status(&self, s: Option<Status>) {
        *self.status.write() = s;
    }

    /// Delay for the clients, if measurable: P0 is known and there is a recent anchor (at most
    /// 3 s old) of the current generation. `output_ms`: what the way to the ear adds.
    pub fn delay(&self, now_ms: i64, output_ms: i64, trim_ms: i64) -> Option<i64> {
        let st = self.status()?;
        let p0 = st.p0_ms?;
        let a = self.tap.anchor()?;
        if a.gen != st.generation || now_ms - a.wall_ms > 3000 {
            return None;
        }
        Some(delay_ms(&a, p0, output_ms, trim_ms))
    }

    /// Removes only files that belong in the HLS directory (never foreign ones).
    fn clean_dir(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                // Also `*.tmp` leftovers of `-hls_flags temp_file` (our own names).
                let ours = e
                    .file_name()
                    .to_str()
                    .is_some_and(|n| hls_file(n.strip_suffix(".tmp").unwrap_or(n)).is_some());
                if ours {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
}

/// One file of the HLS directory `dir` as an answer: only `live.m3u8`/`seg<n>.ts` (see
/// [`hls_file`]); otherwise 404 without file access. The playlist has its PDTs normalized to UTC.
/// Both are `no-store`, because segment names repeat after a pipeline restart.
pub async fn serve_hls(dir: &Path, name: &str) -> axum::response::Response {
    use axum::http::{header, HeaderValue, StatusCode};
    use axum::response::IntoResponse;
    let Some(kind) = hls_file(name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = dir.join(name);
    let body = match kind {
        HlsFile::Playlist => tokio::fs::read_to_string(&path)
            .await
            .map(|t| normalize_playlist(&t).into_bytes()),
        HlsFile::Segment => tokio::fs::read(&path).await,
    };
    match body {
        Ok(bytes) => {
            let mut r = axum::response::Response::new(axum::body::Body::from(bytes));
            let h = r.headers_mut();
            h.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(kind.content_type()),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// For the manual test of a whole station directory: the height of the stream at `url` and the
/// real ffmpeg arguments for it.
#[cfg(test)]
pub(crate) async fn direct_args(
    url: &str,
    dir: &Path,
) -> Result<(Option<u32>, Vec<String>), String> {
    let r = direct::resolve(Path::new("curl"), url, dir).await?;
    Ok((r.height, ffmpeg::pipeline_args(&r, dir, None)))
}

#[cfg(test)]
mod tests;
