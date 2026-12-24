//! IKEA DIRIGERA: lamps, plugs, motion sensors and the climate of the rooms. The lamp service
//! ([`crate::lights`]) talks to the hub; this plugin brings it along, pairs it and shows each wall
//! display the climate of its room.

use std::sync::Arc;

use axum::Router;

use super::{Forget, Plugin, Task};
use crate::lights::{self, hub, Hub};
use crate::live::{OnWall, Wall};
use crate::tools::Tools;
use crate::AppState;

mod api;
mod climate;

const ID: &str = "ikea";

#[derive(Default)]
pub(crate) struct Ikea {
    climate: Arc<climate::Climate>,
}

/// The core and the state of this plugin.
#[derive(Clone)]
pub(crate) struct Ctx {
    core: Arc<AppState>,
    pub(crate) climate: Arc<climate::Climate>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

impl Ikea {
    fn with(&self, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            climate: self.climate.clone(),
        }
    }
}

impl Plugin for Ikea {
    fn id(&self) -> &'static str {
        ID
    }

    fn lamp_hub(&self) -> Option<Hub> {
        Some(Hub {
            id: ID,
            groups: true,
        })
    }

    fn forget_owner(self: Arc<Self>, at: Forget) -> std::io::Result<()> {
        hub::forget_all(at)
    }

    /// Only the lamp service (package `pidash-lights`) reaches the hub.
    fn unavailable(&self, tools: &Tools) -> bool {
        lights::service_missing(tools)
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        api::router().with_state(self.with(state))
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let state = self.with(state);
        vec![Task::new("climate", move || climate::run(state.clone()))]
    }

    fn on_wall(&self, state: &AppState, wall: &Wall) -> Option<(&'static str, Box<dyn OnWall>)> {
        let viewer = climate::Viewer::new(state, self.climate.clone(), wall);
        Some((climate::EVENT, Box::new(viewer)))
    }
}

/// Feeds a device list to the plugin of `state` and gives a wall display a room.
#[cfg(test)]
pub(crate) fn prepare(state: &Arc<AppState>, devices: &str, wall: std::net::IpAddr, room: &str) {
    let ctx = state.plugins.find::<Ikea>().with(state);
    ctx.climate.take(devices, climate::now());
    climate::assign(&ctx, wall, Some(room.into())).unwrap();
}
