//! `/api/appointments` for the wall displays; `/api/v1/profile/connections…` and
//! `/api/v1/profile/outlook`: calendars by link, Google and Outlook accounts. The latter are for
//! the owner only; links and tokens are never returned.

use std::sync::Arc;

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::accounts::Provider;
use super::{feeds, google, microsoft, Appt, Ctx};
use crate::error::AppError;
use crate::extract::JsonBody;
use crate::login::Visitor;
use crate::{assets, AppState};

type Done = Result<StatusCode, AppError>;

pub(super) fn router() -> axum::Router<Ctx> {
    use axum::routing::{delete, get, post, put};
    axum::Router::new()
        .route("/api/appointments", get(appointments))
        .route("/api/v1/profile/connections", get(list))
        .route("/api/v1/profile/connections", post(add))
        .route("/api/v1/profile/connections/{id}", put(select))
        .route("/api/v1/profile/connections/{id}", delete(remove))
        .route("/api/v1/profile/outlook", get(progress))
        .route("/api/v1/profile/outlook", post(start))
        .route("/api/v1/profile/outlook", delete(cancel))
}

/// The settings page; it is part of the one document of the app.
pub(super) fn page() -> axum::Router<Arc<AppState>> {
    use axum::routing::get;
    axum::Router::new().route("/settings/calendars", get(assets::page_app))
}

/// Upcoming appointments; 503 until the calendar has been loaded once (otherwise it would look
/// like "no appointments"). The list is empty when no calendar is set up.
async fn appointments(State(s): State<Ctx>) -> Result<Json<Vec<Appt>>, AppError> {
    let tz = s.settings.read().tz();
    let list = s.calendar.now.read().upcoming(chrono::Utc::now(), tz);
    list.map(Json)
        .ok_or_else(|| AppError::Unavailable("The calendar has not been loaded yet.".into()))
}

#[derive(Serialize)]
struct ListDto {
    /// Whether signing in to Google and to Outlook is possible here. Otherwise only links work.
    google: bool,
    outlook: bool,
    connections: Vec<feeds::Connection>,
}

async fn list(
    State(s): State<Ctx>,
    Extension(v): Extension<Visitor>,
) -> Result<Json<ListDto>, AppError> {
    v.owner()?;
    let connections = feeds::connections(&s.calendar.now.read());
    Ok(Json(ListDto {
        google: s.infra.google.client().is_some(),
        outlook: microsoft::available(&s),
        connections,
    }))
}

#[derive(Deserialize)]
struct AddReq {
    provider: Provider,
    url: String,
}

async fn add(
    State(s): State<Ctx>,
    Extension(v): Extension<Visitor>,
    JsonBody(q): JsonBody<AddReq>,
) -> Done {
    v.owner()?;
    feeds::add_link(&s, q.provider, &q.url, || v.owner()).await?;
    v.gate.log("calendar connected", label(q.provider));
    Ok(StatusCode::NO_CONTENT)
}

fn label(p: Provider) -> &'static str {
    match p {
        Provider::Google => "Google",
        Provider::Outlook => "Outlook",
        Provider::Apple => "Apple",
        Provider::Other => "calendar link",
    }
}

#[derive(Deserialize)]
struct SelectReq {
    /// These calendars are off, all others on.
    off: Vec<String>,
}

async fn select(
    State(s): State<Ctx>,
    Extension(v): Extension<Visitor>,
    Path(id): Path<String>,
    JsonBody(q): JsonBody<SelectReq>,
) -> Done {
    v.owner()?;
    feeds::turn_off(&s, &id, q.off)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct RemovedDto {
    /// `false`: forgotten here, but Google did not confirm that the consent was revoked.
    revoked: bool,
}

async fn remove(
    State(s): State<Ctx>,
    Extension(v): Extension<Visitor>,
    Path(id): Path<String>,
) -> Result<Json<RemovedDto>, AppError> {
    v.owner()?;
    let (provider, revoked) = google::disconnect(&s, &id).await?;
    v.gate.log("calendar disconnected", label(provider));
    Ok(Json(RemovedDto { revoked }))
}

/// The sign-in in progress or just finished; `null` if there is none.
async fn progress(
    State(s): State<Ctx>,
    Extension(v): Extension<Visitor>,
) -> Result<Json<Option<microsoft::Progress>>, AppError> {
    v.owner()?;
    Ok(Json(microsoft::progress(&s)))
}

#[derive(Deserialize)]
struct StartReq {
    /// Renew this connection instead of adding a new one.
    connection: Option<String>,
}

async fn start(
    State(s): State<Ctx>,
    Extension(v): Extension<Visitor>,
    JsonBody(q): JsonBody<StartReq>,
) -> Result<Json<microsoft::Progress>, AppError> {
    v.owner()?;
    let progress = microsoft::start(&s, q.connection).await?;
    v.owner().inspect_err(|_| microsoft::cancel(&s))?;
    v.gate.log("calendar sign-in started", "Outlook");
    Ok(Json(progress))
}

async fn cancel(State(s): State<Ctx>, Extension(v): Extension<Visitor>) -> Done {
    v.owner()?;
    microsoft::cancel(&s);
    Ok(StatusCode::NO_CONTENT)
}
