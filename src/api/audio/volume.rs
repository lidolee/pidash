//! Volume of the speaker: read, set, step and mute.

use std::sync::Arc;

use axum::{
    extract::{Query, State},
    response::IntoResponse,
    Json,
};

use super::ApiResult;
use crate::api::shared::{declared_actor, ActorParam, JsonBody};
use crate::error::AppError;
use crate::output::{offline, Level, LevelDto, LevelRequest};
use crate::AppState;

/// Response to a volume step.
#[derive(serde::Serialize)]
struct PercentDto {
    percent: u8,
}

/// Response to the mute toggle.
#[derive(serde::Serialize)]
struct MutedDto {
    muted: bool,
}

pub(super) async fn api_volume_get(State(state): State<Arc<AppState>>) -> ApiResult {
    let level = state.output.level().await.ok_or_else(offline)?;
    Ok(Json(LevelDto::from(level)).into_response())
}

pub(super) async fn api_volume_set(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<LevelRequest>,
) -> ApiResult {
    state.note_vol_cmd(declared_actor(&ap));
    let level = change_level(&state, b.needs_current(), |now| b.onto(now)).await?;
    Ok(Json(LevelDto::from(level)).into_response())
}

/// Sets the level that `change` makes of the current one, which is only asked for if it is
/// `needed`. One change at a time: two quick taps must not start from the same level.
async fn change_level(
    state: &AppState,
    needed: bool,
    change: impl FnOnce(Option<Level>) -> Option<Level>,
) -> Result<Level, AppError> {
    let _turn = state.infra.level_change.lock().await;
    let now = match needed {
        true => state.output.level().await,
        false => None,
    };
    let level = change(now).ok_or_else(offline)?;
    if !state.output.set_level(level).await {
        return Err(offline());
    }
    Ok(level)
}

/// Raises or lowers the level by `delta` percentage points, within 0 to 100.
async fn volume_step(state: &AppState, delta: i32) -> ApiResult {
    let step = |now: Level| Level {
        percent: (i32::from(now.percent) + delta).clamp(0, 100) as u8,
        ..now
    };
    let Level { percent, .. } = change_level(state, true, |now| now.map(step)).await?;
    Ok(Json(PercentDto { percent }).into_response())
}

pub(super) async fn api_volume_up(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
) -> ApiResult {
    state.note_vol_cmd(declared_actor(&ap));
    volume_step(&state, 5).await
}
pub(super) async fn api_volume_down(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
) -> ApiResult {
    state.note_vol_cmd(declared_actor(&ap));
    volume_step(&state, -5).await
}
pub(super) async fn api_volume_mute(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
) -> ApiResult {
    state.note_vol_cmd(declared_actor(&ap));
    let toggled = |now: Level| Level {
        muted: !now.muted,
        ..now
    };
    let Level { muted, .. } = change_level(&state, true, |now| now.map(toggled)).await?;
    Ok(Json(MutedDto { muted }).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each volume route asks of the speaker and what it answers; and that nothing is
    /// invented while the speaker does not answer.
    #[tokio::test]
    async fn transcript_of_the_volume_routes() {
        use crate::output::tests::Fake;
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        use serde_json::json;

        let speaker = Fake::at(98, false);
        let app = TestApp::with_output(speaker.clone());
        let mut lines = Vec::new();
        for round in ["there", "silent"] {
            for (method, uri, body) in [
                (Method::GET, "/api/v1/volume", None),
                (Method::POST, "/api/v1/volume/up", None),
                (Method::POST, "/api/v1/volume/up", None),
                (Method::POST, "/api/v1/volume/down", None),
                (Method::POST, "/api/v1/volume/mute", None),
                (Method::POST, "/api/v1/volume", Some(json!({"percent": 40}))),
                (
                    Method::POST,
                    "/api/v1/volume",
                    Some(json!({"muted": false})),
                ),
                (
                    Method::POST,
                    "/api/v1/volume",
                    Some(json!({"percent": 250, "muted": true})),
                ),
            ] {
                let sent = body.as_ref().map_or(String::new(), |b| format!(" {b}"));
                let (status, answer) = request(&app.router, method.clone(), uri, body).await;
                let answer = match &answer["error"]["message"] {
                    serde_json::Value::Null => &answer,
                    message => message,
                };
                let asked = std::mem::take(&mut *speaker.asked.lock()).join(", ");
                let path = uri.trim_start_matches("/api/v1/");
                lines.push(format!(
                    "{method} {path}{sent}: {asked} -> {} {answer}",
                    status.as_u16()
                ));
            }
            lines.push(round.to_string());
            *speaker.level.lock() = None;
        }
        assert_eq!(lines.join("\n"), EXPECTED.trim());
    }

    /// Requests that overlap count one after the other: none of them is lost.
    #[tokio::test]
    async fn quick_taps_all_count() {
        use crate::output::tests::Fake;
        use crate::test_support::{request, TestApp};
        use axum::http::Method;

        let speaker = Fake::at(40, false);
        let app = TestApp::with_output(speaker.clone());
        let tap = |uri| request(&app.router, Method::POST, uri, None);
        let up = "/api/v1/volume/up";
        let mute = "/api/v1/volume/mute";
        tokio::join!(tap(up), tap(up), tap(mute), tap(up));
        let level = speaker.level.lock().unwrap();
        assert_eq!((level.percent, level.muted), (55, true));
    }

    const EXPECTED: &str = r#"
GET volume: level -> 200 {"muted":false,"percent":98}
POST volume/up: level, set 100 false -> 200 {"percent":100}
POST volume/up: level, set 100 false -> 200 {"percent":100}
POST volume/down: level, set 95 false -> 200 {"percent":95}
POST volume/mute: level, set 95 true -> 200 {"muted":true}
POST volume {"percent":40}: level, set 40 true -> 200 {"muted":true,"percent":40}
POST volume {"muted":false}: level, set 40 false -> 200 {"muted":false,"percent":40}
POST volume {"muted":true,"percent":250}: set 100 true -> 200 {"muted":true,"percent":100}
there
GET volume: level -> 503 "The speakers are offline"
POST volume/up: level -> 503 "The speakers are offline"
POST volume/up: level -> 503 "The speakers are offline"
POST volume/down: level -> 503 "The speakers are offline"
POST volume/mute: level -> 503 "The speakers are offline"
POST volume {"percent":40}: level -> 503 "The speakers are offline"
POST volume {"muted":false}: level -> 503 "The speakers are offline"
POST volume {"muted":true,"percent":250}: set 100 true -> 503 "The speakers are offline"
silent
"#;
    use serde_json::json;

    #[test]
    fn volume_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&LevelDto {
                muted: false,
                percent: 42,
            })
            .unwrap(),
            serde_json::to_string(&json!({ "percent": 42, "muted": false })).unwrap(),
        );
    }

    #[test]
    fn percent_and_muted_dto_json_is_stable() {
        assert_eq!(
            serde_json::to_string(&PercentDto { percent: 55 }).unwrap(),
            serde_json::to_string(&json!({ "percent": 55 })).unwrap(),
        );
        assert_eq!(
            serde_json::to_string(&MutedDto { muted: true }).unwrap(),
            serde_json::to_string(&json!({ "muted": true })).unwrap(),
        );
    }
}
