//! Standing desk: a routine on a PC moves it, PiDash shows, skips and pauses the next move
//! ([`control`]).

use std::sync::Arc;

use axum::Router;
use parking_lot::Mutex;

use super::Plugin;
use crate::AppState;

mod api;
mod control;

#[derive(Default)]
pub(crate) struct Desk {
    /// When the routine last polled (epoch seconds, 0 = never).
    last_poll: Mutex<i64>,
    ctl: Mutex<control::DeskCtl>,
}

/// The core and the state of this plugin.
#[derive(Clone)]
struct Ctx {
    core: Arc<AppState>,
    desk: Arc<Desk>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

/// `stop` is empty on purpose: the desk only moves when the routine asks here, and a pause is
/// meant to outlast a restart and the sleep timer.
impl Plugin for Desk {
    fn id(&self) -> &'static str {
        "desk"
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        api::router().with_state(Ctx {
            core: state.clone(),
            desk: self,
        })
    }

    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        *self.ctl.lock() = control::DeskCtl::load(&state.db);
    }
}
