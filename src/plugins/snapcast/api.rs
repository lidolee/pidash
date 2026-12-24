//! Additional Bluetooth speakers: list, volume, add and remove. The time offset is set by
//! `POST /api/v1/audio/sync` with the same id.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;

use super::{snapctl, speakers};
use crate::error::AppError;
use crate::extract::{declared_actor, ActorParam, JsonBody};
use crate::output::{offline, Level, LevelDto, LevelRequest};
use crate::{db, AppState};

type ApiResult = Result<axum::response::Response, AppError>;

#[derive(serde::Serialize)]
struct ListDto {
    /// Only with `PIDASH_OUTPUT=direct` in audio.conf.
    available: bool,
    speakers: Vec<SpeakerDto>,
}

/// `latency_ms`, `muted` and `percent` are `null` until the snapserver knows the speaker.
#[derive(serde::Serialize)]
struct SpeakerDto {
    connected: bool,
    id: String,
    latency_ms: Option<i32>,
    mac: String,
    muted: Option<bool>,
    name: String,
    percent: Option<u8>,
}

pub(super) async fn api_speakers(
    State(state): State<Arc<AppState>>,
) -> Json<impl serde::Serialize> {
    let all = speakers::list(&state.db);
    let clients = match all.is_empty() {
        true => Vec::new(),
        false => snapctl::clients_status().await.unwrap_or_default(),
    };
    let mut list = Vec::with_capacity(all.len());
    for s in all {
        let id = s.id();
        let client = clients.iter().find(|c| c.id == id);
        let volume = match client {
            Some(_) => snapctl::volume(&id).await,
            None => None,
        };
        list.push(SpeakerDto {
            connected: client.is_some_and(|c| c.connected),
            latency_ms: client.map(|c| c.latency_ms),
            muted: volume.map(|v| v.1),
            percent: volume.map(|v| v.0),
            id,
            mac: s.mac,
            name: s.name,
        });
    }
    Json(ListDto {
        available: speakers::available(),
        speakers: list,
    })
}

#[derive(serde::Deserialize)]
pub(super) struct AddReq {
    mac: String,
    name: String,
}

#[derive(serde::Serialize)]
struct AddedDto {
    id: String,
}

pub(super) async fn api_speaker_add(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<AddReq>,
) -> ApiResult {
    if !speakers::available() {
        return Err(AppError::Conflict(
            "More Bluetooth speakers need PIDASH_OUTPUT=direct".into(),
        ));
    }
    let id = speakers::add(&state.db, &b.mac, &b.name)?.id();
    log(&state, &ap, "add", &id);
    Ok((StatusCode::CREATED, Json(AddedDto { id })).into_response())
}

pub(super) async fn api_speaker_remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(ap): Query<ActorParam>,
) -> Result<StatusCode, AppError> {
    speakers::remove(&state.db, &id)?;
    log(&state, &ap, "remove", &id);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn api_speaker_volume(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    JsonBody(b): JsonBody<LevelRequest>,
) -> ApiResult {
    if !speakers::list(&state.db).iter().any(|s| s.id() == id) {
        return Err(AppError::NotFound("unknown device".into()));
    }
    let current = snapctl::volume(&id).await;
    let current = current.map(|(percent, muted)| Level { percent, muted });
    let level = b.onto(current).ok_or_else(offline)?;
    if !snapctl::set_volume(&id, level.percent, level.muted).await {
        return Err(offline());
    }
    Ok(Json(LevelDto::from(level)).into_response())
}

fn log(state: &AppState, ap: &ActorParam, action: &str, id: &str) {
    let actor = declared_actor(ap);
    db::log_event(
        &state.db,
        actor,
        "settings",
        action,
        Some(id),
        Some("ok"),
        "intern",
    );
}

#[cfg(test)]
mod tests {
    use super::speakers;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    const URI: &str = "/api/v1/speakers";

    /// Without the option the device keeps its single speaker.
    #[tokio::test]
    async fn unavailable_by_default() {
        let app = TestApp::new();
        let got = request(&app.router, Method::GET, URI, None).await;
        assert_eq!(got.1, json!({"available": false, "speakers": []}));
        let new = json!({"mac": "AA:BB:CC:DD:EE:FF", "name": "x"});
        let got = request(&app.router, Method::POST, URI, Some(new)).await;
        assert_eq!(got.0, StatusCode::CONFLICT);
        assert!(speakers::list(&app.state.db).is_empty());
    }

    #[tokio::test]
    async fn list_and_remove() {
        let app = TestApp::new();
        let id = speakers::add(&app.state.db, "AA:BB:CC:DD:EE:FF", "Bathroom")
            .unwrap()
            .id();
        let got = request(&app.router, Method::GET, URI, None).await;
        let s = &got.1["speakers"][0];
        assert_eq!((&s["id"], &s["name"]), (&json!(id), &json!("Bathroom")));
        let other = format!("{URI}/geb-bt/volume");
        let got = request(
            &app.router,
            Method::POST,
            &other,
            Some(json!({"percent": 5})),
        )
        .await;
        assert_eq!(
            got.0,
            StatusCode::NOT_FOUND,
            "the first speaker is handled by /volume"
        );
        for want in [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND] {
            let uri = format!("{URI}/{id}");
            let got = request(&app.router, Method::DELETE, &uri, None).await;
            assert_eq!(got.0, want);
        }
    }
}
