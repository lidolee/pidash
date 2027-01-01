//! Sunrise TV in sync on several wall displays.
//!
//! Every wall display plays Sunrise TV itself, in its own browser with its own login; PiDash
//! sees neither the picture nor the credentials. The browser extension (extensions/sunrise-tv) opens the
//! window there and aligns the player with this module: ONE shared state of page (channel or
//! programme), pause and position. Whoever switches, seeks or pauses sets it; all others
//! follow.
//!
//! Position = seconds in the player, valid at server time `at`; while the picture is running it
//! advances with time. Its origin does not matter, it is the same everywhere for a given page.
//!
//! The state including its id survives a restart of the service (update, crash): the windows
//! keep playing meanwhile and notice nothing. After a restart of the device, only the last
//! channel is remembered.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::HeaderValue;
use axum::Router;
use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::{Plugin, Task};
use crate::bus::LiveEvent;
use crate::error::AppError;
use crate::problems::{Level, Problem};
use crate::{announce, db, AppState};

/// The window closes this many seconds before an announcement.
const MARGIN: i64 = 60;
/// Grace period after opening: the paused engine reports its pause with a delay.
const SETTLE: Duration = Duration::from_secs(5);
/// A wall display polls twice per second; it counts as present for this long.
const SCREEN_TTL: Duration = Duration::from_secs(5);
/// How long it must be quiet after an announcement before playback resumes: there are 5 s
/// between adhan and salawat.
const QUIET: Duration = Duration::from_secs(12);
/// After this, nobody wants to continue watching.
const RESUME_MAX: Duration = Duration::from_secs(3600);
/// Time until the window is open and playing again, so that nothing is missed.
const REOPEN_MS: i64 = 10_000;
/// DB key for [`Saved`].
const KV: &str = "sunrise-state";
const MAX_SCREENS: usize = 16;
const MAX_ID: usize = 64;
const MAX_PATH: usize = 600;
/// Largest accepted difference between the reported and our own time.
const MAX_SKEW_MS: i64 = 5_000;

mod api;
mod guide;
mod remote;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Shared {
    /// Counts commands; a wall display recognizes a new one by it.
    rev: u64,
    path: Option<String>,
    paused: bool,
    /// `None`: the page is new, the first playing wall display determines the position.
    pos: Option<f64>,
    at: i64,
    /// A wall display gets no picture from this (not in the subscription, parental control).
    failed: bool,
}

#[derive(Default)]
struct Inner {
    /// Id of this opening; `None` = closed.
    open: Option<i64>,
    since: Option<Instant>,
    shared: Shared,
    screens: HashMap<String, Instant>,
    resume: Option<Resume>,
    recording: Option<Recording>,
    saved: Option<Saved>,
}

/// What a restart must not forget.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Saved {
    /// Boot of the device that the state belongs to.
    boot: String,
    open: Option<i64>,
    shared: Shared,
    /// Page and position while the call to prayer interrupts.
    resume: Option<(String, Option<f64>)>,
    #[serde(default)]
    recording: Option<Recording>,
}

/// The programme whose recording is on. Its start says where in the guide it is found again: after
/// a restart that part is not loaded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Recording {
    event: String,
    start: i64,
}

fn boot_id() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Interrupted by the call to prayer; resumes afterwards.
struct Resume {
    path: String,
    /// Position in a recording; `None` = live.
    pos: Option<f64>,
    since: Instant,
    /// Since when no prayer audio has been playing.
    quiet: Option<Instant>,
}

#[derive(Default)]
pub struct Sunrise {
    inner: Mutex<Inner>,
    /// One seek command after the other.
    seeking: tokio::sync::Mutex<()>,
    pub(crate) guide: guide::Guide,
}

/// The core and the state of this plugin.
#[derive(Clone)]
pub(crate) struct Ctx {
    core: Arc<AppState>,
    pub(crate) sunrise: Arc<Sunrise>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

impl Sunrise {
    fn with(self: Arc<Self>, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            sunrise: self,
        }
    }

    /// Id of the opening, `null` = closed.
    fn event(&self) -> (&'static str, String) {
        let id = self.opened().map_or("null".into(), |id| id.to_string());
        ("sunrise", id)
    }
}

impl Plugin for Sunrise {
    fn id(&self) -> &'static str {
        "sunrise"
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        api::router().with_state(self.with(state))
    }

    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        restore(&self.with(state));
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let state = self.with(state);
        vec![Task::new("sunrise", move || run(state.clone()))]
    }

    fn stop(self: Arc<Self>, state: &Arc<AppState>) {
        close(&self.clone().with(state));
        self.save(&state.db, &boot_id());
    }

    fn problem(&self, state: &AppState) -> Option<Problem> {
        problem(&state.infra.extensions.stale(Instant::now()))
    }

    fn showing(&self, _: &AppState) -> bool {
        self.opened().is_some()
    }

    fn greeting(&self, _: &AppState) -> Option<(&'static str, String)> {
        Some(self.event())
    }

    /// The wall around the player is a frame on the Sunrise page (extensions/sunrise-tv): only
    /// this page and only at this address.
    fn framed_by(&self, path: &str, query: Option<&str>) -> Option<HeaderValue> {
        let wall = path == "/" && query == Some("sunrise=1");
        wall.then(|| HeaderValue::from_static("frame-ancestors https://www.sunrisetv.ch"))
    }
}

fn problem(screens: &[String]) -> Option<Problem> {
    let screens = (!screens.is_empty()).then(|| screens.join(", "))?;
    Some(Problem {
        id: "sunrise-extension",
        level: Level::Warn,
        text: format!("Sunrise TV on {screens}: the browser extension is out of date."),
        hint: Some("Restart the browser on this screen."),
    })
}

/// What PiDash serves to the wall displays under /ext/pidash-tv/.
const OFFER: &str = include_str!("../../web/ext/pidash-tv/updates.xml");

/// `1.4.2`, as Chrome compares it: up to four numbers.
fn version(v: &str) -> Option<[u32; 4]> {
    let mut out = [0; 4];
    for (i, part) in v.split('.').enumerate() {
        *out.get_mut(i)? = part.parse().ok()?;
    }
    Some(out)
}

/// Is `installed` older than the extension PiDash serves? `None`: not a version.
fn outdated(installed: &str) -> Option<bool> {
    let offer = OFFER.split_once("<updatecheck")?.1;
    let offer = offer.split_once("version='")?.1.split('\'').next()?;
    Some(version(installed)? < version(offer)?)
}

/// A source is never turned down: how loud it is, the device that plays it decides.
const FULL: u8 = 100;

#[derive(Serialize)]
pub(crate) struct View {
    open: Option<i64>,
    /// Wall displays currently playing along.
    screens: usize,
    now: i64,
    /// Always [`FULL`]. The extension on the wall displays sets its player to it.
    volume: u8,
    #[serde(flatten)]
    shared: Shared,
}

/// What a wall display reports.
#[derive(Deserialize)]
pub(crate) struct Change {
    path: String,
    #[serde(default)]
    paused: bool,
    pos: Option<f64>,
    at: Option<i64>,
    /// Not a command, but the first position after a change to state `settle`.
    settle: Option<u64>,
}

pub(crate) fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// Only player pages of sunrisetv.ch, never a foreign address.
fn valid_path(p: &str) -> bool {
    p.len() <= MAX_PATH
        && p.starts_with('/')
        && !p.starts_with("//")
        && !p.contains(['\\', '?', '#'])
        && !p.chars().any(|c| c.is_control() || c.is_whitespace())
        && ["/linearplayer/", "/replay/"].iter().any(|k| p.contains(k))
}

impl Sunrise {
    pub(crate) fn opened(&self) -> Option<i64> {
        self.inner.lock().open
    }

    /// `screen`: the wall display asking (`None` = just looking).
    pub(crate) fn view(&self, screen: Option<&str>, now: i64) -> View {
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
            volume: FULL,
            shared: g.shared.clone(),
        }
    }

    fn shared(&self) -> Shared {
        self.inner.lock().shared.clone()
    }

    /// Command from PiDash; the wall displays follow on their next poll.
    fn command(&self, path: String, paused: bool, pos: Option<f64>, at: i64) {
        let mut g = self.inner.lock();
        g.shared = Shared {
            rev: g.shared.rev + 1,
            path: Some(path),
            paused,
            pos,
            at,
            failed: false,
        };
    }

    /// Wall display without a picture; counts only for the current state `rev`.
    pub(crate) fn fail(&self, rev: u64, failed: bool) {
        let mut g = self.inner.lock();
        if g.shared.rev == rev {
            g.shared.failed = failed;
        }
    }

    pub(crate) fn change(&self, c: Change, now: i64) -> Result<(), AppError> {
        if !valid_path(&c.path) || c.pos.is_some_and(|p| !p.is_finite() || p < 0.0) {
            return Err(AppError::BadRequest("Not a Sunrise TV position".into()));
        }
        let mut g = self.inner.lock();
        if g.open.is_none() {
            return Err(AppError::Conflict("Sunrise TV is closed".into()));
        }
        let old = &g.shared;
        let rev = match c.settle {
            // The first one wins; a later or outdated wall display follows it.
            Some(rev) if rev != old.rev || old.pos.is_some() => return Ok(()),
            Some(rev) => rev,
            None => old.rev + 1,
        };
        let at =
            c.at.filter(|t| (t - now).abs() <= MAX_SKEW_MS)
                .unwrap_or(now);
        g.shared = Shared {
            rev,
            // Closer to live than every wall display can reliably get, they would stay apart.
            pos: c.pos.map(|p| match remote::live_edge(&c.path, at) {
                Some(edge) => p.min(edge),
                None => p,
            }),
            path: Some(c.path),
            paused: c.paused,
            at,
            failed: false,
        };
        Ok(())
    }

    /// What is playing now, to resume after the call to prayer. Paused stays paused.
    fn interrupted(&self, now: i64) -> Option<Resume> {
        let s = self.shared();
        let path = s.path.clone().filter(|_| !s.paused)?;
        let live = remote::live_edge(&path, now).is_some();
        Some(Resume {
            pos: s.pos_at(now).filter(|_| !live),
            path,
            since: Instant::now(),
            quiet: None,
        })
    }

    /// `true` if something changed. The last channel stays remembered.
    fn set(&self, open: Option<i64>) -> bool {
        let mut g = self.inner.lock();
        if g.open.is_some() == open.is_some() {
            return false;
        }
        g.open = open;
        g.since = open.map(|_| Instant::now());
        g.screens.clear();
        // Channels only: nobody wants to see yesterday's programme unasked.
        let path = g
            .shared
            .path
            .take()
            .filter(|p| p.contains("/linearplayer/"));
        g.shared = Shared {
            rev: g.shared.rev + 1,
            path,
            ..Shared::default()
        };
        true
    }

    /// Saves the state if it has changed since the last time.
    fn save(&self, db: &db::Db, boot: &str) {
        let now = {
            let mut g = self.inner.lock();
            let now = Saved {
                boot: boot.into(),
                open: g.open,
                shared: g.shared.clone(),
                resume: g.resume.as_ref().map(|r| (r.path.clone(), r.pos)),
                recording: g.recording.clone(),
            };
            if g.saved.as_ref() == Some(&now) {
                return;
            }
            g.saved = Some(now.clone());
            now
        };
        if let Ok(json) = serde_json::to_string(&now) {
            db::kv_set(db, KV, &json);
        }
    }

    fn load(&self, db: &db::Db, boot: &str) {
        let Some(s) = db::kv_get(db, KV).and_then(|v| serde_json::from_str::<Saved>(&v).ok())
        else {
            return;
        };
        let mut g = self.inner.lock();
        if s.boot == boot && !boot.is_empty() {
            g.open = s.open;
            g.since = s.open.map(|_| Instant::now());
            g.shared = s.shared;
            g.recording = s.recording;
            g.resume = s.resume.map(|(path, pos)| Resume {
                path,
                pos,
                since: Instant::now(),
                quiet: None,
            });
        } else {
            g.shared.path = s.shared.path.filter(|p| p.contains("/linearplayer/"));
        }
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
    let (event, data) = state.sunrise.event();
    state.infra.live.publish(LiveEvent::Plugin(event, data));
}

/// Opens Sunrise TV on all wall displays and pauses what is playing in PiDash.
pub(crate) fn open(state: &Ctx) -> Result<(), AppError> {
    if announcing(state) {
        return Err(AppError::Conflict(
            "The call to prayer is about to start. Please try again afterwards.".into(),
        ));
    }
    state.plugins.stop_showing(&state.core, "sunrise");
    if !crate::playback::stop_feed(state, None)? {
        state.audio.ambient_pause(true);
    }
    state.sunrise.inner.lock().resume = None;
    if state.sunrise.set(Some(now_ms())) {
        publish(state);
    }
    Ok(())
}

pub(crate) fn close(state: &Ctx) {
    state.sunrise.inner.lock().resume = None;
    if state.sunrise.set(None) {
        publish(state);
    }
}

/// After the call to prayer, continues where it interrupted, unless something else is playing
/// by now.
fn resume(state: &Ctx, other: bool) {
    let sunrise = &state.sunrise;
    if sunrise.inner.lock().resume.is_none() {
        return;
    }
    let busy = announcing(state);
    let go = {
        let mut g = sunrise.inner.lock();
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
        tracing::info!("Sunrise TV: resuming after the call to prayer");
        sunrise.command(r.path, false, r.pos, now_ms() + REOPEN_MS);
    }
}

/// At startup, before the first wall display asks: it would follow a "closed" immediately.
fn restore(state: &Ctx) {
    state.sunrise.load(&state.db, &boot_id());
    if state.sunrise.opened().is_some() {
        tracing::info!("Sunrise TV: was open at the restart, continuing");
    }
}

/// Closes before the call to prayer and when PiDash itself plays something else again.
async fn run(state: Ctx) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut guide = tokio::spawn(async {});
    let boot = boot_id();
    loop {
        tick.tick().await;
        step(&state);
        state.sunrise.save(&state.db, &boot);
        // In a separate task: a slow fetch must not delay closing before the call to prayer.
        if state.sunrise.opened().is_some() && guide.is_finished() {
            let state = state.clone();
            guide = tokio::spawn(async move {
                let now = Utc::now().timestamp();
                state.sunrise.guide.ensure(now, now).await;
                if let Some(start) = state.sunrise.recording_to_load() {
                    state.sunrise.guide.ensure(start, now).await;
                }
                remote::advance(&state).await;
            });
        }
    }
}

fn step(state: &Ctx) {
    let other = {
        let np = state.now_playing.read();
        !np.paused && !np.source.is_empty()
    };
    if state.sunrise.opened().is_none() {
        resume(state, other);
        return;
    }
    if announcing(state) {
        tracing::info!("Sunrise TV: closed for the call to prayer");
        let later = state.sunrise.interrupted(now_ms());
        close(state);
        state.sunrise.inner.lock().resume = later;
    } else if other && state.sunrise.settled() {
        tracing::info!("Sunrise TV: closed, PiDash is playing again itself");
        close(state);
    }
}

#[cfg(test)]
pub(crate) fn of(state: &Arc<AppState>) -> Ctx {
    state.plugins.find::<Sunrise>().with(state)
}

#[cfg(test)]
mod tests;
