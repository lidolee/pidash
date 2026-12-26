//! Operational state in [`crate::AppState`]: everything that belongs to no particular domain
//! but is needed by several layers.
//!
//! `AppState` is built as a struct literal in several places (`main`, `test_support`). Bundled
//! into one field, a new component only changes this file.

use std::sync::Arc;

use crate::bus::LiveHub;
use crate::health::Heartbeat;
use crate::request::RequestPolicy;

/// Bundled operational state (see the module documentation).
pub struct Infra {
    pub live: LiveHub,
    /// Live progress of fetching tracks (SSE `download`, GET snapshot).
    pub downloads: Arc<crate::dl_progress::DownloadTracker>,
    pub engine_beat: Arc<Heartbeat>,
    pub policy: Arc<RequestPolicy>,
    /// Access to Google Calendar.
    pub google: Arc<crate::google::Google>,
    /// Connecting a Bluetooth speaker.
    pub(crate) bluetooth: Arc<crate::bluetooth::Bluetooth>,
    /// Status reports of the audio engine.
    pub audio_status: Arc<crate::audio::AudioStatus>,
    /// The sleep timer.
    pub sleep: crate::player::SleepTimer,
    /// Most recently detected problems (`GET /api/v1/problems`).
    pub problems: crate::problems::Shared,
    /// State of the browser extension on the screens.
    pub extensions: Arc<crate::login::Extensions>,
    /// Held while the settings are saved and taken over, so that file and memory agree.
    pub settings_change: tokio::sync::Mutex<()>,
    /// Held between reading the level of the speaker and setting the new one.
    pub level_change: tokio::sync::Mutex<()>,
    /// Socket of the lamp service.
    pub lamp_socket: std::path::PathBuf,
    /// How far the system clock can be trusted, for the routes.
    pub clock: fn() -> crate::clock_trust::ClockState,
}

impl Infra {
    /// Deterministic defaults without access to the environment: open policy, empty bus. Used
    /// by the tests.
    pub fn new() -> Self {
        Self::with_policy(RequestPolicy::default())
    }

    /// Like [`Infra::new`], but with the policy and Google client from the process environment.
    /// Only called by `main`.
    pub fn from_env() -> Self {
        Self {
            google: Arc::new(crate::google::Google::from_env()),
            lamp_socket: crate::env_config::global().dirigera_socket().into(),
            clock: crate::clock_trust::clock_state,
            ..Self::with_policy(RequestPolicy::from_env())
        }
    }

    /// With an explicit policy (tests of the full router).
    pub fn with_policy(policy: RequestPolicy) -> Self {
        Self {
            live: LiveHub::new(),
            downloads: Arc::new(crate::dl_progress::DownloadTracker::new()),
            engine_beat: Arc::new(Heartbeat::new()),
            policy: Arc::new(policy),
            google: Arc::new(crate::google::Google::new(None)),
            bluetooth: Arc::default(),
            audio_status: Arc::default(),
            sleep: Default::default(),
            problems: Default::default(),
            extensions: Arc::default(),
            settings_change: Default::default(),
            level_change: Default::default(),
            lamp_socket: Default::default(),
            // The machines that run the tests have no clock that was ever checked.
            clock: || crate::clock_trust::ClockState::Trusted,
        }
    }
}

impl Default for Infra {
    fn default() -> Self {
        Self::new()
    }
}
