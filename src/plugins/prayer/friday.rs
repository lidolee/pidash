//! "Friday after Dhuhr": switches the music source to the playlist `friday_after_dhuhr_playlist` at
//! the configured time. The playlist then stays until someone switches; the volume is the same as
//! for music.
//!
//! Stores the last occurrence it ran for in `kv friday_playlist_done` (survives restarts, never
//! runs twice) and sets `kv friday_playlist_active` to the playlist ID; any other source change
//! clears that mark ([`playback::set_source`]). The dashboard uses it to show "Friday Nasheed".

use std::sync::Arc;

use super::schedule::friday_playlist_epochs_at;
use crate::clock_trust::{self, ClockState};
use crate::{db, playback, AppState};

/// How long after its time a missed switch is still made up for (e.g. a restart at exactly that
/// moment). After that it is skipped.
pub const CATCH_UP_SECS: i64 = 600;
/// Check interval.
const TICK_SECS: u64 = 15;

pub const KV_DONE: &str = "friday_playlist_done";

/// The occurrence that is due: the latest `epoch` with `epoch <= now < epoch + CATCH_UP_SECS` that
/// has not run yet (`done`).
pub fn due(epochs: &[i64], now: i64, done: Option<i64>) -> Option<i64> {
    epochs
        .iter()
        .copied()
        .filter(|&e| e <= now && now < e + CATCH_UP_SECS && Some(e) != done)
        .max()
}

/// One check (synchronous, testable): switches if due. Without a trustworthy clock it may be any
/// day; [`CATCH_UP_SECS`] covers a clock that is set a little later.
pub fn tick(state: &AppState, now: chrono::DateTime<chrono::Utc>, clock: ClockState) {
    if !clock.plays() {
        return;
    }
    let s = state.settings.read().clone();
    let epochs = friday_playlist_epochs_at(&s, now);
    let done = db::kv_get(&state.db, KV_DONE).and_then(|v| v.parse::<i64>().ok());
    let Some(epoch) = due(&epochs, now.timestamp(), done) else {
        return;
    };
    let playlist = s.friday_after_dhuhr_playlist.trim().to_string();
    // Mark as done first: a failure (e.g. a deleted playlist) must not be retried and logged every
    // 15 s.
    db::kv_set(&state.db, KV_DONE, &epoch.to_string());
    match playback::switch_source(state, &playlist, "automatic") {
        Ok(()) => {
            db::kv_set(&state.db, playback::KV_FRIDAY, &playlist);
            db::log_event(
                &state.db,
                "automatic",
                "ambient",
                "friday-playlist",
                Some(&playlist),
                Some("ok"),
                "intern",
            );
        }
        Err(e) => {
            tracing::warn!("friday: could not switch to playlist {playlist:?}: {e}");
            db::log_event(
                &state.db,
                "automatic",
                "ambient",
                "friday-playlist",
                Some(&playlist),
                Some("error"),
                "intern",
            );
        }
    }
}

/// Background task (restarted on panic by `run_restarting`).
pub async fn run(state: Arc<AppState>) {
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(TICK_SECS));
    loop {
        iv.tick().await;
        tick(&state, chrono::Utc::now(), clock_trust::clock_state());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_only_inside_catch_up_window_and_once() {
        let e = 1_000;
        assert_eq!(due(&[e], e - 1, None), None, "not yet");
        assert_eq!(due(&[e], e, None), Some(e));
        assert_eq!(due(&[e], e + CATCH_UP_SECS - 1, None), Some(e));
        assert_eq!(due(&[e], e + CATCH_UP_SECS, None), None, "missed");
        assert_eq!(due(&[e], e + 5, Some(e)), None, "already done");
        assert_eq!(due(&[e, e + 7 * 86_400], e + 5, None), Some(e));
        assert_eq!(due(&[], e, None), None);
    }

    /// Friday 2026-11-06 with the default settings: Dhuhr + 60 min.
    fn friday_epoch(state: &AppState) -> i64 {
        let s = state.settings.read().clone();
        let now = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 11, 6, 12, 0, 0).unwrap();
        friday_playlist_epochs_at(&s, now)[0]
    }

    fn at(epoch: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(epoch, 0).unwrap()
    }

    #[test]
    fn tick_switches_to_the_friday_playlist_once_and_marks_it() {
        let (state, _rx) = crate::test_support::test_state();
        db::try_insert_playlist(&state.db, "nasheed", "Nasheed", "").unwrap();
        db::kv_set(&state.db, "ambient_source", "radio:srf1");
        let e = friday_epoch(&state);

        tick(&state, at(e - 1), ClockState::Synced);
        assert_eq!(
            db::kv_get(&state.db, "ambient_source").as_deref(),
            Some("radio:srf1")
        );

        tick(&state, at(e + 2), ClockState::Untrusted);
        assert_eq!(
            db::kv_get(&state.db, "ambient_source").as_deref(),
            Some("radio:srf1"),
            "perhaps not Friday at all"
        );

        tick(&state, at(e + 3), ClockState::Trusted);
        assert_eq!(
            db::kv_get(&state.db, "ambient_source").as_deref(),
            Some("nasheed")
        );
        assert_eq!(
            db::kv_get(&state.db, playback::KV_FRIDAY).as_deref(),
            Some("nasheed")
        );

        // The user switches back -> no second switch for this occurrence.
        playback::switch_source(&state, "radio:srf1", "manual").unwrap();
        assert_eq!(
            db::kv_get(&state.db, playback::KV_FRIDAY).as_deref(),
            Some("")
        );
        tick(&state, at(e + 30), ClockState::Synced);
        assert_eq!(
            db::kv_get(&state.db, "ambient_source").as_deref(),
            Some("radio:srf1")
        );
    }

    #[test]
    fn missing_playlist_is_logged_once_and_source_stays() {
        let (state, _rx) = crate::test_support::test_state();
        db::kv_set(&state.db, "ambient_source", "radio:srf1");
        let e = friday_epoch(&state);
        tick(&state, at(e + 3), ClockState::Synced);
        tick(&state, at(e + 20), ClockState::Synced);
        assert_eq!(
            db::kv_get(&state.db, "ambient_source").as_deref(),
            Some("radio:srf1")
        );
        assert_eq!(db::kv_get(&state.db, KV_DONE), Some(e.to_string()));
        assert_eq!(db::kv_get(&state.db, playback::KV_FRIDAY), None);
    }
}
