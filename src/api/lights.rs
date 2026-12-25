//! Lights (through the light daemon): status and group actions; [`blink`] is the warning signal.

mod blink;

use std::sync::Arc;

use super::shared::{declared_actor, ActorParam, JsonBody};
use crate::error::AppError;
use crate::lights::{daemon_unreachable, or_empty};
use crate::{db, lights, AppState};
use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    Json,
};

/// Response to a simple group action (fields in alphabetical order).
#[derive(serde::Serialize)]
struct LightStateDto {
    group: String,
    state: String,
}

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/lights", get(api_lights_status))
        .route("/api/v1/lights/{group}/{action}", post(api_lights_action))
        .route("/api/v1/lights/devices", get(api_light_devices))
        .route("/api/v1/light-devices/{id}", post(api_light_device_set))
}

/// All devices (lights, plugs, sensors, switches). Passes on the daemon's reply, but only if
/// it is valid JSON; otherwise 503 instead of handing garbage to the UI.
async fn api_light_devices(State(state): State<Arc<AppState>>) -> Result<Response, AppError> {
    let j = or_empty(&state, lights::devices(&state).await, "[]")?;
    serde_json::from_str::<serde_json::Value>(&j).map_err(|_| daemon_unreachable())?;
    Ok(([(header::CONTENT_TYPE, "application/json")], j).into_response())
}

/// Validates a hub device id (line protocol!): 1–80 characters from [A-Za-z0-9_-].
fn valid_device_id(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// One change per call: `{"action":"on|off|toggle"}` | `{"level":1..100}` |
/// `{"temp":1000..10000}` (Kelvin) | `{"hue":0..360,"sat":0..1}`.
#[derive(serde::Deserialize)]
struct DeviceSetReq {
    action: Option<String>,
    level: Option<u8>,
    temp: Option<u32>,
    hue: Option<f64>,
    sat: Option<f64>,
}

/// Turns the body into the daemon command; the error text is for the 400.
fn device_cmd(b: &DeviceSetReq) -> Result<String, &'static str> {
    if let Some(a) = b.action.as_deref() {
        return match a {
            "on" | "off" | "toggle" => Ok(a.to_string()),
            _ => Err("action: on|off|toggle"),
        };
    }
    if let Some(l) = b.level {
        return if (1..=100).contains(&l) {
            Ok(format!("level {l}"))
        } else {
            Err("level: 1–100")
        };
    }
    if let Some(t) = b.temp {
        return if (1000..=10000).contains(&t) {
            Ok(format!("temp {t}"))
        } else {
            Err("temp: 1000–10000 K")
        };
    }
    match (b.hue, b.sat) {
        (Some(h), Some(s))
            if h.is_finite()
                && s.is_finite()
                && (0.0..=360.0).contains(&h)
                && (0.0..=1.0).contains(&s) =>
        {
            Ok(format!("color {h:.1} {s:.3}"))
        }
        (Some(_), Some(_)) => Err("hue 0–360, sat 0–1"),
        _ => Err("action, level, temp or hue+sat required"),
    }
}

async fn api_light_device_set(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<DeviceSetReq>,
) -> Result<Response, AppError> {
    if !valid_device_id(&id) {
        return Err(AppError::BadRequest("invalid device ID".into()));
    }
    let cmd = device_cmd(&b).map_err(|e| AppError::BadRequest(e.into()))?;
    match lights::device(&state, &id, &cmd).await {
        Ok(st) => {
            db::log_event(
                &state.db,
                declared_actor(&ap),
                "light",
                "device",
                Some(&format!("{id} {cmd}")),
                Some(&st),
                "intern",
            );
            Ok(Json(serde_json::json!({ "id": id, "result": st })).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

async fn api_lights_status(
    State(state): State<Arc<AppState>>,
) -> Result<impl IntoResponse, AppError> {
    let j = or_empty(&state, lights::status(&state).await, "{}")?;
    Ok(([(header::CONTENT_TYPE, "application/json")], j))
}

/// Validates the `{group}` path segment before it becomes part of a line protocol command
/// (`group {id} {action}\n`) to the daemon.
///
/// Allowed: 1–64 characters, including Unicode letters (hub group names). Rejected:
/// whitespace, control characters and `/`, each of which would be a command or argument
/// injection.
fn valid_group(g: &str) -> bool {
    let len = g.chars().count();
    (1..=64).contains(&len)
        && !g
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '/')
}

async fn api_lights_action(
    State(state): State<Arc<AppState>>,
    Path((group, action)): Path<(String, String)>,
    Query(bp): Query<blink::BlinkParams>,
    Query(ap): Query<ActorParam>,
) -> Result<Response, AppError> {
    use lights::LightAction::*;
    // Prevent line protocol injection: the group name is sent to the daemon separated by
    // spaces and terminated by `\n`. Check it before ANY use.
    if !valid_group(&group) {
        return Err(AppError::BadRequest("invalid group name".into()));
    }
    // Blinking is more than one command (timing and final state).
    if action == "blink" {
        return blink::blink(state, group, bp, declared_actor(&ap)).await;
    }
    let act = match action.as_str() {
        "toggle" => Toggle,
        "on" => On,
        "off" => Off,
        "up" => DimBy(10),
        "down" => DimBy(-10),
        _ => return Err(AppError::BadRequest("unknown action".into())),
    };
    let actor = declared_actor(&ap);
    match lights::group(&state, &group, act).await {
        Ok(st) => {
            db::log_event(
                &state.db,
                actor,
                "light",
                &action,
                Some(&group),
                Some(&st),
                "intern",
            );
            Ok(Json(LightStateDto { group, state: st }).into_response())
        }
        Err(e @ lights::LightError::Off) => Err(e.into()),
        Err(e) => {
            // Audit result by kind of error (daemon ERR or unreachable).
            let result = match &e {
                lights::LightError::Daemon(_) => "error",
                _ => "daemon n/a",
            };
            db::log_event(
                &state.db,
                actor,
                "light",
                &action,
                Some(&group),
                Some(result),
                "intern",
            );
            Err(e.into())
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_commands_are_validated() {
        let r = |j: serde_json::Value| super::device_cmd(&serde_json::from_value(j).unwrap());
        assert_eq!(r(serde_json::json!({"action":"toggle"})).unwrap(), "toggle");
        assert!(r(serde_json::json!({"action":"rm -rf"})).is_err());
        assert_eq!(r(serde_json::json!({"level":40})).unwrap(), "level 40");
        assert!(r(serde_json::json!({"level":0})).is_err());
        assert_eq!(r(serde_json::json!({"temp":2700})).unwrap(), "temp 2700");
        assert!(r(serde_json::json!({"temp":99})).is_err());
        assert_eq!(
            r(serde_json::json!({"hue":120,"sat":1})).unwrap(),
            "color 120.0 1.000"
        );
        assert!(r(serde_json::json!({"hue":400,"sat":1})).is_err());
        assert!(r(serde_json::json!({})).is_err());
        assert!(super::valid_device_id(
            "00000000-0000-4000-8000-000000000001_1"
        ));
        assert!(!super::valid_device_id("a b"));
        assert!(!super::valid_device_id("x\nstatus"));
        assert!(!super::valid_device_id(""));
    }

    use super::{valid_group, LightStateDto};
    use serde_json::json;

    #[test]
    fn light_state_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&LightStateDto {
                group: "ceiling".into(),
                state: "ON".into(),
            })
            .unwrap(),
            serde_json::to_string(&json!({ "group": "ceiling", "state": "ON" })).unwrap(),
        );
    }

    #[test]
    fn valid_group_accepts_and_rejects() {
        // Ordinary group names.
        assert!(valid_group("ceiling"));
        assert!(valid_group("spots"));
        // Whitespace (argument injection).
        assert!(!valid_group("ceiling motion"));
        // Newline and control characters (command injection; axum decodes %0A to \n).
        assert!(!valid_group("ceiling\nmotion"));
        assert!(!valid_group("a/b"));
        // Length 1..=64 characters.
        assert!(!valid_group(""));
        assert!(!valid_group(&"a".repeat(65)));
        assert!(valid_group(&"a".repeat(64)));
        // Unicode letters are allowed.
        assert!(valid_group("küche"));
        assert!(valid_group("séjour"));
    }

    // ---- HTTP tests against the real router ----
    //
    // No light daemon in tests: every request is `Unreachable` -> 503. `lights/service_tests.rs`
    // has the ones with a service.

    use crate::error::AppError;
    use crate::lights;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};

    #[tokio::test]
    async fn status_without_daemon_is_503_in_the_error_envelope() {
        let app = TestApp::new();
        crate::setup::update(&app.state.db, |s| s.ikea = true);
        let (s, b) = request(&app.router, Method::GET, "/api/v1/lights", None).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(b["error"]["message"], "Lights are offline");
        assert_eq!(b["error"]["code"], "lamps_offline");
    }

    #[tokio::test]
    async fn invalid_group_and_unknown_action_are_400() {
        let app = TestApp::new();
        // %20 = space: argument injection, rejected before any daemon access.
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/lights/ceiling%20motion/on",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(b["error"]["message"], "invalid group name");
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/lights/ceiling/dance",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(b["error"]["message"], "unknown action");
        // Rejected requests never reach the daemon, so there is no audit entry.
        assert!(crate::db::list_events(&app.state.db, 10, Some("light"), None).is_empty());
    }

    #[tokio::test]
    async fn action_without_daemon_is_503_and_logged() {
        let app = TestApp::new();
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/lights/ceiling/on?actor=manual",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(b["error"]["message"], "Lights are offline");
        let ev = crate::db::list_events(&app.state.db, 1, Some("light"), None);
        assert_eq!(ev[0].action, "on");
        assert_eq!(ev[0].result.as_deref(), Some("daemon n/a"));
    }

    #[test]
    fn light_error_becomes_app_error() {
        let d: AppError = lights::LightError::Daemon("ERR broken".into()).into();
        assert_eq!(d.status(), StatusCode::BAD_REQUEST);
        assert_eq!(d.public_message(), "ERR broken");
        let of = |m: &str| -> AppError { lights::LightError::Daemon(m.into()).into() };
        let wrong = of("ERR: unknown group den");
        assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
        assert_eq!(wrong.public_message(), "unknown group den");
        // A hub or lamp that does not react is not the fault of the request, and nobody wants to
        // read the words of Python.
        for silent in [
            "ERR: hub: Remote end closed connection without response",
            "ERR: hue: timed out",
            "ERR: den did not switch",
        ] {
            let e = of(silent);
            assert_eq!(e.status(), StatusCode::SERVICE_UNAVAILABLE, "{silent}");
            assert_eq!(e.public_message(), "Lights are offline", "{silent}");
        }
        // The hub answered: "offline" would send people looking for the wrong fault.
        let refused = of("ERR: refused: HTTP Error 400: Bad Request");
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            refused.public_message(),
            "The lamp hub did not accept this setting."
        );
        let u: AppError = lights::LightError::Unreachable.into();
        assert_eq!(u.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
}
