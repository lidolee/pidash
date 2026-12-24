//! Philips Hue: the lamps and switches of a Hue bridge. The lamp service ([`crate::lights`]) talks
//! to it; this plugin brings the hub along and pairs it.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::Router;

use super::{Forget, Plugin};
use crate::error::AppError;
use crate::extract::{ActorParam, JsonBody};
use crate::lights::{self, hub, Hub};
use crate::tools::Tools;
use crate::AppState;

const ID: &str = "hue";

pub(crate) struct Hue;

impl Plugin for Hue {
    fn id(&self) -> &'static str {
        ID
    }

    fn lamp_hub(&self) -> Option<Hub> {
        Some(Hub {
            id: ID,
            groups: false,
        })
    }

    fn forget_owner(self: Arc<Self>, at: Forget) -> std::io::Result<()> {
        hub::forget_all(at)
    }

    /// Only the lamp service (package `pidash-lights`) reaches the hub.
    fn unavailable(&self, tools: &Tools) -> bool {
        lights::service_missing(tools)
    }

    fn routes(self: Arc<Self>, _state: &Arc<AppState>) -> Router<Arc<AppState>> {
        use axum::routing::post;
        Router::new().route("/api/v1/devices/hue", post(add).delete(remove))
    }
}

async fn add(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
    JsonBody(b): JsonBody<hub::Add>,
) -> Result<StatusCode, AppError> {
    hub::add(&state, ID, &ap, b).await
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Query(ap): Query<ActorParam>,
) -> Result<StatusCode, AppError> {
    hub::remove(&state, ID, &ap).await
}
