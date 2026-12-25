//! `/api/v1/start`: progress of the setup assistant ([`crate::start`]) and the location of the phone.
//! The settings use the same routes.

use std::sync::Arc;

use axum::extract::{Extension, State};
use axum::http::HeaderMap;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::shared::JsonBody;
use crate::login::{Kind, Visitor};
use crate::start::{self, Have, Now, Step};
use crate::{i18n, relay, wall_language, AppState};

pub(super) fn router() -> axum::Router<Arc<AppState>> {
    use axum::routing::{get, post};
    axum::Router::new()
        .route("/api/v1/start", get(current).post(go))
        .route("/api/v1/start/again", post(again))
        .route("/api/v1/start/locate", get(locate))
}

#[derive(Serialize)]
struct StartDto {
    #[serde(flatten)]
    now: Now,
    have: Have,
}

async fn answer(s: &AppState, v: &Visitor) -> Json<StartDto> {
    let clients = v.gate.clients();
    let setup = super::devices::set_up(s).await;
    let have = Have {
        place: s.settings.read().has_place(),
        sound: setup.speaker || start::heard(&s.db),
        calendar: s.plugins.set_up("calendar", s),
        screens: clients.iter().any(|c| c.kind == Kind::Screen),
        devices: setup.lights() || setup.desk || setup.sunrise || setup.displays,
    };
    let now = start::now(&s.db, have, v.gate.keys_waiting(), s.plugins.off());
    Json(StartDto { now, have })
}

async fn current(
    State(s): State<Arc<AppState>>,
    Extension(v): Extension<Visitor>,
) -> Json<StartDto> {
    answer(&s, &v).await
}

#[derive(Deserialize)]
struct GoReq {
    step: Step,
    /// Closed: `/home` no longer leads here until the setup is continued.
    #[serde(default)]
    paused: bool,
    /// The call to prayer was heard during the sound test.
    #[serde(default)]
    heard: bool,
}

async fn go(
    State(s): State<Arc<AppState>>,
    Extension(v): Extension<Visitor>,
    headers: HeaderMap,
    JsonBody(to): JsonBody<GoReq>,
) -> Json<StartDto> {
    if to.heard {
        start::note_heard(&s.db);
    }
    // Before the step: the last one ends the setup. Writing the file blocks.
    let lang = i18n::language(&s.settings.read().language, &headers);
    let state = s.clone();
    let _ = tokio::task::spawn_blocking(move || wall_language::adopt(&state, lang)).await;
    start::go_to(&s.db, to.step, to.paused);
    answer(&s, &v).await
}

/// From the settings: start over.
async fn again(State(s): State<Arc<AppState>>, Extension(v): Extension<Visitor>) -> Json<StartDto> {
    start::again(&s.db, v.gate.keys_waiting());
    answer(&s, &v).await
}

#[derive(Serialize)]
struct LocateDto {
    /// Page that asks the browser for its location; `null`: not available (yet).
    url: Option<String>,
}

async fn locate(Extension(v): Extension<Visitor>) -> Json<LocateDto> {
    let own = v.gate.google.client().map(|c| c.relay().to_string());
    let url = relay::locate(own).await;
    Json(LocateDto { url })
}
