//! Lights (through the light daemon): status, group actions and the warning blink with
//! RAII cleanup (standing desk routine).

use std::sync::Arc;

use super::shared::{declared_actor, ActorParam, JsonBody};
use crate::error::AppError;
use crate::lights::{daemon_unreachable, or_empty};
use crate::{db, lights, AppState};
use axum::{
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};

/// Response to a simple group action (fields in alphabetical order).
#[derive(serde::Serialize)]
struct LightStateDto {
    group: String,
    state: String,
}

/// Blink response when the group is already blinking (coalesced).
#[derive(serde::Serialize)]
struct BlinkCoalescedDto {
    coalesced: bool,
    duration_ms: u64,
    group: String,
}

/// Blink response after a successful start (fields in alphabetical order).
#[derive(serde::Serialize)]
struct BlinkDto {
    cycles: u32,
    duration_ms: u64,
    group: String,
    latency_ms: u64,
    off_ms: u64,
    on_ms: u64,
    restore: &'static str,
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
    Query(bp): Query<BlinkParams>,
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
        return blink(state, group, bp, declared_actor(&ap)).await;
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

/// Optional blink parameters (query string). Default: **3×, as fast as the plug can switch**
/// (`on_ms`/`off_ms` = target phase length in wall-clock time; 0 = no extra wait beyond the
/// switching time).
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct BlinkParams {
    cycles: Option<u32>,
    on_ms: Option<u64>,
    off_ms: Option<u64>,
    /// Final state after blinking. Anything but `on` means **OFF**: a warning signal must
    /// always go out afterwards. The previous state is deliberately NOT restored, because an
    /// unreadable status would then leave the warning light on.
    restore: Option<String>,
}

/// Blink plan with defaults and limits. `on_ms`/`off_ms` are target phase lengths of
/// 0..=5000 ms, from which [`blink`] subtracts the latency.
fn blink_plan(bp: &BlinkParams) -> (u32, u64, u64) {
    let cycles = bp.cycles.unwrap_or(3).clamp(1, 60);
    let on_ms = bp.on_ms.unwrap_or(0).min(5000);
    let off_ms = bp.off_ms.unwrap_or(0).min(5000);
    (cycles, on_ms, off_ms)
}

/// Access to the set of groups that are blinking. Implemented by [`AppState`] in production
/// and by a bare set in tests, so that dropping a [`BlinkGuard`] can be tested without a full
/// `AppState`.
trait BlinkRegistry {
    fn end_blink(&self, group: &str);
}

impl BlinkRegistry for AppState {
    fn end_blink(&self, group: &str) {
        self.blinking.lock().remove(group);
    }
}

/// RAII guard: removes the group from the blinking set when dropped, on EVERY path (early error
/// return, panic, or a future dropped by the outer `TimeoutLayer`). Without it, a first
/// switching command that hangs would leave the group marked as blinking forever, and every
/// later warning signal would be coalesced into nothing.
///
/// On success the background task cleans up after the last cycle; the handler therefore calls
/// [`disarm`](BlinkGuard::disarm) before returning 202, so that leaving [`blink`] does not
/// remove the group too early.
struct BlinkGuard<R: BlinkRegistry> {
    reg: Arc<R>,
    group: String,
    armed: bool,
}

impl<R: BlinkRegistry> BlinkGuard<R> {
    fn new(reg: Arc<R>, group: String) -> Self {
        Self {
            reg,
            group,
            armed: true,
        }
    }

    /// From now on dropping does NOT remove the group; the background task takes over.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl<R: BlinkRegistry> Drop for BlinkGuard<R> {
    fn drop(&mut self) {
        if self.armed {
            self.reg.end_blink(&self.group);
        }
    }
}

/// Blinks a group as a warning signal and then turns it **OFF** (only `?restore=on` leaves it
/// on).
///
/// Safety: the caller must not move the desk without a warning. The **first** switching
/// command therefore runs synchronously, and 202 is only returned once it succeeded. If it
/// fails there is **no** 202 (but 503/400) and the caller does not move. The rest runs in the
/// background. If the group is already blinking, the call is coalesced (202, no second blink).
///
/// **Latency compensation:** every switching command takes time (hub and Zigbee, about
/// 0.4–0.5 s). It is **measured** on the first `on` and subtracted from the pauses, so that
/// `on_ms`/`off_ms` are the *actual* phase lengths (0 = as fast as the plug can switch).
/// **`duration_ms`** in the response is the estimated time **from the 202 to the end of the
/// warning**; the caller (the desk routine) waits that long before it acts.
async fn blink(
    state: Arc<AppState>,
    group: String,
    bp: BlinkParams,
    actor: &'static str,
) -> Result<Response, AppError> {
    use lights::LightAction::*;
    let (cycles, on_ms, off_ms) = blink_plan(&bp);

    // HashSet::insert returns false if the group is already in the set (blink running).
    let newly = state.blinking.lock().insert(group.clone());
    if !newly {
        return Ok((
            StatusCode::ACCEPTED,
            Json(BlinkCoalescedDto {
                coalesced: true,
                duration_ms: 0,
                group,
            }),
        )
            .into_response());
    }

    // Arm the guard IMMEDIATELY after the insert, so that every early exit (error return,
    // panic, or a future dropped by the TimeoutLayer) removes the entry again.
    let mut guard = BlinkGuard::new(state.clone(), group.clone());

    // Off by default: a warning signal must go out.
    let restore_on = bp.restore.as_deref() == Some("on");

    // First switching command, SYNCHRONOUS, measuring the switching latency.
    let t0 = std::time::Instant::now();
    if let Err(e) = lights::group(&state, &group, On).await {
        // Dropping the armed `guard` removes the group.
        return Err(e.into());
    }
    let latency_ms = t0.elapsed().as_millis() as u64;
    // The warning signal was demonstrably triggered.
    db::log_event(
        &state.db,
        actor,
        "light",
        "blink",
        Some(&group),
        Some("warning signal"),
        "intern",
    );
    // Shorten the pauses by the measured switching time (never below zero).
    let on_sleep = on_ms.saturating_sub(latency_ms);
    let off_sleep = off_ms.saturating_sub(latency_ms);
    // `duration_ms` promises "until the warning ends" and must NEVER be shorter than reality.
    // Later switches are often slower than the first, measured one, so the estimate uses twice
    // the latency: rather too long than too short.
    let latency_hi = latency_ms.saturating_mul(2);
    let duration_ms = (2 * cycles as u64 - 1) * latency_hi + cycles as u64 * (on_sleep + off_sleep);

    // From here on the background task cleans up: it removes the group after the last cycle.
    // There is no `.await` between here and the return, so the guard cannot be dropped first.
    guard.disarm();

    // Remaining cycles and the final state. The intermediate steps (`let _ =`) are best effort:
    // the caller already has its 202, and a lost command only changes the blink pattern. A
    // failure at the end does matter and goes to the audit log (`blink_end`).
    let g = group.clone();
    let st = state.clone();
    tokio::spawn(async move {
        for i in 0..cycles {
            if i > 0 {
                let _ = lights::group(&st, &g, On).await;
            }
            if on_sleep > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(on_sleep)).await;
            }
            let _ = lights::group(&st, &g, Off).await;
            if off_sleep > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(off_sleep)).await;
            }
        }
        let r = lights::group(&st, &g, if restore_on { On } else { Off }).await;
        log_blink_end(&st.db, actor, &g, r.is_ok());
        st.blinking.lock().remove(&g);
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(BlinkDto {
            cycles,
            duration_ms,
            group,
            latency_ms,
            off_ms,
            on_ms,
            restore: if restore_on { "ON" } else { "OFF" },
        }),
    )
        .into_response())
}

/// The start of the blink is already in the history; the end is only recorded when the light
/// could not be switched back.
fn log_blink_end(db: &db::Db, actor: &str, group: &str, ok: bool) {
    if !ok {
        db::log_event(
            db,
            actor,
            "light",
            "blink_end",
            Some(group),
            Some("error"),
            "intern",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::log_blink_end;
    use crate::db;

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

    use super::{blink_plan, valid_group, BlinkCoalescedDto, BlinkDto, BlinkParams, LightStateDto};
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
    fn blink_coalesced_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&BlinkCoalescedDto {
                coalesced: true,
                duration_ms: 0,
                group: "ceiling".into(),
            })
            .unwrap(),
            serde_json::to_string(
                &json!({ "group": "ceiling", "coalesced": true, "duration_ms": 0 })
            )
            .unwrap(),
        );
    }

    #[test]
    fn blink_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&BlinkDto {
                cycles: 3,
                duration_ms: 1500,
                group: "ceiling".into(),
                latency_ms: 450,
                off_ms: 0,
                on_ms: 0,
                restore: "ON",
            })
            .unwrap(),
            serde_json::to_string(&json!({
                "group": "ceiling",
                "cycles": 3,
                "on_ms": 0,
                "off_ms": 0,
                "latency_ms": 450,
                "duration_ms": 1500,
                "restore": "ON",
            }))
            .unwrap(),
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

    #[test]
    fn blink_plan_defaults_and_limits() {
        // Defaults: 3×, as fast as possible.
        assert_eq!(blink_plan(&BlinkParams::default()), (3, 0, 0));
        let bp = BlinkParams {
            cycles: Some(5),
            on_ms: Some(800),
            off_ms: Some(200),
            restore: None,
        };
        assert_eq!(blink_plan(&bp), (5, 800, 200));
        // Limits against abuse (cycles 1..=60, ms 0..=5000).
        let hi = BlinkParams {
            cycles: Some(9999),
            on_ms: Some(99999),
            off_ms: Some(0),
            restore: None,
        };
        assert_eq!(blink_plan(&hi), (60, 5000, 0));
    }

    #[test]
    fn blink_guard_cleans_up_on_drop() {
        use super::{BlinkGuard, BlinkRegistry};
        use parking_lot::Mutex;
        use std::collections::HashSet;
        use std::sync::Arc;

        // A bare set instead of a full AppState.
        struct TestReg(Mutex<HashSet<String>>);
        impl BlinkRegistry for TestReg {
            fn end_blink(&self, group: &str) {
                self.0.lock().remove(group);
            }
        }

        let reg = Arc::new(TestReg(Mutex::new(HashSet::new())));

        // Armed guard (error path): dropping it MUST remove the entry.
        reg.0.lock().insert("ceiling".to_string());
        {
            let _g = BlinkGuard::new(reg.clone(), "ceiling".to_string());
        }
        assert!(
            !reg.0.lock().contains("ceiling"),
            "dropping an armed guard must remove the group"
        );

        // Disarmed guard (success path): dropping it must NOT remove the entry, the background
        // task does that.
        reg.0.lock().insert("ceiling".to_string());
        {
            let mut g = BlinkGuard::new(reg.clone(), "ceiling".to_string());
            g.disarm();
        }
        assert!(
            reg.0.lock().contains("ceiling"),
            "dropping a disarmed guard must NOT remove the group"
        );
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

    #[tokio::test]
    async fn blink_without_daemon_is_503_and_releases_the_group() {
        let app = TestApp::new();
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/lights/ceiling/blink",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(b["error"]["message"], "Lights are offline");
        // The guard released the group on the error path.
        assert!(app.state.blinking.lock().is_empty());
    }

    #[test]
    fn blink_end_is_only_logged_on_failure() {
        let db = db::open_in_memory();
        log_blink_end(&db, "routine", "ceiling", true);
        assert!(db::list_events(&db, 5, None, None).is_empty());
        log_blink_end(&db, "routine", "ceiling", false);
        let ev = db::list_events(&db, 5, None, None);
        assert_eq!(ev[0].result.as_deref(), Some("error"));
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
