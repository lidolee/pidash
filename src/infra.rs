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
    /// Status reports of the audio engine.
    pub audio_status: Arc<crate::audio::AudioStatus>,
    /// Most recently detected problems (`GET /api/v1/problems`).
    pub problems: crate::problems::Shared,
    /// State of the browser extension on the screens.
    pub extensions: Arc<crate::login::Extensions>,
    /// Socket of the lamp service.
    pub lamp_socket: std::path::PathBuf,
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
            audio_status: Arc::default(),
            problems: Default::default(),
            extensions: Arc::default(),
            lamp_socket: Default::default(),
        }
    }
}

impl Default for Infra {
    fn default() -> Self {
        Self::new()
    }
}
