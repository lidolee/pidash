//! Live picture from Mecca on the wall displays: muted, during every adhan and salawat and on
//! Fridays from Fajr until `mecca_friday_until`. The audio (prayer audio, music) knows nothing
//! about it and keeps running unchanged over Snapcast.
//!
//! The picture is fetched by a [`Pipeline`] of its own, independent of live TV: the
//! same retries, stall check, re-resolution before expiry and reliable process shutdown, but
//! its own directory and discarded PCM (the HLS segments contain only the picture). The setting
//! holds the channel address (`/live`), not the video id: the id changes with every new
//! broadcast, while the address always points to the current one.
//!
//! **Sparing YouTube:** URLs are resolved only shortly before a call to prayer and on Fridays;
//! they are valid for about 6 h and are reused. If it fails, only one attempt every
//! [`SLOW_RETRY`] follows the fast ones.
//!
//! **The call to prayer never depends on this:** the engine does not know this module; only its
//! state (`now_playing.event`) is read here. Without a picture, [`Mecca::dto`] reports nothing
//! and the dashboard stays as it would be without this feature.
//!
//! What is called and when comes from whoever announces the prayers, through the core
//! ([`crate::announce`]); without that plugin this one is off.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Datelike, Utc, Weekday};
use parking_lot::Mutex;

use super::{Plugin, Plugins, Task};
use crate::announce::{FAJR, FRIDAY_MORNING, SALAWAT};
use crate::config::Settings;
use crate::hhmm::{at_hhmm, hhmm_valid};
use crate::media::feed::Feed;
use crate::media::link::validate_youtube_url;
use crate::media::pipeline::{serve_hls, Pipeline, Timing, Want, PLAYLIST};
use crate::now_playing::{self, Part};
use crate::tools::Tools;
use crate::{clock_trust, AppState};

/// Id of the pipeline (log, cache).
const ID: &str = "tv-mecca";
/// Public path of the HLS files.
const HLS_ROUTE: &str = "/livetv/mecca";
/// The picture starts this many seconds before the call to prayer: yt-dlp with four retries (30
/// s of waiting), the first segment and the browser's buffer.
const LEAD: i64 = 120;
/// The engine may still begin the call this long after its time.
const LATE: i64 = 10;
/// Bridges the 5 s of silence between adhan and salawat.
const GAP: Duration = Duration::from_secs(7);
/// Interval of the silent attempts (hours without success on a Friday: four calls per hour).
const SLOW_RETRY: Duration = Duration::from_secs(900);

pub(crate) struct Mecca {
    tv: Arc<Pipeline>,
    now: Mutex<Now>,
}

/// The core and the state of this plugin.
#[derive(Clone)]
pub(crate) struct Ctx {
    core: Arc<AppState>,
    mecca: Arc<Mecca>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

#[derive(Default)]
struct Now {
    want: Option<Want>,
    /// Friday between Fajr and `mecca_friday_until`.
    friday: bool,
    /// A call to prayer is imminent.
    near: bool,
    /// Until this point the adhan still counts, because salawat follows.
    hold: Option<Instant>,
}

/// `mecca` block of the Now Playing DTO; absent while there is no picture.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq)]
struct MeccaDto {
    hls_url: String,
    /// `false` = only preload, so that the picture is there with the first sound.
    show: bool,
}

impl Mecca {
    /// As on the device: a directory of its own below the one for pictures, the installed tools.
    pub(super) fn from_env() -> Self {
        if cfg!(test) {
            // No environment: tools from the PATH; the directory is only created when a
            // pipeline starts.
            let dir = std::env::temp_dir().join("pidash-livetv/mecca");
            return Self::new(dir, Tools::default());
        }
        let dir = crate::env_config::global().livetv_dir().join("mecca");
        Self::new(dir, Tools::from_env())
    }

    fn new(dir: PathBuf, tools: Tools) -> Self {
        let timing = Timing {
            slow_retry: SLOW_RETRY,
            ..Timing::default()
        };
        // The segments contain only the picture: the sound is discarded.
        Self::over(Pipeline::new(
            Arc::new(Feed::new()),
            dir,
            tools,
            false,
            timing,
        ))
    }

    fn over(tv: Pipeline) -> Self {
        Self {
            tv: Arc::new(tv),
            now: Mutex::default(),
        }
    }

    fn with(self: Arc<Self>, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            mecca: self,
        }
    }
}

impl Plugin for Mecca {
    fn id(&self) -> &'static str {
        "mecca"
    }

    /// The picture accompanies the calls to prayer.
    fn needs(&self) -> Option<&'static str> {
        Some("prayer")
    }

    /// The address of the broadcast changes every time: without yt-dlp there is no picture.
    fn unavailable(&self, tools: &Tools) -> bool {
        !tools.has_ytdlp()
    }

    /// `GET /livetv/mecca/{file}`: the picture, see [`serve_hls`].
    fn routes(self: Arc<Self>, _state: &Arc<AppState>) -> Router<Arc<AppState>> {
        let file = |State(mecca): State<Arc<Mecca>>, Path(name): Path<String>| async move {
            serve_hls(mecca.tv.dir(), &name).await
        };
        let routes = Router::new().route("/livetv/mecca/{file}", get(file));
        routes.with_state(self)
    }

    /// Only warnings: the picture is not worth rejecting the settings.
    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        let s = state.settings.read();
        if let Err(e) = validate_youtube_url(&s.mecca_url) {
            tracing::warn!("settings: invalid mecca_url ({e}) - no live picture from Mecca");
        }
        if !hhmm_valid(&s.mecca_friday_until) {
            tracing::warn!(
                "settings: invalid mecca_friday_until (expected HH:MM): {:?} - on Fridays only during the call to prayer",
                s.mecca_friday_until
            );
        }
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let state = self.with(state);
        vec![Task::new("mecca", move || run(state.clone()))]
    }

    fn now_playing_key(&self) -> Option<&'static str> {
        Some("mecca")
    }

    fn now_playing(&self, state: &AppState, _now_ms: i64) -> Part {
        self.dto(state).and_then(|m| now_playing::part(&m))
    }
}

/// Is an adhan or salawat playing (also as a test)? The Friday morning audio is neither.
fn calling(state: &AppState) -> bool {
    let np = state.now_playing.read();
    np.event.as_deref().is_some_and(is_call)
}

fn is_call(label: &str) -> bool {
    !FRIDAY_MORNING.contains(&label)
}

/// Has someone selected a source with a picture or the picture of a plugin themselves?
fn other_picture(state: &AppState) -> bool {
    let source = state.plan.read().source.clone();
    state.plugins.media_source(&source).is_some() || state.plugins.showing(state)
}

/// Is it Friday (local time) between Fajr and `mecca_friday_until`? Fajr counts even if its adhan
/// is turned off.
fn friday_from_fajr(plugins: &Plugins, s: &Settings, now: DateTime<Utc>) -> bool {
    let tz = s.tz();
    let now = now.with_timezone(&tz);
    let today = now.date_naive();
    if today.weekday() != Weekday::Fri {
        return false;
    }
    let until = at_hhmm(today, tz, &s.mecca_friday_until);
    let from = plugins.time_of(s, today, FAJR);
    from.zip(until).is_some_and(|(a, b)| a <= now && now < b)
}

/// Is a call to prayer imminent (or just beginning)?
fn call_near(plugins: &Plugins, s: &Settings, now: DateTime<Utc>) -> bool {
    let t = now.timestamp();
    let list = plugins.announcements(s, now);
    list.iter()
        .any(|e| is_call(&e.label) && (e.epoch - LEAD..=e.epoch + LATE).contains(&t))
}

/// One check: should the picture be fetched? `trusted`: is the clock correct?
fn step(state: &Ctx, now: DateTime<Utc>, trusted: impl Fn() -> bool) {
    let mecca = &state.mecca;
    let s = state.settings.read().clone();
    let on = s.show_mecca_live && validate_youtube_url(&s.mecca_url).is_ok();
    let friday = on && friday_from_fajr(&state.plugins, &s, now) && trusted();
    let near = on && call_near(&state.plugins, &s, now) && trusted();
    let salawat_follows = {
        let np = state.now_playing.read();
        let label = np.event.as_deref();
        label.map(|l| s.enable_salawat && !np.event_test && is_call(l) && l != SALAWAT)
    };
    let mut n = mecca.now.lock();
    n.friday = friday;
    if near && !n.near {
        // On Fridays the pipeline may already be waiting at the slow interval: try afresh for
        // the call.
        mecca.tv.user_click(ID);
    }
    n.near = near;
    match salawat_follows {
        Some(true) => n.hold = Some(Instant::now() + GAP),
        Some(false) => n.hold = None,
        None => {}
    }
    let want = on && (calling(state) || n.holding() || (friday && !other_picture(state)) || near);
    let want = want.then(|| Want {
        id: ID.into(),
        url: s.mecca_url.trim().into(),
        direct: false,
    });
    if n.want != want {
        n.want = want;
        mecca.tv.wake();
    }
}

impl Now {
    fn holding(&self) -> bool {
        self.hold.is_some_and(|t| Instant::now() < t)
    }
}

impl Mecca {
    /// What the wall displays load and show now; `None` = no picture.
    fn dto(&self, state: &AppState) -> Option<MeccaDto> {
        let st = self.tv.status().filter(|s| s.ready)?;
        let n = self.now.lock();
        Some(MeccaDto {
            hls_url: format!("{HLS_ROUTE}/{PLAYLIST}?g={}", st.generation),
            show: calling(state) || n.holding() || (n.friday && !other_picture(state)),
        })
    }
}

/// How often the picture is compared with what the pages were told.
const WATCH: Duration = Duration::from_millis(100);

/// Background task: checks the time window every second and tells the pages when the picture is
/// there, gone, shown or only loaded; with the pipeline alongside.
async fn run(state: Ctx) {
    let check = async {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            step(&state, Utc::now(), || clock_trust::clock_state().plays());
        }
    };
    let watch = async {
        let mut tick = tokio::time::interval(WATCH);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut told: Option<Option<MeccaDto>> = None;
        loop {
            tick.tick().await;
            let now = state.mecca.dto(&state);
            if told.as_ref().is_some_and(|t| *t != now) {
                now_playing::push(&state);
            }
            told = Some(now);
        }
    };
    let want = || state.mecca.now.lock().want.clone();
    let pipeline = state.mecca.tv.clone().run(want, |_| {});
    tokio::join!(check, watch, pipeline);
}

#[cfg(test)]
fn of(state: &Arc<AppState>) -> Ctx {
    state.plugins.find::<Mecca>().with(state)
}

/// For tests of the pages: the pipeline is in this state.
#[cfg(test)]
pub(crate) fn set_status(state: &Arc<AppState>, status: Option<crate::media::pipeline::Status>) {
    of(state).mecca.tv.set_status(status);
}

#[cfg(test)]
mod tests;
