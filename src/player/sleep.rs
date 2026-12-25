//! The sleep timer: at its end the music fades out and the picture goes off
//! ([`crate::audio::AudioCmd::FadeOutPause`]). "End of track" is only passed on: the engine stops by
//! itself. A running timer survives a restart.

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;

use crate::AppState;
use crate::{clock_trust, db};

/// Duration of the fade-out at the end of the sleep timer.
pub const SLEEP_FADE_SECS: u32 = 30;

/// kv key: end of the running minute timer (epoch seconds), empty = none.
const SLEEP_KEY: &str = "sleep_until";
/// A stored timer further in the past than this is meaningless (clock changed, off for a long
/// time).
const SLEEP_MAX_SECS: i64 = 12 * 3600;
/// How often the start looks whether the clock is right by now.
const CLOCK_EVERY: Duration = Duration::from_secs(1);

/// The minute timer; the engine handles "end of track". Locked for a whole change, including what is
/// stored and what the engine is told, so that two requests at once cannot mix.
#[derive(Debug, Default)]
pub struct SleepTimer(Mutex<Timer>);

#[derive(Debug, Default)]
struct Timer {
    /// Every request counts one up; a task that finds another number belongs to an older one.
    request: u64,
    /// End (epoch seconds) of the running minute timer.
    until: Option<i64>,
}

/// Sleep timer request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepCmd {
    Off,
    Minutes(u32),
    EndOfTrack,
}

/// State for the UI (fields in alphabetical order).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SleepStatus {
    pub end_of_track: bool,
    /// Seconds left on the minute timer.
    pub remaining_secs: Option<i64>,
}

pub fn sleep_status(state: &AppState) -> SleepStatus {
    let until = state.infra.sleep.0.lock().until;
    SleepStatus {
        end_of_track: state.now_playing.read().stop_after_current,
        remaining_secs: until.map(|u| (u - db::now()).max(0)),
    }
}

/// Sets the sleep timer and returns the new state, taken from the request itself because the engine
/// adopts "end of track" only on its next tick.
pub fn sleep_set(state: &Arc<AppState>, cmd: SleepCmd) -> SleepStatus {
    let mut timer = state.infra.sleep.0.lock();
    timer.request += 1;
    timer.until = None;
    remember_sleep(state, None);
    // A fade-out that is already running belongs to the old request: cancel it.
    state.audio.fade_cancel();
    let status = SleepStatus {
        end_of_track: cmd == SleepCmd::EndOfTrack,
        remaining_secs: match cmd {
            SleepCmd::Minutes(m) => Some(i64::from(m) * 60),
            _ => None,
        },
    };
    match cmd {
        SleepCmd::Off => state.audio.stop_after_current(false),
        SleepCmd::EndOfTrack => state.audio.stop_after_current(true),
        SleepCmd::Minutes(min) => {
            state.audio.stop_after_current(false);
            sleep_arm(state, &mut timer, u64::from(min) * 60);
        }
    }
    status
}

fn remember_sleep(state: &AppState, until: Option<i64>) {
    let v = until.map(|u| u.to_string()).unwrap_or_default();
    db::kv_set(&state.db, SLEEP_KEY, &v);
}

fn sleep_arm(state: &Arc<AppState>, timer: &mut Timer, total: u64) {
    let until = db::now() + total as i64;
    timer.until = Some(until);
    remember_sleep(state, Some(until));
    let (st, request) = (Arc::clone(state), timer.request);
    tokio::spawn(async move {
        let fade = u64::from(SLEEP_FADE_SECS).min(total);
        tokio::time::sleep(Duration::from_secs(total - fade)).await;
        if !if_current(&st, request, |_| st.audio.fade_out_pause(fade as u32)) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(fade)).await;
        let over = |timer: &mut Timer| {
            timer.until = None;
            remember_sleep(&st, None);
        };
        if if_current(&st, request, over) {
            sleep_end(&st);
            st.notify_playlists_changed("sleep");
        }
    });
}

/// Does `act` unless another request has come since `request`; `true` if done.
fn if_current(state: &AppState, request: u64, act: impl FnOnce(&mut Timer)) -> bool {
    let mut timer = state.infra.sleep.0.lock();
    let current = timer.request == request;
    if current {
        act(&mut timer);
    }
    current
}

/// Time is up: the picture goes off too, not just the sound.
fn sleep_end(state: &Arc<AppState>) {
    if let Err(e) = crate::playback::stop_feed(state, None) {
        tracing::warn!(error = %e, "Sleep timer: could not stop the picture");
    }
    state.plugins.stop(state);
}

/// At startup: a timer set before the restart continues; if it has expired in the meantime, it
/// stays silent.
pub fn sleep_restore(state: &Arc<AppState>) {
    restore_when(state, || clock_trust::clock_state().plays(), db::now);
}

/// Only the right time tells whether the timer has expired: after a power cut the clock may stand
/// anywhere. Until it is `trusted` the timer stays stored and the music is held; what the start or
/// someone has paused for another reason stays paused afterwards.
fn restore_when(
    state: &Arc<AppState>,
    trusted: impl Fn() -> bool + Send + 'static,
    now: impl Fn() -> i64 + Send + 'static,
) {
    let Some(until) = db::kv_get(&state.db, SLEEP_KEY).and_then(|v| v.parse::<i64>().ok()) else {
        return;
    };
    let request = state.infra.sleep.0.lock().request;
    if trusted() {
        restore(state, request, until - now());
        return;
    }
    state.audio.ambient_hold();
    let state = Arc::clone(state);
    tokio::spawn(async move {
        while !trusted() {
            tokio::time::sleep(CLOCK_EVERY).await;
        }
        if restore(&state, request, until - now()) {
            state.audio.ambient_release();
        }
    });
}

/// Continues the stored timer with `left` seconds to go, or drops it; `true` if music may play. If
/// it has expired, or someone has set the timer since `request`, nothing starts by itself.
fn restore(state: &Arc<AppState>, request: u64, left: i64) -> bool {
    let expired = (-SLEEP_MAX_SECS..=0).contains(&left);
    let current = if_current(state, request, |timer| {
        if (1..=SLEEP_MAX_SECS).contains(&left) {
            timer.request += 1;
            sleep_arm(state, timer, left as u64);
        } else {
            remember_sleep(state, None);
        }
    });
    if current && expired {
        state.audio.ambient_pause(true);
        sleep_end(state);
    }
    current && !expired
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioCmd;
    use crate::test_support::TestApp;

    /// A restart in the middle of the night: what was silent stays silent.
    #[tokio::test]
    async fn expired_timer_survives_the_restart() {
        let mut a = TestApp::new();
        let mut paused = |at: i64| {
            remember_sleep(&a.state, Some(db::now() + at));
            restore_when(&a.state, || true, db::now);
            std::iter::from_fn(|| a.audio_rx.try_recv().ok())
                .any(|c| matches!(c, AudioCmd::AmbientPause(true)))
        };
        assert!(paused(-600), "expired in the meantime");
        assert!(!paused(-SLEEP_MAX_SECS - 60), "too long ago");
        assert!(!paused(SLEEP_MAX_SECS + 60), "clock was changed");
    }

    /// A short power cut on a device without a battery for its clock: at the start it is back at a
    /// date long past. Whether the timer has expired shows only once the clock is right; until then
    /// it is quiet and the timer is kept.
    #[tokio::test(start_paused = true)]
    async fn a_wrong_clock_at_the_start_neither_drops_the_timer_nor_plays() {
        for (left, continues) in [(1800, true), (-600, false)] {
            let mut a = TestApp::new();
            let (set, clock) = (Arc::new(Mutex::new(false)), db::now() - 200 * 86_400);
            remember_sleep(&a.state, Some(db::now() + left));
            let (trusted, right) = (set.clone(), set.clone());
            let now = move || if *right.lock() { db::now() } else { clock };
            restore_when(&a.state, move || *trusted.lock(), now);
            let mut sent = || {
                let sent = std::iter::from_fn(|| a.audio_rx.try_recv().ok());
                let name = |c| match c {
                    AudioCmd::AmbientHold => Some("hold"),
                    AudioCmd::AmbientRelease => Some("release"),
                    AudioCmd::AmbientPause(true) => Some("pause"),
                    AudioCmd::AmbientPause(false) => Some("play"),
                    _ => None,
                };
                sent.filter_map(name).collect::<Vec<_>>()
            };
            tokio::time::sleep(Duration::from_secs(60)).await;
            assert_eq!(sent(), ["hold"]);
            assert!(db::kv_get(&a.state.db, SLEEP_KEY).is_some_and(|v| !v.is_empty()));
            *set.lock() = true;
            tokio::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(sent(), [if continues { "release" } else { "pause" }]);
            let runs = sleep_status(&a.state).remaining_secs.is_some();
            assert_eq!(runs, continues);
        }
    }

    /// The start puts back what played before a video, paused. The right clock does not start it.
    #[tokio::test(start_paused = true)]
    async fn a_source_that_gave_way_at_the_start_stays_paused() {
        let db = db::open_in_memory();
        db::try_kv_set(&db, db::AMBIENT_SOURCE, "livetv:dQw4w9WgXcQ").unwrap();
        let mut a = TestApp::with_db(db);
        remember_sleep(&a.state, Some(db::now() + 1800));
        assert!(crate::playback::stop_feed_at_start(&a.state));
        let set = Arc::new(Mutex::new(false));
        let trusted = set.clone();
        restore_when(&a.state, move || *trusted.lock(), db::now);
        *set.lock() = true;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(sleep_status(&a.state).remaining_secs.is_some());
        let mut sent = std::iter::from_fn(|| a.audio_rx.try_recv().ok());
        assert!(!sent.any(|c| matches!(c, AudioCmd::AmbientPause(false))));
    }

    /// "30 minutes" on one phone and "off" on another at the same moment: whatever comes second
    /// holds, and nothing of the first remains.
    #[tokio::test]
    async fn simultaneous_requests_do_not_mix() {
        let a = TestApp::new();
        let runtime = tokio::runtime::Handle::current();
        for _ in 0..300 {
            std::thread::scope(|s| {
                for cmd in [SleepCmd::Minutes(30), SleepCmd::Off] {
                    let (state, runtime) = (&a.state, runtime.clone());
                    s.spawn(move || {
                        let _in = runtime.enter();
                        sleep_set(state, cmd);
                    });
                }
            });
            let running = sleep_status(&a.state).remaining_secs.is_some();
            let kept = db::kv_get(&a.state.db, SLEEP_KEY).is_some_and(|v| !v.is_empty());
            assert_eq!(running, kept);
        }
    }
}
