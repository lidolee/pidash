//! `/api/v1/sunrise`: show Sunrise TV on the screens, control it remotely and keep the screens in
//! sync. Rules: [`super`].

use std::time::Duration;

use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::guide::{Channel, Event};
use super::remote::{self, Control, Playing};
use super::{Change, Ctx, View};
use crate::error::AppError;
use crate::extract::{declared_actor, ActorParam, JsonBody};
use crate::login::Visitor;
use crate::{db, setup};

const DAY: i64 = 86_400;

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/sunrise", get(view))
        .route("/api/v1/sunrise/open", post(open))
        .route("/api/v1/sunrise/close", post(close))
        .route("/api/v1/sunrise/state", post(change))
        .route("/api/v1/sunrise/failed", post(failed))
        .route("/api/v1/sunrise/extension", post(extension))
        .route("/api/v1/sunrise/play", post(play))
        .route("/api/v1/sunrise/control", post(control))
        .route("/api/v1/sunrise/channels", get(channels).post(set_channels))
        .route("/api/v1/sunrise/programme", get(programme))
        .route("/api/v1/devices/sunrise", post(add).delete(remove))
}

#[derive(Deserialize)]
struct ViewQuery {
    screen: Option<String>,
}

#[derive(Serialize)]
struct Status {
    #[serde(flatten)]
    view: View,
    playing: Playing,
}

async fn view(State(state): State<Ctx>, Query(q): Query<ViewQuery>) -> Json<Status> {
    Json(Status {
        view: state.sunrise.view(q.screen.as_deref(), super::now_ms()),
        playing: remote::playing(&state),
    })
}

async fn open(State(state): State<Ctx>) -> Result<StatusCode, AppError> {
    super::open(&state)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn close(State(state): State<Ctx>) -> StatusCode {
    super::close(&state);
    StatusCode::NO_CONTENT
}

async fn change(
    State(state): State<Ctx>,
    JsonBody(c): JsonBody<Change>,
) -> Result<StatusCode, AppError> {
    state.sunrise.change(c, super::now_ms())?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Failed {
    rev: u64,
    failed: bool,
}

async fn failed(State(state): State<Ctx>, JsonBody(f): JsonBody<Failed>) -> StatusCode {
    state.sunrise.fail(f.rev, f.failed);
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Installed {
    version: String,
}

#[derive(Serialize)]
struct Offer {
    /// PiDash has a newer one: the extension asks Chrome to fetch it.
    update: bool,
}

/// The extension on a wall display says once an hour which version it is.
async fn extension(
    visitor: Option<Extension<Visitor>>,
    JsonBody(i): JsonBody<Installed>,
) -> Result<Json<Offer>, AppError> {
    let update = super::outdated(&i.version)
        .ok_or_else(|| AppError::BadRequest("This is not a version number.".into()))?;
    if let Some(Extension(v)) = visitor {
        v.gate.extension_reported(v.caller, update);
    }
    Ok(Json(Offer { update }))
}

#[derive(Deserialize)]
struct Play {
    channel: String,
    event: Option<String>,
}

async fn play(
    State(state): State<Ctx>,
    JsonBody(p): JsonBody<Play>,
) -> Result<StatusCode, AppError> {
    remote::play(&state, &p.channel, p.event.as_deref()).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn control(
    State(state): State<Ctx>,
    JsonBody(c): JsonBody<Control>,
) -> Result<StatusCode, AppError> {
    remote::control(&state, c).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct ChannelNow {
    id: String,
    name: String,
    number: u32,
    /// What is on there right now.
    now: Option<String>,
}

async fn channels(State(state): State<Ctx>) -> Json<Vec<ChannelNow>> {
    let guide = &state.sunrise.guide;
    let now = super::now_ms() / 1000;
    let list = guide.channels(&state.db);
    if !list.is_empty() {
        // The list does not wait long for the programme; loading continues in the background.
        let st = state.clone();
        let load = tokio::spawn(async move { st.sunrise.guide.ensure(now, now).await });
        let _ = tokio::time::timeout(Duration::from_secs(3), load).await;
    }
    Json(
        list.iter()
            .map(|c| ChannelNow {
                id: c.id.clone(),
                name: c.name.clone(),
                number: c.number,
                now: guide
                    .at(&c.id, now)
                    .map(|e| e.title)
                    .filter(|t| !t.is_empty()),
            })
            .collect(),
    )
}

async fn set_channels(
    State(state): State<Ctx>,
    JsonBody(list): JsonBody<Vec<Channel>>,
) -> Result<StatusCode, AppError> {
    // Real reports only come while the window is open; this route requires no sign-in.
    if state.sunrise.opened().is_none() {
        return Err(AppError::Conflict("Sunrise TV is closed".into()));
    }
    state.sunrise.guide.set_channels(&state.db, list)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct ProgrammeQuery {
    channel: String,
    /// Start of the day in epoch seconds (midnight for the viewer).
    from: i64,
    /// End of the day; without it, 24 hours after `from`.
    to: Option<i64>,
}

/// When the clocks go back, a day has 25 hours.
const LONGEST_DAY: i64 = DAY + 3600;

/// One day of a channel, up to now. Nothing is available beyond seven days back.
async fn programme(
    State(state): State<Ctx>,
    Query(q): Query<ProgrammeQuery>,
) -> Result<Json<Vec<Event>>, AppError> {
    let now = super::now_ms() / 1000;
    if !(now - 8 * DAY..=now).contains(&q.from) {
        return Err(AppError::BadRequest("Only the last seven days".into()));
    }
    let guide = &state.sunrise.guide;
    let to = q.to.unwrap_or(q.from + DAY);
    let to = to.min(q.from + LONGEST_DAY).min(now);
    Ok(Json(guide.between(&q.channel, q.from, to, now).await))
}

/// Added on the "Devices" page: from now on the interface shows it.
async fn add(State(state): State<Ctx>, Query(ap): Query<ActorParam>) -> StatusCode {
    set_up(&state, &ap, true)
}

async fn remove(State(state): State<Ctx>, Query(ap): Query<ActorParam>) -> StatusCode {
    super::close(&state);
    set_up(&state, &ap, false)
}

fn set_up(state: &Ctx, ap: &ActorParam, on: bool) -> StatusCode {
    setup::update(&state.db, |s| s.sunrise = on);
    db::log_event(
        &state.db,
        declared_actor(ap),
        "settings",
        if on { "add" } else { "remove" },
        Some("sunrise"),
        Some("ok"),
        "intern",
    );
    StatusCode::NO_CONTENT
}
