//! `/api/v1/automations/desk`: the routine on the PC polls here, people skip, pause and request a
//! move. Rules: [`control`].

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;

use super::{control, Ctx};
use crate::error::AppError;
use crate::extract::{declared_actor, ActorParam, JsonBody};
use crate::{db, setup};

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::{delete, get, post};
    axum::Router::new()
        .route(
            "/api/v1/automations/desk/trigger",
            get(api_desk_trigger_poll).post(api_desk_trigger_set),
        )
        .route("/api/v1/automations/desk/status", get(api_desk_status))
        .route("/api/v1/automations/desk/skip", post(api_desk_skip))
        .route("/api/v1/automations/desk/pause", post(api_desk_pause))
        .route("/api/v1/devices/desk", delete(remove))
}

/// The dashboard's test button: requests ONE real run of the standing desk routine (warning
/// blink and desk movement). This device does not move the desk itself; it only holds the
/// signal that the routine picks up.
async fn api_desk_trigger_set(
    State(state): State<Ctx>,
    Query(ap): Query<ActorParam>,
) -> impl IntoResponse {
    // Is the routine alive? It polls about every 5 s; more than 15 s without a poll means it
    // is probably off.
    let last = *state.desk.last_poll.lock();
    let now = db::now();
    state.desk.ctl.lock().trigger(now);
    let alive = last > 0 && (now - last) < control::ALIVE_S;
    // Record the observed fact (age of the last poll), not a claim that it is alive.
    let detail = if last > 0 {
        format!("last poll {}s ago", now - last)
    } else {
        "routine never seen".to_string()
    };
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "desk",
        "test_trigger",
        Some(&detail),
        Some("requested"),
        "intern",
    );
    Json(DeskTriggerDto {
        last_poll_age_s: if last > 0 { now - last } else { -1 },
        ok: true,
        pending: true,
        routine_alive: alive,
    })
}

/// Response to the one-shot trigger (fields in alphabetical order).
#[derive(serde::Serialize)]
struct DeskTriggerDto {
    last_poll_age_s: i64,
    ok: bool,
    pending: bool,
    routine_alive: bool,
}

/// Polled by the routine (about every 5 s). `pending:true` = run exactly one cycle; reading
/// **consumes** the trigger, and it expires after [`control::ALIVE_S`]. The time of the poll is
/// recorded as a sign of life for the dashboard.
/// The routine may send `next_s`/`state`/`reason` along (see [`control`]); the response
/// also has `skip` (exactly once) and `pause_s` (remaining pause). Older routines ignore
/// these fields.
async fn api_desk_trigger_poll(
    State(state): State<Ctx>,
    Query(q): Query<control::PollQuery>,
) -> impl IntoResponse {
    let now = db::now();
    *state.desk.last_poll.lock() = now;
    setup::update(&state.db, |s| s.desk = true);
    let reply = state.desk.ctl.lock().on_poll(now, q);
    Json(reply)
}

/// Next move, pause and whether the routine is reachable.
async fn api_desk_status(State(state): State<Ctx>) -> impl IntoResponse {
    let last = *state.desk.last_poll.lock();
    Json(state.desk.ctl.lock().status(db::now(), last))
}

/// Skips the next move (the routine starts a new period).
async fn api_desk_skip(
    State(state): State<Ctx>,
    Query(ap): Query<ActorParam>,
) -> impl IntoResponse {
    state.desk.ctl.lock().skip_next();
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "desk",
        "skip",
        Some("next move"),
        Some("requested"),
        "intern",
    );
    let last = *state.desk.last_poll.lock();
    Json(state.desk.ctl.lock().status(db::now(), last))
}

#[derive(serde::Deserialize)]
struct DeskPauseReq {
    /// 1, 2 or 4 hours; 0 = end the pause.
    hours: u32,
}

async fn api_desk_pause(
    State(state): State<Ctx>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<DeskPauseReq>,
) -> Result<impl IntoResponse, AppError> {
    let now = db::now();
    let until = {
        let mut ctl = state.desk.ctl.lock();
        if !ctl.pause(now, b.hours) {
            return Err(AppError::BadRequest("hours: 0, 1, 2 or 4".into()));
        }
        ctl.pause_until()
    };
    // Store it so that a restart does not lose the pause. If that fails the pause cannot be
    // relied on: report an error, not "ok".
    db::try_kv_set(&state.db, control::KV_PAUSE_UNTIL, &until.to_string()).map_err(|e| {
        tracing::error!(error = %e, "Could not store the desk pause");
        AppError::Internal("could not store the pause".into())
    })?;
    let (action, detail) = if b.hours == 0 {
        ("resume", "pause ended".to_string())
    } else {
        ("pause", format!("{} h", b.hours))
    };
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "desk",
        action,
        Some(&detail),
        Some("ok"),
        "intern",
    );
    let last = *state.desk.last_poll.lock();
    Ok(Json(state.desk.ctl.lock().status(now, last)))
}

/// Removed on the "Devices" page. It comes back as soon as the routine reports again.
async fn remove(State(state): State<Ctx>, Query(ap): Query<ActorParam>) -> StatusCode {
    setup::update(&state.db, |s| s.desk = false);
    db::log_event(
        &state.db,
        declared_actor(&ap),
        "settings",
        "remove",
        Some("desk"),
        Some("ok"),
        "intern",
    );
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::desk::control::DeskCtl;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    #[tokio::test]
    async fn desk_trigger_poll_consumes_the_trigger() {
        let app = TestApp::new();
        let (s, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger",
            None,
        )
        .await;
        assert_eq!(
            (s, b),
            (
                StatusCode::OK,
                json!({"pause_s": 0, "pending": false, "skip": false})
            )
        );
        let (s, b) = request(
            &app.router,
            Method::POST,
            "/api/v1/automations/desk/trigger?actor=manual",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b["pending"], true);
        let (_, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger",
            None,
        )
        .await;
        assert_eq!(b["pending"], true);
        let (_, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger",
            None,
        )
        .await;
        assert_eq!(b["pending"], false);
    }

    #[tokio::test]
    async fn desk_trigger_actor_is_only_trusted_from_the_lan() {
        // A LAN peer (127.0.0.1 in the test harness) may declare `manual`; the same request from
        // a foreign address is recorded as `external`.
        let app = TestApp::new();
        let actor_of_last_event = |app: &TestApp| {
            crate::db::list_events(&app.state.db, 1, Some("desk"), None)
                .into_iter()
                .next()
                .map(|e| e.actor)
        };
        request(
            &app.router,
            Method::POST,
            "/api/v1/automations/desk/trigger?actor=manual",
            None,
        )
        .await;
        assert_eq!(actor_of_last_event(&app).as_deref(), Some("manual"));

        let mut req = crate::test_support::build_request(
            Method::POST,
            "/api/v1/automations/desk/trigger?actor=manual",
            None,
        );
        let peer: std::net::SocketAddr = "203.0.113.5:5000".parse().unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
        crate::test_support::send(&app.router, req).await;
        assert_eq!(actor_of_last_event(&app).as_deref(), Some("external"));
    }

    #[test]
    fn desk_trigger_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&DeskTriggerDto {
                last_poll_age_s: 3,
                ok: true,
                pending: true,
                routine_alive: true,
            })
            .unwrap(),
            serde_json::to_string(&json!({
                "ok": true,
                "pending": true,
                "routine_alive": true,
                "last_poll_age_s": 3_i64,
            }))
            .unwrap(),
        );
    }

    #[test]
    fn desk_poll_reply_stays_readable_for_older_routines() {
        // Older routines only read `pending`, so that field must stay.
        assert_eq!(
            serde_json::to_string(&control::PollReply {
                pause_s: 0,
                pending: false,
                skip: false
            })
            .unwrap(),
            r#"{"pause_s":0,"pending":false,"skip":false}"#,
        );
    }

    #[tokio::test]
    async fn desk_skip_next_move_and_pause() {
        let app = TestApp::new();
        // The routine reports: 600 s left, running.
        let (_, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger?next_s=600&state=running",
            None,
        )
        .await;
        assert_eq!(b["skip"], false);
        let (_, st) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/status",
            None,
        )
        .await;
        assert_eq!(st["state"], "running");
        assert!(st["next_in_s"].as_i64().unwrap() <= 600);
        // Skip: exactly one poll gets skip:true.
        let (s, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/automations/desk/skip?actor=manual",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let (_, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger",
            None,
        )
        .await;
        assert_eq!(b["skip"], true);
        let (_, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger",
            None,
        )
        .await;
        assert_eq!(b["skip"], false);
        // Pause for 2 h, invalid duration, resume.
        let (s, st) = request(
            &app.router,
            Method::POST,
            "/api/v1/automations/desk/pause?actor=manual",
            Some(json!({"hours": 2})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(st["pause_s"].as_i64().unwrap() > 7190);
        let (s, _) = request(
            &app.router,
            Method::POST,
            "/api/v1/automations/desk/pause",
            Some(json!({"hours": 3})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (_, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/automations/desk/trigger",
            None,
        )
        .await;
        assert!(b["pause_s"].as_i64().unwrap() > 7190);
        let (_, st) = request(
            &app.router,
            Method::POST,
            "/api/v1/automations/desk/pause",
            Some(json!({"hours": 0})),
        )
        .await;
        assert_eq!(st["pause_s"], 0);
    }

    /// The pause must survive a restart for every duration, and so must ending it.
    #[tokio::test]
    async fn desk_pause_survives_a_restart_for_every_duration() {
        for hours in [1i64, 2, 4] {
            let app = TestApp::new();
            let (s, _) = request(
                &app.router,
                Method::POST,
                "/api/v1/automations/desk/pause?actor=manual",
                Some(json!({"hours": hours})),
            )
            .await;
            assert_eq!(s, StatusCode::OK);
            // Restart: a new control state from the same database.
            let restarted = DeskCtl::load(&app.state.db);
            let left = restarted.pause_s(db::now());
            assert!(
                left > hours * 3600 - 10 && left <= hours * 3600,
                "{hours} h: {left} s of pause left after a restart"
            );
            // Ending the pause survives a restart, too.
            request(
                &app.router,
                Method::POST,
                "/api/v1/automations/desk/pause",
                Some(json!({"hours": 0})),
            )
            .await;
            assert_eq!(
                DeskCtl::load(&app.state.db).pause_s(db::now()),
                0,
                "{hours} h: ended pause after a restart"
            );
        }
    }

    /// The start of the service loads it, not only the function above.
    #[tokio::test]
    async fn desk_pause_is_there_after_the_start() {
        let app = TestApp::new();
        db::kv_set(
            &app.state.db,
            control::KV_PAUSE_UNTIL,
            &(db::now() + 600).to_string(),
        );
        app.state.plugins.start(&app.state);
        let uri = "/api/v1/automations/desk/status";
        let (_, b) = request(&app.router, Method::GET, uri, None).await;
        assert!(b["pause_s"].as_i64().unwrap() > 590, "{b}");
    }

    /// Switched off: the routine on the PC gets a 404 with its key, and nothing is noted.
    #[tokio::test]
    async fn without_the_plugin_the_routine_gets_404() {
        let app = TestApp::without_plugins();
        setup::update(&app.state.db, |s| s.desk = true);
        db::kv_set(&app.state.db, control::KV_PAUSE_UNTIL, "5");
        let base = "/api/v1/automations/desk";
        for (method, path) in [
            (Method::GET, format!("{base}/trigger?next_s=600")),
            (Method::GET, format!("{base}/status")),
            (Method::POST, format!("{base}/trigger")),
            (Method::POST, format!("{base}/skip")),
            (Method::POST, format!("{base}/pause")),
        ] {
            let mut req = crate::test_support::build_request(method, &path, None);
            // Another computer signs in with an API key (`owner_router`).
            let pc: std::net::SocketAddr = "192.168.1.20:5000".parse().unwrap();
            req.extensions_mut().insert(axum::extract::ConnectInfo(pc));
            let r = crate::test_support::send(&app.router, req).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{path}");
        }
        let uri = "/api/v1/devices/desk";
        let (s, _) = request(&app.router, Method::DELETE, uri, None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (_, devices) = request(&app.router, Method::GET, "/api/v1/devices", None).await;
        assert_eq!(devices["desk"], false);
        assert!(setup::get(&app.state.db).desk, "back when it is on again");
        let kept = db::kv_get(&app.state.db, control::KV_PAUSE_UNTIL);
        assert_eq!(kept.as_deref(), Some("5"));
        for page in ["/home", "/devices", "/start"] {
            let (_, html) = request(&app.router, Method::GET, page, None).await;
            let html = html.as_str().unwrap();
            assert!(
                !html.contains("data-desk") && !html.contains("sit-stand"),
                "{page}"
            );
        }
    }
}
