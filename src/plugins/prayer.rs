//! Prayer times: the call to prayer with the salawat after it, the Friday programme and the times for
//! the wall displays.
//!
//! The audio engine computes nothing here: it asks for the list of announcements and plays them on
//! time in its own thread, even if everything else hangs.

use std::sync::Arc;

use axum::Router;
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use parking_lot::Mutex;

use super::{Backup, Plugin, Task};
use crate::announce::{Announcement, Sound};
use crate::audio::Record;
use crate::config::Settings;
use crate::problems::Report;
use crate::AppState;

mod api;
mod friday;
mod problems;
mod schedule;
mod solar;
mod times;

#[cfg(test)]
pub(crate) use times::compute_for_settings;

#[derive(Default)]
pub(crate) struct Prayer {
    /// How the last call to prayer went.
    last: Mutex<Option<Record>>,
}

impl Plugin for Prayer {
    fn id(&self) -> &'static str {
        "prayer"
    }

    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        *self.last.lock() = problems::stored(&state.db);
    }

    fn routes(self: Arc<Self>, _: &Arc<AppState>) -> Router<Arc<AppState>> {
        api::router()
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let state = state.clone();
        vec![Task::new("friday-playlist", move || {
            friday::run(state.clone())
        })]
    }

    /// How the last call to prayer went on this device says nothing about another day or device.
    fn backup(&self) -> Backup {
        Backup {
            private: vec![problems::KV_LAST],
            ..Backup::default()
        }
    }

    fn sounds(&self) -> &'static [Sound] {
        schedule::SOUNDS
    }

    fn announcements(&self, s: &Settings, now: DateTime<Utc>) -> Vec<Announcement> {
        schedule::audio_events_at(s, now)
    }

    fn announced(&self, state: &AppState, record: &Record) {
        problems::record(&state.db, &mut self.last.lock(), record.clone());
    }

    fn report(&self, state: &AppState, now: DateTime<Utc>) -> Report {
        problems::report(state, self.last.lock().clone(), now)
    }

    fn time_of(&self, s: &Settings, date: NaiveDate, name: &str) -> Option<DateTime<Tz>> {
        let day = times::compute_for_settings(date, s)?;
        (name == crate::announce::FAJR).then_some(day.fajr)
    }

    fn busy_until(&self, state: &AppState, now: DateTime<Utc>, margin: i64) -> Option<String> {
        schedule::busy_until(state, now, margin)
    }
}

#[cfg(test)]
mod tests {
    use crate::announce;
    use crate::test_support::{request, TestApp};
    use crate::{plugins::Plugins, update};
    use axum::http::{Method, StatusCode};
    use chrono::{Duration, Utc};
    use serde_json::json;

    /// Switched off: nothing plays, nothing waits for it
    /// and nobody is told about it. The place and its time zone stay.
    #[tokio::test]
    async fn off_means_no_call_no_times_and_no_warning() {
        let on = TestApp::new();
        let off = TestApp::without_plugins();
        let now = Utc::now();
        for app in [&on, &off] {
            app.state.settings.write().timezone = "Europe/Zurich".into();
        }
        let list = |p: &Plugins, app: &TestApp| p.announcements(&app.state.settings.read(), now);
        let next = list(&on.state.plugins, &on)
            .into_iter()
            .find(|a| a.epoch > now.timestamp())
            .expect("a call today or tomorrow");
        let margin = next.epoch - now.timestamp() + Duration::minutes(5).num_seconds();
        assert!(on.state.plugins.busy_until(&on.state, margin).is_some());

        let plugins = &off.state.plugins;
        assert!(list(plugins, &off).is_empty() && plugins.sounds().is_empty());
        assert_eq!(plugins.busy_until(&off.state, margin), None);
        assert_eq!(plugins.busy_until(&off.state, update::INSTALL_MARGIN), None);
        assert!(!announce::due(&off.state, margin));
        let report = plugins.report(&off.state, now);
        assert!(report.unheard.is_none());
        assert!(report.causes.is_empty() && report.missed.is_empty());

        for (method, path) in [
            (Method::GET, "/api/today"),
            (Method::POST, "/api/test/fajr"),
            (Method::GET, "/api/v1/start/methods"),
            (Method::GET, "/api/v1/start/sound"),
            (Method::GET, "/api/v1/start/times"),
        ] {
            let (status, _) = request(&off.router, method, path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        let (_, audio) = request(&off.router, Method::GET, "/api/audio", None).await;
        assert_eq!(audio["events"], json!([]));
        let (_, time) = request(&off.router, Method::GET, "/api/time?zone=true", None).await;
        assert_eq!(time["timezone"], "Europe/Zurich");
        let (_, time) = request(&off.router, Method::GET, "/api/time", None).await;
        assert!(time.get("timezone").is_none());
        let (status, _) = request(&off.router, Method::POST, "/api/stop", None).await;
        assert_eq!(status, StatusCode::OK, "the player stops with it too");
    }

    /// Between a call and the salawat nothing plays, but a restart has to wait.
    #[tokio::test]
    async fn a_restart_waits_for_the_salawat_too() {
        let app = TestApp::new();
        app.state.settings.write().latitude = 0.0;
        app.state.settings.write().longitude = 0.0;
        let plugins = &app.state.plugins;
        assert_eq!(plugins.busy_until(&app.state, 0), None);
        app.state.now_playing.write().event_next = Some(announce::SALAWAT.into());
        assert!(plugins.busy_until(&app.state, 0).is_some());
        app.state.now_playing.write().event_next = None;
        assert_eq!(plugins.busy_until(&app.state, 0), None);
    }
}
