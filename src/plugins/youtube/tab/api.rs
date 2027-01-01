//! `/api/v1/youtube/tab`: the browser extension sends the sound of a YouTube tab. Rules:
//! [`super`].

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{Ctx, Start, View};
use crate::error::AppError;
use crate::extract::JsonBody;

/// Most sound in one request: 1 MiB, about five seconds.
const MAX_BYTES: usize = 1 << 20;

pub(in crate::plugins::youtube) fn router() -> axum::Router<Ctx> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/youtube/tab", get(view).post(start))
        .route("/api/v1/youtube/tab/audio", post(audio))
        .route("/api/v1/youtube/tab/position", post(position))
        .route("/api/v1/youtube/tab/stop", post(stop))
        .layer(DefaultBodyLimit::max(MAX_BYTES))
}

async fn view(State(state): State<Ctx>) -> Json<View> {
    Json(state.tab.view())
}

async fn start(
    State(state): State<Ctx>,
    JsonBody(s): JsonBody<Start>,
) -> Result<Json<Value>, AppError> {
    let session = super::start(&state, s)?;
    Ok(Json(json!({ "session": session })))
}

#[derive(Deserialize)]
struct Session {
    session: u64,
}

/// Signed 16 bit, little endian, 48 kHz, stereo. 409: the session is over.
async fn audio(
    State(state): State<Ctx>,
    Query(q): Query<Session>,
    pcm: Bytes,
) -> Result<StatusCode, AppError> {
    state.tab.hear(q.session, &pcm)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Position {
    session: u64,
    /// Seconds into the video.
    pos: f64,
    #[serde(default)]
    paused: bool,
}

/// Where the video in the tab is: the picture on the wall displays follows. 409: the session is
/// over.
async fn position(
    State(state): State<Ctx>,
    JsonBody(p): JsonBody<Position>,
) -> Result<StatusCode, AppError> {
    super::place(&state, p.session, p.pos, p.paused)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(State(state): State<Ctx>) -> Result<StatusCode, AppError> {
    super::stop(&state)?;
    Ok(StatusCode::NO_CONTENT)
}
