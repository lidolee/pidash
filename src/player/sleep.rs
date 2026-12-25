//! The sleep timer: at its end the music fades out and the picture goes off
//! ([`crate::audio::AudioCmd::FadeOutPause`]). "End of track" is only passed on: the engine stops by
//! itself. A running timer survives a restart.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;

use crate::db;
use crate::AppState;

/// Duration of the fade-out at the end of the sleep timer.
pub const SLEEP_FADE_SECS: u32 = 30;

/// kv key: end of the running minute timer (epoch seconds), empty = none.
const SLEEP_KEY: &str = "sleep_until";
/// A stored timer further in the past than this is meaningless (clock changed, off for a long
/// time).
const SLEEP_MAX_SECS: i64 = 12 * 3600;

/// State of the sleep timer (minutes; the engine handles "end of track").
#[derive(Debug, Default)]
struct SleepState {
    /// End (epoch seconds) of the running minute timer.
    until: Option<i64>,
}

static SLEEP: Mutex<SleepState> = Mutex::new(SleepState { until: None });
/// Generation: every new request makes older timer tasks ineffective.
static SLEEP_GEN: AtomicU64 = AtomicU64::new(0);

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
    let until = SLEEP.lock().until;
    SleepStatus {
        end_of_track: state.now_playing.read().stop_after_current,
        remaining_secs: until.map(|u| (u - db::now()).max(0)),
    }
}

/// Sets the sleep timer and returns the new state, taken from the request itself because the engine
/// adopts "end of track" only on its next tick.
pub fn sleep_set(state: &Arc<AppState>, cmd: SleepCmd) -> SleepStatus {
    let gen = SLEEP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    SLEEP.lock().until = None;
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
            sleep_arm(state, gen, u64::from(min) * 60);
        }
    }
    status
}

fn remember_sleep(state: &AppState, until: Option<i64>) {
    let v = until.map(|u| u.to_string()).unwrap_or_default();
    db::kv_set(&state.db, SLEEP_KEY, &v);
}

fn sleep_arm(state: &Arc<AppState>, gen: u64, total: u64) {
    let until = db::now() + total as i64;
    SLEEP.lock().until = Some(until);
    remember_sleep(state, Some(until));
    let st = Arc::clone(state);
    tokio::spawn(async move {
        let fade = u64::from(SLEEP_FADE_SECS).min(total);
        tokio::time::sleep(Duration::from_secs(total - fade)).await;
        if SLEEP_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        st.audio.fade_out_pause(fade as u32);
        tokio::time::sleep(Duration::from_secs(fade)).await;
        if SLEEP_GEN.load(Ordering::SeqCst) == gen {
            SLEEP.lock().until = None;
            remember_sleep(&st, None);
            sleep_end(&st);
            st.notify_playlists_changed("sleep");
        }
    });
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
    let Some(until) = db::kv_get(&state.db, SLEEP_KEY).and_then(|v| v.parse::<i64>().ok()) else {
        return;
    };
    let left = until - db::now();
    if left > 0 && left <= SLEEP_MAX_SECS {
        let gen = SLEEP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        sleep_arm(state, gen, left as u64);
        return;
    }
    remember_sleep(state, None);
    if (-SLEEP_MAX_SECS..=0).contains(&left) {
        state.audio.ambient_pause(true);
        sleep_end(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A restart in the middle of the night: what was silent stays silent.
    #[tokio::test]
    async fn expired_timer_survives_the_restart() {
        let mut a = crate::test_support::TestApp::new();
        let mut paused = |at: i64| {
            remember_sleep(&a.state, Some(db::now() + at));
            sleep_restore(&a.state);
            std::iter::from_fn(|| a.audio_rx.try_recv().ok())
                .any(|c| matches!(c, crate::audio::AudioCmd::AmbientPause(true)))
        };
        assert!(paused(-600), "expired in the meantime");
        assert!(!paused(-SLEEP_MAX_SECS - 60), "too long ago");
        assert!(!paused(SLEEP_MAX_SECS + 60), "clock was changed");
    }
}
