//! Keeps a pipeline running for the wanted source: when it starts, when it is tried again and when
//! only silent attempts remain. What a single ffmpeg does is in `running.rs`.
//!
//! The attempts are limited per click:
//!
//! - Source activated or a click ([`Pipeline::user_click`], also on the source already active) =
//!   a fresh series of attempts.
//! - Failed resolution (for any reason, including the bot check): up to [`RESOLVE_RETRIES`]
//!   retries after 2, 4, 8, 16 s. A successful start resets the series.
//! - Abort, stall or dead stored URLs of a started pipeline: at most [`AUTO_RESOLVES_PER_CLICK`]
//!   automatic re-resolution (after `backoff_min`); after running for [`Timing::stable`] it is
//!   available again.
//! - Once the fast attempts are used up: the error state and one silent attempt per
//!   [`Timing::slow_retry`] (sooner while the owner says so, [`Pipeline::retry_within`]) until it
//!   works, the source changes or someone clicks.
//!
//! [`Timing::stable`]: super::Timing::stable
//! [`Timing::slow_retry`]: super::Timing::slow_retry

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::hls::parse_playlist;
use super::running::{After, PlayingOut, Running};
use super::ytdlp::Resolved;
use super::{Pipeline, Status, Want, PLAYLIST};

/// Silent interval for stations with their own stream: no YouTube involved, so no reason to
/// wait longer.
const DIRECT_SLOW_RETRY: Duration = Duration::from_secs(30);

/// Check interval while a pipeline is running but has no segment yet, so that the first segment
/// is not reported half a normal interval late (250 ms on average).
const STARTING_POLL: Duration = Duration::from_millis(100);

/// How often the owner is told that the picture runs.
const PICTURE_EVERY: Duration = Duration::from_secs(300);
/// The first time, this long after the pipeline start: playback has begun and the CPU is free.
const PICTURE_FIRST_AFTER: Duration = Duration::from_secs(10);

/// Automatic re-resolutions per click after a started pipeline fails. The planned refresh of
/// expiring URLs of a stable pipeline does not count (it happens at most every few hours).
const AUTO_RESOLVES_PER_CLICK: u32 = 1;

/// Retries after a failed resolution: five attempts in all.
pub(super) const RESOLVE_RETRIES: u32 = 4;

/// Wait before retry `n` (1-based) after a failed resolution.
pub(super) fn resolve_retry_delay(min: Duration, n: u32) -> Duration {
    min.saturating_mul(1 << n.saturating_sub(1).min(16))
}

/// Time (Unix ms) of the next attempt after `wait` (also for `0`: an attempt is planned and the
/// wall display keeps showing the loading indicator).
fn retry_at(wait: Duration) -> i64 {
    chrono::Utc::now().timestamp_millis() + wait.as_millis() as i64
}

impl Pipeline {
    /// The supervisor. Never returns (runs under `run_restarting` in main).
    pub async fn run(self: Arc<Self>, want: impl Fn() -> Option<Want>, on_ended: impl Fn(&str)) {
        let mut active: Option<Active> = None;
        let mut clicks_seen: u64 = 0;
        // A click for this id, applied as soon as it is active (source change and click arrive
        // in any order).
        let mut pending_click: Option<String> = None;
        loop {
            let wanted = want();
            {
                let c = self.click.lock();
                if c.0 != clicks_seen {
                    clicks_seen = c.0;
                    pending_click = Some(c.1.clone());
                }
            }
            if wanted.as_ref() != active.as_ref().map(|a| &a.want) {
                if let Some(mut old) = active.take() {
                    old.stop(&self);
                }
                active = wanted.map(Active::new);
                *self.status.write() = active.as_ref().map(|a| Status {
                    id: a.want.id.clone(),
                    ..Status::default()
                });
                if let Some(a) = &active {
                    tracing::info!(id = %a.want.id, "Live TV: source active");
                    self.alongside.selected(&a.want.id);
                }
            }
            if let Some(a) = active.as_mut() {
                self.alongside.round(&a.want);
                if pending_click.as_deref() == Some(a.want.id.as_str()) {
                    pending_click = None;
                    a.clicked(&self);
                }
                if a.running.is_some() {
                    if a.look_after(&self) {
                        // Like POST /livetv/stop: the source changes, after which want()
                        // returns None and the status is cleared.
                        on_ended(&a.want.id);
                    }
                } else if a.is_due(&self) && !a.start(&self, &want).await {
                    continue;
                }
            }
            // Check more often until the first segment (picture as early as possible).
            let running = active.as_ref().and_then(|a| a.running.as_ref());
            let starting = running.is_some_and(|r| !r.ready_seen && r.playing_out.is_none());
            self.rest(if starting {
                self.timing.poll.min(STARTING_POLL)
            } else {
                self.timing.poll
            })
            .await;
        }
    }

    /// Until the next check, or until someone wakes the supervisor.
    async fn rest(&self, poll: Duration) {
        tokio::select! {
            _ = tokio::time::sleep(poll) => {}
            _ = self.wake.notified() => {}
        }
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
            s.ready = ready;
            if ready {
                s.last_error = None;
                s.retry_at_ms = None;
            }
            if s.p0_ms.is_none() && info.media_sequence == 0 {
                s.p0_ms = info.first_pdt_ms;
            }
        });
        ready
    }

    /// Changes the status of the active source.
    fn update_status(&self, change: impl FnOnce(&mut Status)) {
        if let Some(s) = self.status.write().as_mut() {
            change(s);
        }
    }
}

/// When the next attempt follows.
enum Next {
    At(Instant),
    /// Silently, the slow interval after this failure. The interval may change while waiting.
    SlowAfter(Instant),
}

/// The selected source and how far its attempts are.
struct Active {
    want: Want,
    since: Instant,
    running: Option<Running>,
    /// Next attempt while nothing is running; `None` = none (the video is over).
    next_try: Option<Next>,
    /// Automatic re-resolutions left since activation or click.
    auto_left: u32,
    /// Failed resolutions in a row (since activation, click or success).
    resolve_fails: u32,
    /// Normal video: position played so far (s), for a restart.
    position: f64,
}

impl Active {
    fn new(want: Want) -> Self {
        let now = Instant::now();
        Self {
            want,
            since: now,
            running: None,
            next_try: Some(Next::At(now)),
            auto_left: AUTO_RESOLVES_PER_CLICK,
            resolve_fails: 0,
            position: 0.0,
        }
    }

    /// Is it time for the next attempt?
    fn is_due(&self, p: &Pipeline) -> bool {
        match self.next_try {
            None => false,
            Some(Next::At(t)) => Instant::now() >= t,
            Some(Next::SlowAfter(failed)) => failed.elapsed() >= self.slow_retry(p),
        }
    }

    fn stop(&mut self, p: &Pipeline) {
        if let Some(r) = self.running.take() {
            r.end(p);
        }
    }

    /// The user pressed play for this source.
    fn clicked(&mut self, p: &Pipeline) {
        self.auto_left = AUTO_RESOLVES_PER_CLICK;
        // Play at the end of a video: once more from the beginning.
        let running = self.running.as_ref();
        if running.is_some_and(|r| r.playing_out.is_some()) {
            self.stop(p);
            self.position = 0.0;
        }
        if self.running.is_none() {
            tracing::info!(id = %self.want.id, "Live TV: click, new series of attempts");
            self.resolve_fails = 0;
            self.next_try = Some(Next::At(Instant::now()));
            p.update_status(|s| {
                s.last_error = None;
                s.retry_at_ms = None;
                s.halted = false;
            });
        }
    }

    /// One look at the running pipeline. `true` = the video is over: nothing runs any more and
    /// nothing starts until a click or another source.
    fn look_after(&mut self, p: &Pipeline) -> bool {
        let Some(r) = self.running.as_mut() else {
            return false;
        };
        let over = if let Some(rest) = r.playing_out.as_mut() {
            rest.is_over(p)
        } else {
            match r.check(p) {
                None => {
                    self.runs_well(p);
                    false
                }
                Some((why, After::Ended)) => {
                    tracing::info!(id = %self.want.id, reason = %why, "Live TV: video ended");
                    if p.pcm_to_engine {
                        // First let the audio in the channel play out (the engine reports
                        // `mark_drained`); the video stays available until then.
                        r.playing_out = Some(PlayingOut::begin());
                    }
                    !p.pcm_to_engine
                }
                Some((why, after)) => {
                    self.restart(p, why, after == After::Refresh);
                    false
                }
            }
        };
        if over {
            self.stop(p);
            self.next_try = None;
        }
        over
    }

    fn runs_well(&mut self, p: &Pipeline) {
        let Some(r) = self.running.as_mut() else {
            return;
        };
        // Ran stably: a later abort may restart immediately again.
        if r.started.elapsed() >= p.timing.stable {
            self.auto_left = AUTO_RESOLVES_PER_CLICK;
        }
        if !p.observe_playlist() {
            return;
        }
        if r.started.elapsed() >= PICTURE_FIRST_AFTER
            && r.picture_at.is_none_or(|t| t.elapsed() >= PICTURE_EVERY)
        {
            r.picture_at = Some(Instant::now());
            p.alongside.picture(&self.want.id, &p.dir);
        }
        if !r.ready_seen {
            r.ready_seen = true;
            tracing::info!(
                id = %self.want.id,
                since_active_ms = self.since.elapsed().as_millis() as u64,
                since_spawn_ms = r.started.elapsed().as_millis() as u64,
                cached = r.from_cache,
                "Live TV: first segment ready"
            );
        }
    }

    /// Ends the running pipeline and plans the next one. `planned`: only because its URLs expire.
    fn restart(&mut self, p: &Pipeline, why: String, planned: bool) {
        let Some(r) = self.running.take() else {
            return;
        };
        if !r.is_live {
            self.position += r.played_secs(p);
        }
        // Never reuse failed URLs. If they came from the cache, resolve again without waiting (the
        // cache was the likely cause).
        let stale_cache = r.from_cache && !r.ready_seen;
        if !planned {
            p.cache.lock().invalidate(&self.want.id);
        }
        r.end(p);
        // A planned refresh (after a stable run) is always allowed, everything else only once per
        // click.
        let allowed = planned || self.auto_left > 0;
        if !planned && allowed {
            self.auto_left -= 1;
        }
        let wait = allowed.then_some(if planned || stale_cache {
            Duration::ZERO
        } else {
            p.timing.backoff_min
        });
        if let Some(wait) = wait {
            tracing::warn!(id = %self.want.id, reason = %why, retry_in_ms = wait.as_millis() as u64, "Live TV: restarting the pipeline");
        } else {
            tracing::warn!(id = %self.want.id, reason = %why, slow_retry_s = self.slow_retry(p).as_secs(), "Live TV: pipeline ended, only silent attempts from now on");
        }
        p.update_status(|s| {
            s.ready = false;
            s.p0_ms = None;
        });
        self.try_again(p, why, wait);
    }

    /// Resolves the source and starts ffmpeg. `false` = something else is wanted by now.
    async fn start(&mut self, p: &Pipeline, want: &impl Fn() -> Option<Want>) -> bool {
        let t0 = Instant::now();
        let still_wanted = || want().as_ref() == Some(&self.want);
        // Switched while the resolution is still running: abort immediately (yt-dlp ends with it),
        // the new station does not wait.
        let resolved = tokio::select! {
            r = p.resolve_cached(&self.want) => r,
            () = async {
                while still_wanted() {
                    p.rest(p.timing.poll).await;
                }
            } => return false,
        };
        let started = resolved.and_then(|(r, cached)| {
            let start = (!r.is_live).then_some(self.position);
            Running::start(p, &r, start, cached).map(|running| (r, running))
        });
        let resolve_ms = t0.elapsed().as_millis() as u64;
        // Switched at the last moment?
        if !still_wanted() {
            if let Ok((_, running)) = started {
                running.end(p);
            }
            return false;
        }
        match started {
            Ok((r, running)) => self.started(p, &r, running, resolve_ms),
            Err(e) => self.start_failed(p, e, resolve_ms),
        }
        true
    }

    fn started(&mut self, p: &Pipeline, r: &Resolved, running: Running, resolve_ms: u64) {
        let cached = running.from_cache;
        tracing::info!(id = %self.want.id, height = ?r.height, video = %r.video_format, audio = %r.audio_format, cached, resolve_ms, "Live TV: pipeline started");
        self.resolve_fails = 0;
        self.running = Some(running);
        let generation = p.tap.generation();
        p.update_status(|s| {
            s.generation = generation;
            s.height = r.height;
            s.video_format = r.video_format.clone();
            s.audio_format = r.audio_format.clone();
            s.is_live = r.is_live;
            s.ready = false;
            s.p0_ms = None;
            s.retry_at_ms = None;
            // The new attempt is loading, which is not an error: otherwise the prayer times would
            // flash up on the wall display.
            if !s.halted {
                s.last_error = None;
            }
            s.halted = false;
            s.cached = cached || r.direct;
        });
    }

    fn start_failed(&mut self, p: &Pipeline, error: String, resolve_ms: u64) {
        self.resolve_fails += 1;
        let wait = (self.resolve_fails <= RESOLVE_RETRIES)
            .then(|| resolve_retry_delay(p.timing.backoff_min, self.resolve_fails));
        tracing::warn!(id = %self.want.id, error = %error, resolve_ms, retry_in_ms = ?wait.map(|w| w.as_millis() as u64), "Live TV: start failed");
        if wait.is_none() {
            tracing::warn!(id = %self.want.id, slow_retry_s = self.slow_retry(p).as_secs(), "Live TV: fast attempts used up, only silent attempts from now on");
        }
        self.try_again(p, error, wait);
    }

    /// Plans the next attempt: after `wait`, or with `None` silently at the slow interval.
    fn try_again(&mut self, p: &Pipeline, error: String, wait: Option<Duration>) {
        let now = Instant::now();
        self.next_try = Some(wait.map_or(Next::SlowAfter(now), |w| Next::At(now + w)));
        p.update_status(|s| {
            s.restarts += 1;
            s.last_error = Some(error);
            s.retry_at_ms = wait.map(retry_at);
            s.halted = wait.is_none();
        });
    }

    fn slow_retry(&self, p: &Pipeline) -> Duration {
        if self.want.direct {
            p.slow_retry().min(DIRECT_SLOW_RETRY)
        } else {
            p.slow_retry()
        }
    }
}
