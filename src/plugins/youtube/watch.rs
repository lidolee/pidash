//! A video from YouTube on every wall display, in YouTube's own embedded player.
//!
//! Every wall display plays the video itself, picture and sound, straight from YouTube
//! (`web/pages/dashboard/youtube.js`). PiDash fetches nothing: no yt-dlp, no account, no
//! cookies. It keeps ONE shared state of video, pause and position that all displays follow, and
//! it closes the player before an announcement, as Sunrise TV does.
//!
//! Position = seconds in the video, valid at server time `at`; while the video runs it advances
//! with time. A video starts [`START_MS`] in the future, so that every display has loaded it by
//! then.
//!
//! The state does not survive a restart of the service: a device must not start a video on its
//! own.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::bus::LiveEvent;
use crate::db::YtId;
use crate::error::AppError;
use crate::{announce, AppState};

pub(super) mod api;

/// The player closes this many seconds before an announcement.
const MARGIN: i64 = 60;
/// Grace period after opening: the paused engine reports its pause with a delay.
const SETTLE: Duration = Duration::from_secs(5);
/// A wall display polls once per second; it counts as present for this long.
const SCREEN_TTL: Duration = Duration::from_secs(5);
/// How long it must be quiet after an announcement before the video resumes: there are 5 s
/// between adhan and salawat.
const QUIET: Duration = Duration::from_secs(12);
/// After this, nobody wants to continue watching.
const RESUME_MAX: Duration = Duration::from_secs(3600);
/// Time the wall displays get to load a video before it starts.
const START_MS: i64 = 3_000;
/// A video whose length is known closes this long after its end, even if no display says so.
const END_GRACE: f64 = 10.0;
/// The picture to a sound is put right once it is further away from the sound than this.
const KEEP_S: f64 = 0.7;
const MAX_SCREENS: usize = 16;
const MAX_ID: usize = 64;
const MAX_TITLE: usize = 300;
/// Longest video: a day.
const MAX_SECONDS: f64 = 86_400.0;

/// What all wall displays follow.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(super) struct Shared {
    /// Counts commands; a wall display recognizes a new one by it.
    rev: u64,
    /// The video, `null` while nothing is chosen.
    id: Option<String>,
    title: String,
    paused: bool,
    pos: f64,
    at: i64,
    /// Length in seconds, if the search knew it.
    duration: Option<f64>,
    /// The error code of YouTube's player if a display could not play the video.
    error: Option<u16>,
    /// The displays show the picture only: the sound comes from the speakers of PiDash
    /// (`tab.rs`).
    silent: bool,
}

impl Shared {
    /// Where the video is at `now`.
    fn pos_at(&self, now: i64) -> f64 {
        let run = if self.paused {
            0
        } else {
            (now - self.at).max(0)
        };
        self.pos + run as f64 / 1000.0
    }

    fn over(&self, now: i64) -> bool {
        self.duration
            .is_some_and(|d| self.pos_at(now) > d + END_GRACE)
    }
}

/// Interrupted by an announcement; resumes afterwards.
struct Resume {
    shared: Shared,
    since: Instant,
    /// Since when no announcement has been playing.
    quiet: Option<Instant>,
}

#[derive(Default)]
struct Inner {
    /// Id of this opening; `None` = closed.
    open: Option<i64>,
    since: Option<Instant>,
    shared: Shared,
    screens: HashMap<String, Instant>,
    resume: Option<Resume>,
    /// The video that a display could not show as the picture to a sound: not tried again.
    refused: Option<String>,
}

#[derive(Default)]
pub(super) struct Watch {
    inner: Mutex<Inner>,
}

/// The core and the state of this part of the plugin.
#[derive(Clone)]
pub(super) struct Ctx {
    core: Arc<AppState>,
    watch: Arc<Watch>,
}

impl Ctx {
    pub(super) fn watch(&self) -> &Watch {
        &self.watch
    }
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

/// What a page or a wall display reads.
#[derive(Serialize)]
pub(super) struct View {
    open: Option<i64>,
    /// Wall displays currently playing along.
    screens: usize,
    now: i64,
    #[serde(flatten)]
    shared: Shared,
}

/// A video to play.
#[derive(Deserialize)]
pub(super) struct Play {
    id: String,
    #[serde(default)]
    title: String,
    duration: Option<f64>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(super) enum Control {
    Pause,
    Resume,
    Seek { pos: f64 },
}

/// What a wall display reports about the state `rev`.
#[derive(Deserialize)]
pub(super) struct Report {
    rev: u64,
    #[serde(default)]
    ended: bool,
    error: Option<u16>,
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

impl Watch {
    pub(super) fn with(self: &Arc<Self>, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            watch: self.clone(),
        }
    }

    pub(super) fn opened(&self) -> Option<i64> {
        self.inner.lock().open
    }

    /// Id of the opening, `null` = closed.
    pub(super) fn event(&self) -> (&'static str, String) {
        let id = self.opened().map_or("null".into(), |id| id.to_string());
        ("youtube", id)
    }

    /// `screen`: the wall display asking (`None` = just looking).
    fn view(&self, screen: Option<&str>, now: i64) -> View {
        let mut g = self.inner.lock();
        g.screens.retain(|_, seen| seen.elapsed() < SCREEN_TTL);
        if let Some(s) = screen.filter(|s| !s.is_empty() && s.len() <= MAX_ID) {
            if g.open.is_some() && (g.screens.len() < MAX_SCREENS || g.screens.contains_key(s)) {
                g.screens.insert(s.to_string(), Instant::now());
            }
        }
        View {
            open: g.open,
            screens: g.screens.len(),
            now,
            shared: g.shared.clone(),
        }
    }

    /// `true` if it opened or closed. Closing forgets the video.
    fn set(&self, open: Option<i64>) -> bool {
        let mut g = self.inner.lock();
        if g.open.is_some() == open.is_some() {
            return false;
        }
        g.open = open;
        g.since = open.map(|_| Instant::now());
        g.screens.clear();
        g.shared = Shared {
            rev: g.shared.rev + 1,
            ..Shared::default()
        };
        true
    }

    /// A new state for everyone; the wall displays follow on their next poll.
    fn command(&self, next: Shared) {
        let mut g = self.inner.lock();
        g.shared = Shared {
            rev: g.shared.rev + 1,
            ..next
        };
    }

    fn control(&self, c: Control, now: i64) -> Result<(), AppError> {
        let mut g = self.inner.lock();
        if g.open.is_none() || g.shared.id.is_none() {
            return Err(AppError::Conflict("No video is playing".into()));
        }
        let old = g.shared.clone();
        let (paused, pos) = match c {
            Control::Pause => (true, old.pos_at(now)),
            Control::Resume => (false, old.pos_at(now)),
            Control::Seek { pos } if pos.is_finite() && (0.0..=MAX_SECONDS).contains(&pos) => {
                (old.paused, pos)
            }
            Control::Seek { .. } => {
                return Err(AppError::BadRequest("Not a position in a video".into()))
            }
        };
        g.shared = Shared {
            rev: old.rev + 1,
            paused,
            pos,
            at: now,
            error: None,
            ..old
        };
        Ok(())
    }

    /// `true`: the video is over and the player should close. Counts only for the state `rev`.
    fn report(&self, r: Report) -> bool {
        let mut g = self.inner.lock();
        if g.open.is_none() || g.shared.rev != r.rev {
            return false;
        }
        if let Some(code) = r.error {
            g.shared.error = Some(code);
        }
        if g.shared.silent {
            // The sound goes on without the picture, and it says itself when it is over.
            g.refused = g.shared.id.clone().filter(|_| r.error.is_some());
            return r.error.is_some();
        }
        r.ended
    }

    /// What is playing now, to resume after the announcement. Paused stays closed.
    fn interrupted(&self, now: i64) -> Option<Resume> {
        let s = self.inner.lock().shared.clone();
        // The picture to a sound returns with its sound (`tab.rs`).
        if s.id.is_none() || s.paused || s.error.is_some() || s.silent {
            return None;
        }
        Some(Resume {
            shared: Shared {
                pos: s.pos_at(now),
                ..s
            },
            since: Instant::now(),
            quiet: None,
        })
    }

    /// The video whose picture accompanies a sound of PiDash, if that is what is open.
    pub(super) fn accompanies(&self) -> Option<String> {
        let g = self.inner.lock();
        g.shared
            .id
            .clone()
            .filter(|_| g.open.is_some() && g.shared.silent)
    }

    /// Keeps the picture at `pos` if it has moved away from it or the pause changed.
    pub(super) fn keep(&self, id: &str, pos: f64, paused: bool, now: i64) {
        let mut g = self.inner.lock();
        let s = g.shared.clone();
        if g.open.is_none() || !s.silent || s.id.as_deref() != Some(id) {
            return;
        }
        let pos = pos.clamp(0.0, MAX_SECONDS);
        if s.paused == paused && (s.pos_at(now) - pos).abs() <= KEEP_S {
            return;
        }
        g.shared = Shared {
            rev: s.rev + 1,
            pos,
            paused,
            at: now,
            ..s
        };
    }

    fn settled(&self) -> bool {
        self.inner
            .lock()
            .since
            .is_some_and(|t| t.elapsed() >= SETTLE)
    }
}

/// Is an announcement playing or about to begin?
fn announcing(state: &Ctx) -> bool {
    announce::due(state, MARGIN)
}

fn publish(state: &Ctx) {
    let (event, data) = state.watch.event();
    state.infra.live.publish(LiveEvent::Plugin(event, data));
}

/// Opens the player on all wall displays and pauses what PiDash or another plugin plays.
fn open(state: &Ctx) -> Result<(), AppError> {
    if announcing(state) {
        return Err(AppError::Conflict(
            "The call to prayer is about to start. Please try again afterwards.".into(),
        ));
    }
    state.plugins.stop_showing(&state.core, "youtube");
    if !crate::playback::stop_feed(state, None)? {
        state.audio.ambient_pause(true);
    }
    state.watch.inner.lock().resume = None;
    if state.watch.set(Some(now_ms())) {
        publish(state);
    }
    Ok(())
}

/// Shows the picture of `id` on all wall displays, silent, to the sound that PiDash plays
/// itself: nothing is paused. `false`: not now (an announcement) or not this video (a display
/// could not show it).
pub(super) fn accompany(state: &Ctx, id: &str, title: &str, pos: f64, paused: bool) -> bool {
    if announcing(state) || state.watch.inner.lock().refused.as_deref() == Some(id) {
        return false;
    }
    state.plugins.stop_showing(&state.core, "youtube");
    {
        let mut g = state.watch.inner.lock();
        g.resume = None;
        g.refused = None;
    }
    if state.watch.set(Some(now_ms())) {
        publish(state);
    }
    state.watch.command(Shared {
        id: Some(id.into()),
        title: title.chars().take(MAX_TITLE).collect(),
        pos: pos.clamp(0.0, MAX_SECONDS),
        paused,
        at: now_ms() + START_MS,
        silent: true,
        ..Shared::default()
    });
    true
}

pub(super) fn close(state: &Ctx) {
    state.watch.inner.lock().resume = None;
    if state.watch.set(None) {
        publish(state);
    }
}

/// Plays a video from its start on all wall displays.
fn play(state: &Ctx, p: Play) -> Result<(), AppError> {
    let id = YtId::parse(&p.id).map_err(|_| AppError::BadRequest("Not a video".into()))?;
    let duration = p
        .duration
        .filter(|d| d.is_finite() && (1.0..=MAX_SECONDS).contains(d));
    open(state)?;
    state.watch.command(Shared {
        id: Some(id.as_str().into()),
        title: p.title.chars().take(MAX_TITLE).collect(),
        at: now_ms() + START_MS,
        duration,
        ..Shared::default()
    });
    Ok(())
}

/// After the announcement, continues where it interrupted, unless something else is playing by
/// now.
fn resume(state: &Ctx, other: bool) {
    let watch = &state.watch;
    if watch.inner.lock().resume.is_none() {
        return;
    }
    let busy = announcing(state);
    let go = {
        let mut g = watch.inner.lock();
        let Some(r) = &mut g.resume else { return };
        if busy {
            r.quiet = None;
        }
        if r.since.elapsed() > RESUME_MAX || (other && !busy) {
            g.resume = None;
            return;
        }
        if busy || r.quiet.get_or_insert_with(Instant::now).elapsed() < QUIET {
            return;
        }
        g.resume.take()
    };
    if let (Some(r), Ok(())) = (go, open(state)) {
        tracing::info!("YouTube: resuming after the call to prayer");
        watch.command(Shared {
            at: now_ms() + START_MS,
            ..r.shared
        });
    }
}

/// Closes before an announcement, when PiDash itself plays again, and after the end of the video.
pub(super) async fn run(state: Ctx) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        step(&state);
    }
}

fn step(state: &Ctx) {
    let other = {
        let np = state.now_playing.read();
        !np.paused && !np.source.is_empty()
    };
    if state.watch.opened().is_none() {
        resume(state, other);
        return;
    }
    let now = now_ms();
    if announcing(state) {
        tracing::info!("YouTube: closed for the call to prayer");
        let later = state.watch.interrupted(now);
        close(state);
        state.watch.inner.lock().resume = later;
    } else if other && state.watch.settled() && state.watch.accompanies().is_none() {
        tracing::info!("YouTube: closed, PiDash is playing again itself");
        close(state);
    } else if state.watch.inner.lock().shared.over(now) {
        close(state);
    }
}

#[cfg(test)]
pub(super) mod tests;
