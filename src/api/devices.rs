//! `/api/v1/devices`: what is set up ([`crate::setup`]), add and remove.
//!
//! Plugins register the addresses of their own devices.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;

use crate::error::AppError;
use crate::lights::hub::explain;
use crate::setup::{self, Setup};
use crate::{lights, AppState};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/devices", get(list))
        .route("/api/v1/devices/pairing", get(pairing).delete(cancel))
        .route("/api/v1/devices/{device}", post(unknown).delete(unknown))
}

/// Which optional devices exist here.
pub(super) async fn set_up(state: &AppState) -> Setup {
    setup::refresh(state).await.without(state.plugins.off())
}

async fn list(State(state): State<Arc<AppState>>) -> Json<Setup> {
    Json(set_up(&state).await)
}

/// Every device has an address of its own, registered by its plugin. What reaches this one is not
/// a device, or its plugin is off.
async fn unknown() -> AppError {
    AppError::NotFound("unknown device".into())
}

/// `{hub, state, error, left, address}` from the light daemon.
async fn pairing(State(state): State<Arc<AppState>>) -> Result<impl IntoResponse, AppError> {
    let json = lights::pair_status(&state).await.map_err(explain)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], json))
}

async fn cancel(State(state): State<Arc<AppState>>) -> Result<StatusCode, AppError> {
    lights::pair_cancel(&state).await.map_err(explain)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};

    async fn devices(app: &TestApp) -> Value {
        let (s, b) = request(&app.router, Method::GET, "/api/v1/devices", None).await;
        assert_eq!(s, StatusCode::OK);
        b
    }

    #[tokio::test]
    async fn empty_device_has_nothing_and_reports_nothing() {
        let app = TestApp::new();
        assert_eq!(
            devices(&app).await,
            json!({"desk": false, "displays": false, "hue": false, "ikea": false,
                   "speaker": false, "sunrise": false})
        );
        for (path, empty) in [
            ("/api/v1/lights/devices", json!([])),
            ("/api/v1/lights", json!({})),
            (
                "/api/v1/motion",
                json!({"last_motion": null, "sensors": {}}),
            ),
            ("/api/v1/displays", json!([])),
            ("/api/v1/problems", json!([])),
        ] {
            let r = request(&app.router, Method::GET, path, None).await;
            assert_eq!(r, (StatusCode::OK, empty), "{path}");
        }
        // Once set up, the same outage is reported.
        crate::setup::update(&app.state.db, |s| s.hue = true);
        for path in ["/api/v1/lights/devices", "/api/v1/lights", "/api/v1/motion"] {
            let (s, _) = request(&app.router, Method::GET, path, None).await;
            assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        }
    }

    #[tokio::test]
    async fn sunrise_turn_on_and_remove() {
        let app = TestApp::new();
        let uri = "/api/v1/devices/sunrise";
        let (s, _) = request(&app.router, Method::POST, uri, Some(json!({}))).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(devices(&app).await["sunrise"], true);
        let (s, _) = request(&app.router, Method::DELETE, uri, None).await;
        assert_eq!(s, StatusCode::NO_CONTENT);
        assert_eq!(devices(&app).await["sunrise"], false);
    }

    /// The plugin is off: its device is neither shown nor can it be added, but it is remembered.
    #[tokio::test]
    async fn device_of_a_disabled_plugin_is_invisible() {
        let app = TestApp::without_plugins();
        crate::setup::update(&app.state.db, |s| s.sunrise = true);
        assert_eq!(devices(&app).await["sunrise"], false);
        for m in [Method::POST, Method::DELETE] {
            let r = request(&app.router, m, "/api/v1/devices/sunrise", Some(json!({}))).await;
            assert_eq!(r.0, StatusCode::NOT_FOUND);
        }
        assert!(crate::setup::get(&app.state.db).sunrise);
    }

    #[tokio::test]
    async fn desk_appears_with_the_first_poll_of_its_routine() {
        let app = TestApp::new();
        let status = "/api/v1/automations/desk/status";
        request(&app.router, Method::GET, status, None).await;
        assert_eq!(
            devices(&app).await["desk"],
            false,
            "just looking does not count"
        );
        let poll = "/api/v1/automations/desk/trigger";
        request(&app.router, Method::GET, poll, None).await;
        assert_eq!(devices(&app).await["desk"], true);
        request(&app.router, Method::DELETE, "/api/v1/devices/desk", None).await;
        assert_eq!(devices(&app).await["desk"], false);
    }

    #[tokio::test]
    async fn display_appears_with_the_first_entry() {
        let app = TestApp::new();
        let list = json!([{"id": "a", "name": "A", "host": "127.0.0.1", "room": "Den"}]);
        let uri = "/api/v1/displays";
        let (s, b) = request(&app.router, Method::PUT, uri, Some(list)).await;
        assert_eq!((s, &b[0]["room"]), (StatusCode::OK, &json!("Den")));
        assert_eq!(devices(&app).await["displays"], true);
        request(&app.router, Method::PUT, uri, Some(json!([]))).await;
        assert_eq!(devices(&app).await["displays"], false);
    }

    #[tokio::test]
    async fn rejects_invalid_input() {
        let app = TestApp::new();
        for (uri, body, want) in [
            ("ikea", json!({"address": "8.8.8.8"}), 400),
            ("ikea", json!({"address": "192.168.1.2\nforget hue"}), 400),
            ("hue", json!({"address": "192.168.1."}), 400),
            ("zigbee", json!({}), 404),
        ] {
            let uri = format!("/api/v1/devices/{uri}");
            let (s, b) = request(&app.router, Method::POST, &uri, Some(body)).await;
            assert_eq!(s, want, "{uri}");
            if want == 400 {
                assert_eq!(b["error"]["code"], "address_home", "{b}");
            }
        }
    }
}
