//! Event log (audit): `GET /api/v1/events` returns the latest events, `POST /api/v1/events`
//! accepts events reported by other sources (mainly the desk routine).

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};

use super::shared::{
    clamp_ingest_ts, clamp_str, JsonBody, EVENT_ACTORS, EVENT_CATEGORIES, INGEST_ACTORS,
};
use crate::error::AppError;
use crate::i18n;
use crate::{db, AppState};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::get;
    axum::Router::new().route(
        "/api/v1/events",
        get(api_events_list).post(api_events_ingest),
    )
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct EventsQuery {
    limit: Option<i64>,
    category: Option<String>,
    actor: Option<String>,
}

/// Actions whose detail is a sentence written by the server.
const OWN_DETAILS: [&str; 4] = ["font", "signal-recovery", "test_trigger", "library_import"];

/// Latest events for the history page. Filters only apply if they are on the allowlist;
/// unknown filters are ignored instead of returning an empty list.
async fn api_events_list(
    State(state): State<Arc<AppState>>,
    Query(q): Query<EventsQuery>,
) -> Result<impl IntoResponse, AppError> {
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let category = q
        .category
        .filter(|c| EVENT_CATEGORIES.contains(&c.as_str()));
    let actor = q.actor.filter(|a| EVENT_ACTORS.contains(&a.as_str()));
    // A database error is a 500, not an empty 200 list: "no events" and "history unreadable"
    // are different things to the user.
    let events = db::try_list_events(&state.db, limit, category.as_deref(), actor.as_deref())?;
    let mut events = serde_json::to_value(events).unwrap_or_default();
    for e in events.as_array_mut().into_iter().flatten() {
        // All other details are values or names from user data.
        if OWN_DETAILS.iter().any(|a| e["action"] == *a) {
            i18n::annotate(e, &["detail"]);
        }
    }
    Ok(Json(events))
}

#[derive(serde::Deserialize)]
struct EventIn {
    ts: Option<i64>,
    actor: String,
    category: String,
    action: String,
    detail: Option<String>,
    result: Option<String>,
}

/// Takes factual events from other sources, mainly the desk routine (every real desk move,
/// every idle pause and resume). Strictly validated; nothing is interpreted or added.
/// `source` is always `ingest` and cannot be set by the client.
async fn api_events_ingest(
    State(state): State<Arc<AppState>>,
    JsonBody(e): JsonBody<EventIn>,
) -> Result<impl IntoResponse, AppError> {
    // The reported actor must be on the NARROW ingest allowlist, so it cannot be forged as
    // `manual`/`system` and the log stays trustworthy about who did something.
    if !INGEST_ACTORS.contains(&e.actor.as_str()) {
        return Err(AppError::BadRequest(
            "actor not allowed here (only routine|external)".into(),
        ));
    }
    if !EVENT_CATEGORIES.contains(&e.category.as_str()) {
        return Err(AppError::BadRequest("unknown category".into()));
    }
    let action = clamp_str(e.action.trim(), 64);
    if action.is_empty() {
        return Err(AppError::BadRequest("action is missing".into()));
    }
    let detail = e.detail.as_deref().map(|d| clamp_str(d.trim(), 256));
    let result = e.result.as_deref().map(|r| clamp_str(r.trim(), 64));
    let ts = clamp_ingest_ts(e.ts, db::now());
    // The reporter must learn when nothing was stored: 500, not a 200 "ok".
    db::try_log_event_at(
        &state.db,
        ts,
        &e.actor,
        &e.category,
        &action,
        detail.as_deref(),
        result.as_deref(),
        "ingest",
    )?;
    Ok((StatusCode::OK, "ok"))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use crate::test_support::{request, TestApp};

    /// Breaks the events table: every read or write fails.
    fn break_events(app: &TestApp) {
        app.state
            .db
            .lock()
            .execute("DROP TABLE events", [])
            .unwrap();
    }

    #[tokio::test]
    async fn ingest_returns_500_when_nothing_is_stored() {
        let app = TestApp::new();
        break_events(&app);
        let body = json!({"actor": "routine", "category": "desk", "action": "up"});
        let (s, b) = request(&app.router, Method::POST, "/api/v1/events", Some(body)).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(b["error"]["message"].is_string(), "error envelope: {b}");
    }

    #[tokio::test]
    async fn ingest_stores_and_reads_back() {
        let app = TestApp::new();
        let body = json!({"actor": "routine", "category": "desk", "action": "up"});
        let (s, _) = request(&app.router, Method::POST, "/api/v1/events", Some(body)).await;
        assert_eq!(s, StatusCode::OK);
        let (s, b) = request(
            &app.router,
            Method::GET,
            "/api/v1/events?category=desk",
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(b[0]["action"], "up");
        assert_eq!(b[0]["source"], "ingest");
    }

    #[tokio::test]
    async fn list_returns_500_not_an_empty_list_on_a_database_error() {
        let app = TestApp::new();
        break_events(&app);
        let (s, b) = request(&app.router, Method::GET, "/api/v1/events", None).await;
        assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(b["error"]["message"].is_string(), "error envelope: {b}");
    }
}
