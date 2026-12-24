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
//! All decisions are in pure functions (testable without ffmpeg); the supervisor
//! [`Pipeline::run`] only does the process I/O around them.

mod cache;
mod direct;
mod ffmpeg;
mod hls;
mod sync;
#[cfg(test)]
mod testdata;
mod ytdlp;

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};

use crate::tools::Tools;

use self::cache::ResolveCache;
use self::ffmpeg::{pipeline_args, Alignment, StartSeq};
use self::hls::parse_playlist;
use self::sync::delay_ms;
use self::ytdlp::{refresh_deadline, resolve, Resolved};
use super::feed::{pump_pcm, Feed, PcmSink};
use super::SAMPLE_RATE;

pub use self::hls::{hls_file, normalize_playlist, HlsFile};
pub use self::ytdlp::fetch_meta;

/// Name of the playlist in the HLS directory.
pub const PLAYLIST: &str = "live.m3u8";

/// What the owner of a pipeline does alongside it, such as keeping a preview picture. Called
/// from the supervisor's loop: every call returns at once.
pub trait Alongside: Send + Sync + 'static {
    /// The source `id` was selected.
    fn selected(&self, _id: &str) {}
    /// Every round of the supervisor while `want` is selected.
    fn round(&self, _want: &Want) {}
    /// The picture of `id` has been running for a while, and again every [`PICTURE_EVERY`]: its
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
    /// stays selected, PiDash does not give up.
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

/// Silent interval for stations with their own stream: no YouTube involved, so no reason to
/// wait longer.
const DIRECT_SLOW_RETRY: Duration = Duration::from_secs(30);

/// Check interval while a pipeline is running but has no segment yet, so that the first segment
/// is not reported half a normal interval late (250 ms on average).
const STARTING_POLL: Duration = Duration::from_millis(100);

/// Requested source (from the active ambient source + DB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    pub id: String,
    pub url: String,
    /// `url` is the station's own stream ([`direct`]).
    pub direct: bool,
}

/// Public state of the running (or restarting) pipeline.
#[derive(Debug, Clone, PartialEq)]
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
    /// Fast attempts used up ([`RESOLVE_RETRIES`] retries, or the one re-resolution): the UI
    /// shows the error. In the background only the silent interval [`Timing::slow_retry`]
    /// continues; a click immediately starts a new series.
    pub halted: bool,
    /// The running pipeline started with stored URLs (fast start).
    pub cached: bool,
}

/// Child process that is killed AND reaped on drop (no zombie).
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What happens after a pipeline ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    /// Abort or error: resolve again after `backoff_min`.
    Retry,
    /// Planned (URLs are expiring): resolve again immediately.
    Refresh,
    /// A normal video finished cleanly: stop (idle), do not resolve again.
    Ended,
}

/// If ffmpeg exits with 0 on a normal video (not a live stream), the video is over; any other
/// exit is an abort (a live stream never ends "regularly", it is resolved again).
fn after_exit(success: bool, is_live: bool) -> After {
    if success && !is_live {
        After::Ended
    } else {
        After::Retry
    }
}

/// A running pipeline.
struct Running {
    /// The source is a live stream (determines what a clean end means).
    is_live: bool,
    child: ChildGuard,
    frames: Arc<AtomicU64>,
    last_frames: u64,
    last_progress: Instant,
    /// Last change of the playlist: (timestamp of the file, seen at).
    playlist: (Option<std::time::SystemTime>, Instant),
    started: Instant,
    /// The URLs came from the cache (not fresh from yt-dlp).
    from_cache: bool,
    /// The first segment has been reported (log "first segment").
    ready_seen: bool,
    /// When the owner was last told that the picture runs.
    picture_at: Option<Instant>,
    start_seq: Arc<Mutex<StartSeq>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    deadline: Option<i64>,
}

/// How often the owner is told that the picture runs.
const PICTURE_EVERY: Duration = Duration::from_secs(300);
/// The first time, this long after the pipeline start: playback has begun and the CPU is free.
const PICTURE_FIRST_AFTER: Duration = Duration::from_secs(10);

/// Automatic re-resolutions per click after a started pipeline fails (abort, stall, dead stored
/// URLs). Once it has run for [`Timing::stable`], the re-resolution is available again;
/// otherwise the silent interval [`Timing::slow_retry`] follows. The planned refresh of
/// expiring URLs of a stable pipeline does not count (it happens at most every few hours).
const AUTO_RESOLVES_PER_CLICK: u32 = 1;

/// Retries after a failed resolution (for any reason, including the bot check): after 2, 4, 8,
/// 16 s. Five attempts, then the error state and the silent interval [`Timing::slow_retry`].
pub const RESOLVE_RETRIES: u32 = 4;

/// Wait before retry `n` (1-based) after a failed resolution.
fn resolve_retry_delay(min: Duration, n: u32) -> Duration {
    min.saturating_mul(1 << n.saturating_sub(1).min(16))
}

/// One pipeline: configuration + state; [`Pipeline::run`] is the supervisor.
pub struct Pipeline {
    tools: RwLock<Tools>,
    dir: PathBuf,
    tap: Arc<Feed>,
    /// PCM goes to the engine (audio build) instead of being discarded.
    pcm_to_engine: bool,
    timing: Timing,
    status: RwLock<Option<Status>>,
    /// yt-dlp results per id (see [`ResolveCache`]).
    cache: Mutex<ResolveCache>,
    /// Last click on play: (counter, id). Each click allows a fresh series of attempts (also
    /// for the source that is already active).
    click: Mutex<(u64, String)>,
    alongside: Arc<dyn Alongside>,
    /// Wakes the supervisor immediately (play/stop) instead of on the next tick.
    wake: tokio::sync::Notify,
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
            status: RwLock::new(None),
            cache: Mutex::new(ResolveCache::default()),
            click: Mutex::new((0, String::new())),
            dir,
            alongside: Arc::new(()),
            wake: tokio::sync::Notify::new(),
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
        let now = chrono::Utc::now().timestamp();
        if let Some(r) = self.cache.lock().get(id, now) {
            return Ok((r, true));
        }
        let r = resolve(&self.tools(), url).await?;
        self.remember(id, r.clone());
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

    fn spawn(
        &self,
        r: &Resolved,
        start_secs: Option<f64>,
        from_cache: bool,
    ) -> Result<Running, String> {
        use std::process::{Command, Stdio};
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        self.clean_dir();
        let mut child = Command::new(self.tools().ffmpeg())
            .args(pipeline_args(r, &self.dir, start_secs))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg does not start: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child = ChildGuard(child);
        let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
            return Err("ffmpeg has no stdout/stderr".into());
        };
        let frames = Arc::new(AtomicU64::new(0));
        let sink = if self.pcm_to_engine {
            PcmSink::Engine(self.tap.install(r.is_live).1)
        } else {
            self.tap.clear();
            PcmSink::Discard
        };
        {
            let frames = frames.clone();
            std::thread::Builder::new()
                .name("livetv-pcm".into())
                .spawn(move || pump_pcm(stdout, sink, &frames))
                .map_err(|e| e.to_string())?;
        }
        let start_seq = Arc::new(Mutex::new(StartSeq::default()));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        {
            let (seq, tail) = (start_seq.clone(), stderr_tail.clone());
            let (vf, af) = (r.video_format.clone(), r.audio_format.clone());
            std::thread::Builder::new()
                .name("livetv-log".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        seq.lock().feed(&line, &vf, &af);
                        if !line.contains("Opening '") {
                            let mut t = tail.lock();
                            if t.len() >= 8 {
                                t.pop_front();
                            }
                            t.push_back(line);
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(Running {
            child,
            frames,
            last_frames: 0,
            last_progress: Instant::now(),
            playlist: (None, Instant::now()),
            started: Instant::now(),
            from_cache,
            ready_seen: false,
            picture_at: None,
            start_seq,
            stderr_tail,
            deadline: refresh_deadline(r, self.timing.refresh_margin_secs),
            is_live: r.is_live,
        })
    }

    fn update_status(&self, f: impl FnOnce(&mut Option<Status>)) {
        f(&mut self.status.write());
    }

    /// Ends the pipeline and cleans up (kill + reap on drop, empty the directory).
    fn stop(&self, run: &mut Option<Running>) {
        if run.take().is_some() {
            self.tap.clear();
            self.clean_dir();
        }
    }

    /// Checks a running pipeline: `Some(reason)` = end it.
    fn check(&self, r: &mut Running) -> Option<(String, After)> {
        if let Ok(Some(st)) = r.child.0.try_wait() {
            let tail = r
                .stderr_tail
                .lock()
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(" | ");
            let after = after_exit(st.success(), r.is_live);
            return Some((format!("ffmpeg exited ({st}): {tail}"), after));
        }
        let f = r.frames.load(Ordering::Relaxed);
        let written = std::fs::metadata(self.dir.join(PLAYLIST))
            .and_then(|m| m.modified())
            .ok();
        if written != r.playlist.0 {
            r.playlist = (written, Instant::now());
        }
        if self.tap.held() {
            // The engine is holding the audio on purpose (normal video during pause or adhan):
            // ffmpeg is blocked on the full channel, which is not a stall.
            r.last_progress = Instant::now();
            r.playlist.1 = r.last_progress;
        } else if f != r.last_frames {
            r.last_frames = f;
            r.last_progress = Instant::now();
        } else if r.last_progress.elapsed() >= self.timing.stall {
            return Some(("no audio from ffmpeg (stall)".into(), After::Retry));
        }
        if r.ready_seen && r.playlist.1.elapsed() >= self.timing.picture_stall {
            return Some(("no picture from ffmpeg (stall)".into(), After::Retry));
        }
        if let Alignment::Misaligned { video, audio } = r.start_seq.lock().verdict() {
            return Some((
                format!("video/audio start at segment {video}/{audio}"),
                After::Retry,
            ));
        }
        if r.deadline
            .is_some_and(|d| chrono::Utc::now().timestamp() >= d)
        {
            // Planned: the URLs expire soon -> resolve again without a backoff penalty. If
            // yt-dlp returns URLs that have almost expired, this would become a restart loop,
            // so pipelines that ran only briefly count as failed.
            let after = if r.started.elapsed() < self.timing.backoff_max {
                After::Retry
            } else {
                After::Refresh
            };
            return Some(("URLs are expiring, resolving again".into(), after));
        }
        None
    }

    /// Seconds played by this pipeline: with the engine the frame at the mixer (anchor),
    /// without it the frames read.
    fn played_secs(&self, r: &Running) -> f64 {
        let frames = if self.pcm_to_engine {
            self.tap.anchor().map_or(0, |a| a.head_frames)
        } else {
            r.frames.load(Ordering::Relaxed)
        };
        frames as f64 / SAMPLE_RATE as f64
    }

    /// Reads the playlist: is it ready? Remembers P0 (PDT of segment 0). `true` if the playlist
    /// has at least one segment.
    fn observe_playlist(&self) -> bool {
        let Ok(text) = std::fs::read_to_string(self.dir.join(PLAYLIST)) else {
            return false;
        };
        let info = parse_playlist(&text);
        let ready = info.segments > 0;
        self.update_status(|s| {
            if let Some(s) = s.as_mut() {
                s.ready = ready;
                if ready {
                    s.last_error = None;
                    s.retry_at_ms = None;
                }
                if s.p0_ms.is_none() && info.media_sequence == 0 {
                    s.p0_ms = info.first_pdt_ms;
                }
            }
        });
        ready
    }

    /// Supervisor: keeps a pipeline running for the source from `want()`, with limits per
    /// click:
    ///
    /// - Source activated or a click ([`Pipeline::user_click`], also on the source already
    ///   active) = a fresh series of attempts.
    /// - Failed resolution (for any reason, including the bot check): up to [`RESOLVE_RETRIES`]
    ///   retries after 2, 4, 8, 16 s. A successful start resets the series.
    /// - Abort, stall or dead stored URLs of a started pipeline: at most
    ///   [`AUTO_RESOLVES_PER_CLICK`] automatic re-resolution (after `backoff_min`); after running
    ///   for [`Timing::stable`] it is available again.
    /// - Once the fast attempts are used up: the error state and one silent attempt per
    ///   [`Timing::slow_retry`] until it works, the source changes or someone clicks.
    ///
    /// Never returns (runs under `run_restarting` in main).
    pub async fn run(self: Arc<Self>, want: impl Fn() -> Option<Want>, on_ended: impl Fn(&str)) {
        let mut active: Option<Want> = None;
        let mut run: Option<Running> = None;
        // Next attempt; `None` = none (no source, or the video is over).
        let mut next_try: Option<Instant> = None;
        // Automatic re-resolutions left since activation or click.
        let mut auto_left = AUTO_RESOLVES_PER_CLICK;
        // Failed resolutions in a row (since activation, click or success).
        let mut resolve_fails: u32 = 0;
        let mut clicks_seen: u64 = 0;
        // A click for this id, applied as soon as it is active (source change and click arrive
        // in any order).
        let mut pending_click: Option<String> = None;
        // End of a video: (waited, last tick) until the engine has played everything.
        let mut finishing: Option<(Duration, Instant)> = None;
        // Normal video: position played so far (s), for a restart.
        let mut vod_pos: f64 = 0.0;
        // Reference point "source active" for the "first segment" log line.
        let mut activated = Instant::now();
        loop {
            let w = want();
            {
                let c = self.click.lock();
                if c.0 != clicks_seen {
                    clicks_seen = c.0;
                    pending_click = Some(c.1.clone());
                }
            }
            if w != active {
                finishing = None;
                vod_pos = 0.0;
                self.stop(&mut run);
                active = w;
                auto_left = AUTO_RESOLVES_PER_CLICK;
                resolve_fails = 0;
                next_try = active.is_some().then(Instant::now);
                activated = Instant::now();
                self.update_status(|s| {
                    *s = active.as_ref().map(|a| Status {
                        id: a.id.clone(),
                        generation: 0,
                        height: None,
                        video_format: String::new(),
                        audio_format: String::new(),
                        is_live: false,
                        ready: false,
                        p0_ms: None,
                        restarts: 0,
                        last_error: None,
                        retry_at_ms: None,
                        halted: false,
                        cached: false,
                    });
                });
                if let Some(a) = &active {
                    tracing::info!(id = %a.id, "Live TV: source active");
                    self.alongside.selected(&a.id);
                }
            }
            if let Some(a) = active.clone() {
                self.alongside.round(&a);
                let slow_retry = if a.direct {
                    self.timing.slow_retry.min(DIRECT_SLOW_RETRY)
                } else {
                    self.timing.slow_retry
                };
                if pending_click.as_deref() == Some(a.id.as_str()) {
                    pending_click = None;
                    auto_left = AUTO_RESOLVES_PER_CLICK;
                    // Play at the end of a video: once more from the beginning.
                    if finishing.take().is_some() {
                        self.stop(&mut run);
                        vod_pos = 0.0;
                    }
                    if run.is_none() {
                        tracing::info!(id = %a.id, "Live TV: click, new series of attempts");
                        resolve_fails = 0;
                        next_try = Some(Instant::now());
                        self.update_status(|s| {
                            if let Some(s) = s.as_mut() {
                                s.last_error = None;
                                s.retry_at_ms = None;
                                s.halted = false;
                            }
                        });
                    }
                }
                if let Some((waited, last)) = finishing.as_mut() {
                    // Held time (pause/adhan) does not count towards the limit.
                    if !self.tap.held() {
                        *waited += last.elapsed();
                    }
                    *last = Instant::now();
                    if self.tap.drained() || *waited >= self.timing.finish_timeout {
                        finishing = None;
                        self.stop(&mut run);
                        // Like POST /livetv/stop: the source changes, after which want()
                        // returns None and the status is cleared. Do not restart until then.
                        next_try = None;
                        on_ended(&a.id);
                    }
                } else if let Some(r) = run.as_mut() {
                    match self.check(r) {
                        Some((why, After::Ended)) => {
                            tracing::info!(id = %a.id, reason = %why, "Live TV: video ended");
                            if self.pcm_to_engine {
                                // First let the audio in the channel play out (the engine
                                // reports `mark_drained`); the video stays available until
                                // then.
                                finishing = Some((Duration::ZERO, Instant::now()));
                            } else {
                                self.stop(&mut run);
                                next_try = None;
                                on_ended(&a.id);
                            }
                        }
                        Some((why, after)) => {
                            if !r.is_live {
                                vod_pos += self.played_secs(r);
                            }
                            // Never reuse failed URLs. If they came from the cache, resolve
                            // again without waiting (the cache was the likely cause).
                            let stale_cache = r.from_cache && !r.ready_seen;
                            if after == After::Retry {
                                self.cache.lock().invalidate(&a.id);
                            }
                            self.stop(&mut run);
                            // A planned refresh (after a stable run) is always allowed,
                            // everything else only once per click.
                            let planned = after == After::Refresh;
                            let allowed = planned || auto_left > 0;
                            if !planned && allowed {
                                auto_left -= 1;
                            }
                            let wait = if after == After::Retry && !stale_cache {
                                self.timing.backoff_min
                            } else {
                                Duration::ZERO
                            };
                            if allowed {
                                tracing::warn!(id = %a.id, reason = %why, retry_in_ms = wait.as_millis() as u64, "Live TV: restarting the pipeline");
                                next_try = Some(Instant::now() + wait);
                            } else {
                                tracing::warn!(id = %a.id, reason = %why, slow_retry_s = slow_retry.as_secs(), "Live TV: pipeline ended, only silent attempts from now on");
                                next_try = Some(Instant::now() + slow_retry);
                            }
                            self.update_status(|s| {
                                if let Some(s) = s.as_mut() {
                                    s.restarts += 1;
                                    s.ready = false;
                                    s.p0_ms = None;
                                    s.last_error = Some(why);
                                    s.retry_at_ms = allowed.then(|| retry_at(wait));
                                    s.halted = !allowed;
                                }
                            });
                        }
                        None => {
                            // Ran stably: a later abort may restart immediately again.
                            if r.started.elapsed() >= self.timing.stable {
                                auto_left = AUTO_RESOLVES_PER_CLICK;
                            }
                            let ready = self.observe_playlist();
                            if ready
                                && r.started.elapsed() >= PICTURE_FIRST_AFTER
                                && r.picture_at.is_none_or(|t| t.elapsed() >= PICTURE_EVERY)
                            {
                                r.picture_at = Some(Instant::now());
                                self.alongside.picture(&a.id, &self.dir);
                            }
                            if ready && !r.ready_seen {
                                r.ready_seen = true;
                                tracing::info!(
                                    id = %a.id,
                                    since_active_ms = activated.elapsed().as_millis() as u64,
                                    since_spawn_ms = r.started.elapsed().as_millis() as u64,
                                    cached = r.from_cache,
                                    "Live TV: first segment ready"
                                );
                            }
                        }
                    }
                } else if next_try.is_some_and(|t| Instant::now() >= t) {
                    let t0 = Instant::now();
                    // Switched while the resolution is still running: abort immediately (yt-dlp
                    // ends with it), the new station does not wait.
                    let resolved = tokio::select! {
                        r = self.resolve_cached(&a) => r,
                        () = async {
                            while want() == active {
                                tokio::select! {
                                    _ = tokio::time::sleep(self.timing.poll) => {}
                                    _ = self.wake.notified() => {}
                                }
                            }
                        } => continue,
                    };
                    let started = match resolved {
                        Ok((r, cached)) => {
                            let start = (!r.is_live).then_some(vod_pos);
                            self.spawn(&r, start, cached).map(|run| (r, run))
                        }
                        Err(e) => Err(e),
                    };
                    let resolve_ms = t0.elapsed().as_millis() as u64;
                    // Switched at the last moment? Then discard and clean up (kill + reap,
                    // audio generation, HLS leftovers).
                    if want() != active {
                        let mut discarded = started.ok().map(|(_, r)| r);
                        self.stop(&mut discarded);
                        continue;
                    }
                    match started {
                        Ok((r, new_run)) => {
                            tracing::info!(id = %a.id, height = ?r.height, video = %r.video_format, audio = %r.audio_format, cached = new_run.from_cache, resolve_ms, "Live TV: pipeline started");
                            resolve_fails = 0;
                            let gen = self.tap.generation();
                            self.update_status(|s| {
                                if let Some(s) = s.as_mut() {
                                    s.generation = gen;
                                    s.height = r.height;
                                    s.video_format = r.video_format.clone();
                                    s.audio_format = r.audio_format.clone();
                                    s.is_live = r.is_live;
                                    s.ready = false;
                                    s.p0_ms = None;
                                    s.retry_at_ms = None;
                                    // The new attempt is loading, which is not an error:
                                    // otherwise the prayer times would flash up on the wall
                                    // display.
                                    if !s.halted {
                                        s.last_error = None;
                                    }
                                    s.halted = false;
                                    s.cached = new_run.from_cache || r.direct;
                                }
                            });
                            run = Some(new_run);
                        }
                        Err(e) => {
                            // For any reason (including the bot check): retry a limited number
                            // of times (2, 4, 8, 16 s), then continue silently at the slow
                            // interval.
                            resolve_fails += 1;
                            let wait = (resolve_fails <= RESOLVE_RETRIES).then(|| {
                                resolve_retry_delay(self.timing.backoff_min, resolve_fails)
                            });
                            tracing::warn!(id = %a.id, error = %e, resolve_ms, retry_in_ms = ?wait.map(|w| w.as_millis() as u64), "Live TV: start failed");
                            if wait.is_none() {
                                tracing::warn!(id = %a.id, slow_retry_s = slow_retry.as_secs(), "Live TV: fast attempts used up, only silent attempts from now on");
                            }
                            next_try = Some(Instant::now() + wait.unwrap_or(slow_retry));
                            self.update_status(|s| {
                                if let Some(s) = s.as_mut() {
                                    s.restarts += 1;
                                    s.last_error = Some(e);
                                    s.retry_at_ms = wait.map(retry_at);
                                    s.halted = wait.is_none();
                                }
                            });
                        }
                    }
                }
            }
            // Check more often until the first segment (picture as early as possible).
            let starting = run.as_ref().is_some_and(|r| !r.ready_seen) && finishing.is_none();
            let poll = if starting {
                self.timing.poll.min(STARTING_POLL)
            } else {
                self.timing.poll
            };
            tokio::select! {
                _ = tokio::time::sleep(poll) => {}
                _ = self.wake.notified() => {}
            }
        }
    }
}

/// Time (Unix ms) of the next attempt after `wait` (also for `0`: an attempt is planned and the
/// wall display keeps showing the loading indicator).
fn retry_at(wait: Duration) -> i64 {
    chrono::Utc::now().timestamp_millis() + wait.as_millis() as i64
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
    Ok((r.height, pipeline_args(&r, dir, None)))
}

#[cfg(test)]
mod tests;
