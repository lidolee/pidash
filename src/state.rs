//! Shared application state: [`AppState`] (used by web server, background tasks and handlers)
//! and the live snapshot of the volumes ([`AudioSnapshot`]).

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use tokio::sync::broadcast;

use crate::config::Settings;
use crate::{announce, audio, bus, db, infra, plugins};

/// Live snapshot of the volumes, pushed to open pages (server-sent events). `master` = engine
/// gain (settings), `bt_*` = real level of the Bluetooth speaker (Snapcast client `geb-bt`),
/// `bt_ok` = snapserver reachable. Every change, wherever it comes from, is sent exactly once.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct AudioSnapshot {
    pub master: u8,
    pub bt_percent: u8,
    pub bt_muted: bool,
    pub bt_ok: bool,
}

pub struct AppState {
    pub settings: Arc<RwLock<Settings>>,
    pub audio: audio::AudioHandle,
    pub plugins: plugins::Plugins,
    /// Where the sound goes: speaker, level, delay.
    pub(crate) output: Arc<dyn crate::output::Output>,
    // One-off test event (test adhan). The engine and /api/audio read it, so the test plays in
    // sync on Bluetooth and in all browsers.
    pub test_event: Arc<RwLock<Option<announce::Announcement>>>,
    // Data store (playlists, tracks, ambient state) and the resolved ambient plan that the
    // engine reads.
    pub db: db::Db,
    pub plan: Arc<RwLock<audio::AmbientPlan>>,
    // Current ambient track and pause state (written by the engine, read by the player).
    pub now_playing: audio::NowShared,
    // Groups with a blink signal in progress (coalesces duplicate calls).
    pub blinking: crate::lights::blinking::Blinking,
    // Live volume: last known state and broadcast to SSE subscribers. Written by the snapserver
    // watcher and when saving the settings.
    pub audio_state: RwLock<AudioSnapshot>,
    pub audio_tx: broadcast::Sender<AudioSnapshot>,
    // Last volume command issued by PiDash itself (actor and time). The snapserver watcher
    // attributes a level change observed shortly afterwards to this actor instead of
    // `external`.
    pub last_vol_cmd: Mutex<Option<(&'static str, std::time::Instant)>>,
    // Cross-cutting parts (live push bus, engine heartbeat, rate limit, request policy). One
    // field on purpose, so that new parts do not touch the struct literals in main and
    // test_support; see `infra`.
    pub infra: infra::Infra,
}

impl AppState {
    /// Tells all open pages (SSE `event: playlists`) that playlists, tracks, the ambient source
    /// or modes have changed; the clients then reload them. `reason` is a short fixed text for
    /// diagnostics. Cheap, and a no-op without subscribers: any handler or background task may
    /// call it.
    pub fn notify_playlists_changed(&self, reason: &'static str) {
        self.infra.live.publish(bus::LiveEvent::Playlists(reason));
    }

    /// Changes the live volume and pushes it if it is different now. Returns the state before. Sent
    /// while the lock is held (which never waits): otherwise a page could get two changes in the
    /// wrong order and keep the older one.
    fn change_audio(&self, change: impl FnOnce(&mut AudioSnapshot)) -> AudioSnapshot {
        let mut now = self.audio_state.write();
        let before = now.clone();
        change(&mut now);
        if *now != before {
            let _ = self.audio_tx.send(now.clone());
        }
        before
    }

    /// Updates the master volume (engine gain) and pushes a change.
    pub fn set_master(&self, percent: u8) {
        self.change_audio(|s| s.master = percent);
    }

    /// Notes that PiDash itself is about to change the volume, so that the snapserver
    /// observation that follows is attributed to the right actor.
    pub fn note_vol_cmd(&self, actor: &'static str) {
        *self.last_vol_cmd.lock() = Some((actor, std::time::Instant::now()));
    }

    /// Updates the Bluetooth level (Snapcast `geb-bt`) and pushes a change.
    pub fn set_bt(&self, percent: u8, muted: bool, ok: bool) {
        let before = self.change_audio(|s| {
            (s.bt_percent, s.bt_muted, s.bt_ok) = (percent, muted, ok);
        });
        // Only a change of a known level or mute is an observed action for the audit log. The
        // first measurement (bt_ok: false -> true) is the initial state, and a mere change of
        // reachability is no action either.
        let changed = (before.bt_percent, before.bt_muted) != (percent, muted);
        if ok && before.bt_ok && changed && !crate::output::duck::caused(percent, muted) {
            // If PiDash caused this change itself (dashboard, Stream Deck), use the real
            // actor, otherwise `external` (another device such as the Snapcast app). The
            // note is not consumed: while the slider is dragged, several observations
            // closely follow several own commands.
            let actor = match *self.last_vol_cmd.lock() {
                Some((a, t)) if t.elapsed().as_secs() < 2 => a,
                _ => "external",
            };
            let detail = if muted {
                format!("{percent}% · muted")
            } else {
                format!("{percent}%")
            };
            db::log_volume(&self.db, actor, &detail);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestApp;

    #[tokio::test]
    async fn notify_playlists_changed_reaches_subscribers() {
        let app = TestApp::new();
        let mut rx = app.state.infra.live.subscribe();
        app.state.notify_playlists_changed("test_reason");
        assert_eq!(
            rx.recv().await.unwrap(),
            bus::LiveEvent::Playlists("test_reason")
        );
    }

    /// Dragging the slider: many observations, one history entry (the last level).
    #[test]
    fn dragging_the_volume_slider_is_one_entry() {
        let (state, _rx) = crate::test_support::test_state();
        let log = |s: &AppState| {
            let mut l: Vec<_> = db::list_events(&s.db, 50, None, None)
                .into_iter()
                .map(|e| (e.actor, e.detail.unwrap_or_default()))
                .collect();
            l.reverse();
            l
        };
        let e = |a: &str, d: &str| (a.to_string(), d.to_string());
        state.set_bt(10, false, true); // initial state, not an action
        state.note_vol_cmd("manual");
        for p in [20, 30, 40] {
            state.set_bt(p, false, true);
        }
        assert_eq!(log(&state), [e("manual", "40%")]);
        // Another actor: a separate entry.
        *state.last_vol_cmd.lock() = None;
        state.set_bt(50, false, true);
        assert_eq!(log(&state), [e("manual", "40%"), e("external", "50%")]);
    }

    /// Lowering the volume for the call to prayer and back is not in the history, the user is.
    #[test]
    fn level_from_the_call_to_prayer_is_not_in_the_history() {
        let (state, _rx) = crate::test_support::test_state();
        state.set_bt(43, false, true);
        crate::output::duck::note(70, false);
        state.set_bt(70, false, true);
        let count = || db::list_events(&state.db, 50, None, None).len();
        assert_eq!(count(), 0);
        state.set_bt(55, false, true);
        assert_eq!(count(), 1);
    }

    #[test]
    fn notify_playlists_changed_without_subscribers_is_a_noop() {
        let (state, _rx) = crate::test_support::test_state();
        state.notify_playlists_changed("nobody_listens"); // must not panic
    }

    /// The last thing a page hears is the state that holds.
    #[test]
    fn simultaneous_changes_arrive_in_their_order() {
        let (state, _audio) = crate::test_support::test_state();
        for round in 0..300u16 {
            let mut rx = state.audio_tx.subscribe();
            let (a, b) = (1 + (round % 90) as u8, 2 + (round % 90) as u8);
            std::thread::scope(|s| {
                s.spawn(|| state.set_master(a));
                s.spawn(|| state.set_bt(b, false, true));
            });
            let last = std::iter::from_fn(|| rx.try_recv().ok()).last().unwrap();
            assert_eq!(last, *state.audio_state.read());
        }
    }
}
