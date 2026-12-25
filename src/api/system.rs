//! Settings and stop, plus what the submodules bring: audio schedule, server time, search for
//! places ([`dashboard`]) and the system resources ([`sysinfo`]).

mod dashboard;
mod sysinfo;

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use serde_json::{Map, Value};

use super::shared::{declared_actor, ActorParam, JsonBody};
use crate::config::Settings;
use crate::error::AppError;
use crate::{db, AppState};

use dashboard::{api_audio, api_geocode, api_time};
use sysinfo::api_system;

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route(
            "/api/settings",
            get(api_get_settings)
                .post(api_post_settings)
                .patch(api_patch_settings),
        )
        .route("/api/v1/geocode", get(api_geocode))
        .route("/api/audio", get(api_audio))
        .route("/api/time", get(api_time))
        .route("/api/stop", post(api_stop))
        // Live system resources (CPU, memory, disk, temperature, IP) for the "System" settings.
        .route("/api/v1/system", get(api_system))
}

async fn api_get_settings(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let s = { state.settings.read().clone() };
    Json(s)
}

async fn api_post_settings(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(new): JsonBody<Settings>,
) -> Result<impl IntoResponse, AppError> {
    change_settings(state, declared_actor(&ap), |_| Ok(new)).await
}

/// Only the named fields. Unlike a client that reads everything, changes a field and sends all of
/// it back, this never undoes what another device saves at the same moment.
async fn api_patch_settings(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(fields): JsonBody<Map<String, Value>>,
) -> Result<impl IntoResponse, AppError> {
    change_settings(state, declared_actor(&ap), |now| with(now, fields)).await
}

/// `now` with other values for `fields`.
fn with(now: &Settings, fields: Map<String, Value>) -> serde_json::Result<Settings> {
    let mut all = serde_json::to_value(now)?;
    for (name, value) in fields {
        all[name] = value;
    }
    serde_json::from_value(all)
}

/// `change` makes the new settings out of those that apply when it is its turn.
async fn change_settings(
    state: Arc<AppState>,
    actor: &'static str,
    change: impl FnOnce(&Settings) -> serde_json::Result<Settings> + Send + 'static,
) -> Result<impl IntoResponse, AppError> {
    // A task of its own: a browser that hangs up in between must not leave the file saved and
    // the running service on the old values.
    tokio::spawn(async move { apply_settings(&state, change, actor).await })
        .await
        .map_err(|e| AppError::ServerError(format!("Save task aborted: {e}")))??;
    Ok((StatusCode::OK, "saved"))
}

/// Saves the new settings and lets the running service use them. One change at a time.
async fn apply_settings(
    state: &AppState,
    change: impl FnOnce(&Settings) -> serde_json::Result<Settings>,
    actor: &str,
) -> Result<(), AppError> {
    let _turn = state.infra.settings_change.lock().await;
    let new = change(&state.settings.read()).map_err(|e| AppError::BadRequest(e.to_string()))?;
    // ONE validation for all fields (coordinates, angles, offsets, allowlists, time zone), so
    // that nothing invalid reaches the file or the scheduler. It also caps the volume at 100.
    let new = new
        .validate()
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
    // The atomic write (to /boot/firmware) blocks, so keep it off the async runtime.
    let to_save = new.clone();
    tokio::task::spawn_blocking(move || Settings::save(&to_save))
        .await
        .map_err(|e| AppError::ServerError(format!("Save task aborted: {e}")))?
        .map_err(|e| AppError::ServerError(format!("Could not save settings: {e}")))?;

    // The audio engine reads volume and output from the settings on every tick, so storing
    // them below is enough.
    let master = new.volume_percent;
    let changed = {
        let new = new.into_inner();
        let old = std::mem::replace(&mut *state.settings.write(), new.clone());
        old != new
    };
    // Also push the master volume to open settings pages at once.
    state.set_master(master);

    if changed {
        // Do not leave "no town is set" standing until the next regular check.
        state.infra.audio_status.changed.notify_one();
        db::log_event(
            &state.db,
            actor,
            "settings",
            "saved",
            None,
            Some("ok"),
            "intern",
        );
    }
    Ok(())
}

async fn api_stop(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    *state.test_event.write() = None; // cancel a test (engine and browsers)
    state.audio.stop();
    (StatusCode::OK, "stopped")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // ---------------- api_post_settings ----------------

    #[tokio::test]
    async fn post_settings_rejects_invalid_values_and_changes_nothing() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let app = TestApp::new();
        let before = app.state.settings.read().clone();
        let bad = [
            json!({"friday_after_dhuhr_minutes": i64::MAX}),
            json!({"adj_fajr": 100000}),
            json!({"latitude": 91.0}),
            json!({"longitude": -181.0}),
            json!({"fajr_angle": 31.0}),
            json!({"isha_angle": -1.0}),
            json!({"madhab": "maliki"}),
            json!({"timezone": "Mars/Base"}),
        ];
        for body in bad {
            let (status, resp) = request(
                &app.router,
                Method::POST,
                "/api/settings",
                Some(body.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {resp}");
        }
        for body in [
            json!({"latitude": 91.0}),
            json!({"adj_asr": "x"}),
            json!([]),
        ] {
            let patch = Some(body.clone());
            let (status, _) = request(&app.router, Method::PATCH, "/api/settings", patch).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }
        assert_eq!(*app.state.settings.read(), before, "state unchanged");
    }

    #[tokio::test]
    async fn valid_post_settings_are_saved_and_applied() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/pidash.toml");
        // The only test that sets PIDASH_CONFIG (all others use explicit paths).
        std::env::set_var("PIDASH_CONFIG", &path);
        let app = TestApp::new();
        let (status, _) = request(
            &app.router,
            Method::POST,
            "/api/settings",
            Some(json!({"volume_percent": 250, "adj_fajr": 5, "madhab": "Hanafi"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let s = app.state.settings.read().clone();
        assert_eq!(s.volume_percent, 100, "volume capped");
        assert_eq!(s.adj_fajr, 5);
        assert_eq!(s.madhab, "hanafi");
        let check = app.state.infra.audio_status.changed.notified();
        let soon = std::time::Duration::from_secs(5);
        assert!(
            tokio::time::timeout(soon, check).await.is_ok(),
            "problems are checked again"
        );
        let on_disk = std::fs::read_to_string(&path).expect("file at the new location");
        assert!(on_disk.contains("adj_fajr = 5"));

        // Of requests that come together, one wins in the file and in the service; also if the
        // browser hangs up while they are being saved.
        let post = |adj: i32| {
            let body = Some(json!({"adj_fajr": adj}));
            request(&app.router, Method::POST, "/api/settings", body)
        };
        let turn = app.state.infra.settings_change.lock().await;
        let hang_up = std::time::Duration::from_millis(100);
        let posts = async { tokio::join!(post(6), post(7), post(8)) };
        assert!(tokio::time::timeout(hang_up, posts).await.is_err());
        drop(turn);
        // The change after it waits for those before it.
        let turn = app.state.infra.settings_change.lock();
        drop(tokio::time::timeout(soon, turn).await.expect("saved"));
        let (now, saved) = (
            app.state.settings.read().adj_fajr,
            Settings::load().adj_fajr,
        );
        assert_eq!(now, saved);
        assert!((6..=8).contains(&now), "{now}");

        // Two devices change different fields at the same time: both stay, and so does the rest.
        let before = app.state.settings.read().clone();
        let patch = |body| request(&app.router, Method::PATCH, "/api/settings", Some(body));
        let method = json!({"fajr_angle": 18.0, "isha_angle": 17.5});
        let (a, b) = tokio::join!(patch(method), patch(json!({"adj_asr": 9})));
        assert_eq!((a.0, b), (StatusCode::OK, (StatusCode::OK, json!("saved"))));
        let want = Settings {
            fajr_angle: 18.0,
            isha_angle: 17.5,
            adj_asr: 9,
            ..before
        };
        assert_eq!(*app.state.settings.read(), want);
        assert_eq!(Settings::load(), want);
    }

    #[tokio::test]
    async fn stop_clears_the_test_event() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let app = TestApp::new();
        *app.state.test_event.write() = Some(crate::announce::Announcement {
            epoch: db::now(),
            file: "adhan.mp3",
            label: "dhuhr".into(),
            then: None,
        });
        let (s, b) = request(&app.router, Method::POST, "/api/stop", None).await;
        assert_eq!((s, b), (StatusCode::OK, json!("stopped")));
        assert!(app.state.test_event.read().is_none());
    }

    #[tokio::test]
    async fn settings_validation_error_uses_the_common_envelope() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        let app = TestApp::new();
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/settings",
            Some(json!({"latitude": 91.0})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(
            b["error"]["message"], "Invalid value for latitude: 91 (allowed -90 to 90)",
            "{b}"
        );
    }
}
