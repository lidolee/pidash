//! `/api/v1/devices/ikea`: pair and remove the hub. `/api/v1/motion`: motion sensors.
//! `/api/v1/climate`: readings per room. `/api/v1/climate/walls`: which wall display hangs in
//! which room. Rules and storage: [`super::climate`].

use std::net::IpAddr;

use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;

use super::climate::{self, ClimateDto, RoomClimate};
use super::{Ctx, ID};
use crate::error::AppError;
use crate::extract::{ActorParam, JsonBody};
use crate::lights::{self, hub};

const MAX_ROOM_CHARS: usize = 100;

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::{get, post, put};
    axum::Router::new()
        .route("/api/v1/devices/ikea", post(add).delete(remove))
        .route("/api/v1/motion", get(motion))
        .route("/api/v1/climate", get(measured))
        .route("/api/v1/climate/walls", get(list))
        .route("/api/v1/climate/walls/{address}", put(assign))
}

async fn add(
    State(state): State<Ctx>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<hub::Add>,
) -> Result<StatusCode, AppError> {
    hub::add(&state, ID, &ap, b).await
}

async fn remove(
    State(state): State<Ctx>,
    Query(ap): Query<ActorParam>,
) -> Result<StatusCode, AppError> {
    let done = hub::remove(&state, ID, &ap).await?;
    state.climate.forget();
    Ok(done)
}

/// State of the motion sensors, passed through from the daemon.
async fn motion(State(state): State<Ctx>) -> Result<impl IntoResponse, AppError> {
    let empty = r#"{"last_motion":null,"sensors":{}}"#;
    let j = lights::or_empty(&state, lights::motion(&state).await, empty)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], j))
}

async fn measured(State(state): State<Ctx>) -> Json<Vec<RoomClimate>> {
    Json(state.climate.measured(climate::now()))
}

async fn list(State(state): State<Ctx>) -> Json<ClimateDto> {
    Json(state.climate.list(&state.db))
}

#[derive(Deserialize)]
struct RoomReq {
    room: Option<String>,
}

async fn assign(
    State(state): State<Ctx>,
    Path(address): Path<String>,
    JsonBody(req): JsonBody<RoomReq>,
) -> Result<StatusCode, AppError> {
    let wall: IpAddr = address
        .parse()
        .map_err(|_| AppError::BadRequest("Not an address".into()))?;
    let room = req.room.map(|r| r.trim().to_string());
    if room
        .as_ref()
        .is_some_and(|r| r.is_empty() || r.chars().count() > MAX_ROOM_CHARS)
    {
        return Err(AppError::BadRequest("Not a room name".into()));
    }
    climate::assign(&state, wall, room)
        .map_err(|e| AppError::Internal(format!("Could not save the room: {e}")))?;
    Ok(StatusCode::NO_CONTENT)
}
