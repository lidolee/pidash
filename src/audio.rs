//! Native, synchronized audio engine (rodio on ALSA/PipeWire).
//!
//! The hub is headless: no browser on it produces sound. This engine plays the ambient music and
//! the announcements itself and sends them to the default ALSA device (on the Pi: PipeWire, then
//! Bluetooth).
//!
//! Everything refers to the system clock, which browsers follow through /api/time. Snapcast handles
//! per-client latency (Bluetooth buffering and the like), so all speakers share one timeline.
//!
//! rodio's `OutputStream` and `Sink` are `!Send`, so everything lives in one thread. PipeWire is
//! the ALSA default, which keeps the stream open across Bluetooth reconnects because PipeWire
//! reroutes. If PipeWire itself restarts, the stream dies; `engine::output` detects that and
//! reopens it.

mod calibration;
#[cfg(feature = "audio")]
mod chime;
mod command;
mod conf;
mod plan;
mod state;
pub mod stopped;

// ---------------------------------------------------------------------------
// Pure decision logic. It builds and is testable WITHOUT the "audio" feature; the engine loop only
// calls these functions and applies the results to rodio. Times are seconds (f64): wall clock
// (`unix_now`) for announcements, MONOTONIC (`Instant`) for backoff and watchdogs, because an NTP
// correction must not shift retry windows.
// ---------------------------------------------------------------------------
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
mod begun;
mod broken;
mod events;
mod health;
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
mod lineup;
// Loudness leveling: pure signal processing, used by the engine.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
mod leveled;
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
mod leveler;
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
mod limiter;
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
mod output;
mod queue;
mod radio;
mod wait;

// Everything that needs rodio/ALSA is behind this one switch.
#[cfg(feature = "audio")]
mod engine;

use std::sync::Arc;

use parking_lot::RwLock;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

#[cfg(feature = "audio")]
use self::engine::engine_thread;
use crate::announce::Announcement;
use crate::config::Settings;
use crate::plugins::Plugins;

use crate::media::feed::Feeds;

/// How the engine opens the device it plays into. An [`crate::output::Output`] chooses it.
#[cfg(feature = "audio")]
pub(crate) use self::engine::output::Opener;
/// Without the engine there is nothing to open.
#[cfg(not(feature = "audio"))]
#[derive(Clone)]
pub(crate) struct Opener(&'static str);

#[cfg(not(feature = "audio"))]
impl Opener {
    /// A way out by name only.
    pub(crate) fn silent(name: &'static str) -> Self {
        Self(name)
    }

    /// Which way out this would be.
    pub(crate) fn name(&self) -> &'static str {
        self.0
    }
}

/// Into the default device of the system (PipeWire).
pub(crate) fn device_opener() -> Opener {
    #[cfg(feature = "audio")]
    return self::engine::output::device();
    #[cfg(not(feature = "audio"))]
    Opener::silent("device")
}

/// What an [`Opener`] plays: the sound of the engine, to be pulled by the device.
#[cfg(feature = "audio")]
pub(crate) use self::engine::output::Queues;

pub use self::calibration::CALIBRATION_SECS;
#[cfg(test)]
pub(crate) use self::command::detached_handle;
pub use self::command::{AudioCmd, AudioHandle};
pub use self::conf::{conf, first_speaker, mac};
pub use self::health::{AudioStatus, Fault, Outcome, Record};
pub use self::plan::{
    local_file, loudness_gain, media_dir, rebuild_plan, try_has_file, try_rebuild_plan,
    try_rebuild_plan_for, FAVORITES_SOURCE,
};
#[cfg(test)]
pub use self::state::UpNext;
pub use self::state::{AmbientPlan, NowPlaying, NowShared};

/// Starts the audio engine. Returns a clonable command handle and, with the "audio" feature, the
/// engine thread's JoinHandle. `main` supervises that thread: if it panics, the process exits and
/// systemd restarts it. Without the feature a silent thread only drains the commands, and there is
/// nothing to supervise.
///
/// The engine calls `beat.beat()` on EVERY loop iteration, so `/healthz` and the systemd watchdog
/// notice a hung engine. The heartbeat is passed in because the `AppState` does not exist yet when
/// the engine starts.
// A struct bundling the engine's shared handles would have only one caller (main) and add no
// clarity.
#[allow(clippy::too_many_arguments)]
pub fn spawn_with_heartbeat(
    plugins: Plugins,
    settings: Arc<RwLock<Settings>>,
    test_event: Arc<RwLock<Option<Announcement>>>,
    plan: Arc<RwLock<AmbientPlan>>,
    duck_tx: UnboundedSender<bool>,
    now: NowShared,
    beat: Arc<crate::health::Heartbeat>,
    initial: Vec<AudioCmd>,
    feeds: Feeds,
    opener: Opener,
    status: Arc<AudioStatus>,
) -> (AudioHandle, Option<std::thread::JoinHandle<()>>) {
    let (tx, rx) = unbounded_channel::<AudioCmd>();
    // Initial commands (such as resuming playback) are queued BEFORE the engine thread runs, so its
    // first iteration handles them before filling the sink. Otherwise another track would briefly
    // start playing.
    for c in initial {
        let _ = tx.send(c);
    }

    #[cfg(feature = "audio")]
    let join = Some(engine_thread(
        rx, plugins, settings, test_event, plan, duck_tx, now, beat, feeds, opener, status,
    ));

    #[cfg(not(feature = "audio"))]
    let join = {
        // Without audio there is no engine loop and no heartbeat; health reports that as
        // `NoSignal`, not as a hang.
        let _ = (
            plugins, settings, test_event, plan, duck_tx, now, beat, feeds, opener, status,
        );
        std::thread::spawn(move || {
            let mut rx = rx;
            while rx.blocking_recv().is_some() { /* audio disabled */ }
        });
        None
    };

    (AudioHandle { tx }, join)
}
