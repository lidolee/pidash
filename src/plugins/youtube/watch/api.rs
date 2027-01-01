//! `/api/v1/youtube/watch`: play a video on the wall displays, control it and keep the displays
//! together. Rules: [`super`].

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;

use super::{Control, Ctx, Play, Report, View};
use crate::error::AppError;
use crate::extract::JsonBody;

pub(in crate::plugins::youtube) fn router() -> axum::Router<Ctx> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/youtube/watch", get(view))
        .route("/api/v1/youtube/watch/play", post(play))
        .route("/api/v1/youtube/watch/control", post(control))
        .route("/api/v1/youtube/watch/close", post(close))
        .route("/api/v1/youtube/watch/report", post(report))
}

#[derive(Deserialize)]
struct ViewQuery {
    screen: Option<String>,
}

async fn view(State(state): State<Ctx>, Query(q): Query<ViewQuery>) -> Json<View> {
    Json(state.watch.view(q.screen.as_deref(), super::now_ms()))
}

async fn play(
    State(state): State<Ctx>,
    JsonBody(p): JsonBody<Play>,
) -> Result<StatusCode, AppError> {
    super::play(&state, p)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn control(
    State(state): State<Ctx>,
    JsonBody(c): JsonBody<Control>,
) -> Result<StatusCode, AppError> {
    state.watch.control(c, super::now_ms())?;
    Ok(StatusCode::NO_CONTENT)
}

async fn close(State(state): State<Ctx>) -> StatusCode {
    super::close(&state);
    StatusCode::NO_CONTENT
}

/// A wall display says that the video ended or could not be played.
async fn report(State(state): State<Ctx>, JsonBody(r): JsonBody<Report>) -> StatusCode {
    if state.watch.report(r) {
        super::close(&state);
    }
    StatusCode::NO_CONTENT
}
