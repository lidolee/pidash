//! Samsung displays over the network ([`mdc`]): status and commands, and the way back to a
//! picture after a source change ([`recovery`]).

use std::sync::Arc;

use axum::Router;
use chrono::{DateTime, Utc};

use super::Plugin;
use crate::{setup, AppState};

mod api;
mod mdc;
mod recovery;

#[derive(Default)]
pub(crate) struct Displays {
    recoveries: Arc<recovery::Recoveries>,
}

/// The core and the state of this plugin.
#[derive(Clone)]
pub(crate) struct Ctx {
    core: Arc<AppState>,
    pub(crate) displays: Arc<recovery::Recoveries>,
}

impl std::ops::Deref for Ctx {
    type Target = AppState;
    fn deref(&self) -> &AppState {
        &self.core
    }
}

impl Displays {
    fn with(&self, core: &Arc<AppState>) -> Ctx {
        Ctx {
            core: core.clone(),
            displays: self.recoveries.clone(),
        }
    }
}

/// `stop` is empty on purpose: a recovery that has switched a display off must switch it on again,
/// so the sleep timer may not end it.
impl Plugin for Displays {
    fn id(&self) -> &'static str {
        "displays"
    }

    fn routes(self: Arc<Self>, state: &Arc<AppState>) -> Router<Arc<AppState>> {
        api::router().with_state(self.with(state))
    }

    /// The list counts, not what was noted with it: a restored backup or an older version may
    /// have changed only the list.
    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        if let Ok(list) = api::load_config(&state.db) {
            setup::update(&state.db, |s| s.displays = !list.is_empty());
        }
    }

    /// A restart in the middle of a power cycle would leave the display off.
    fn busy_until(&self, _: &AppState, _: DateTime<Utc>, _: i64) -> Option<String> {
        let dark = self.recoveries.is_dark();
        dark.then(|| "A display is being switched on again. Please try again in a moment.".into())
    }

    fn check_restored(&self, copy: &rusqlite::Connection) -> rusqlite::Result<usize> {
        mdc::check_restored(copy)
    }
}

#[cfg(test)]
pub(crate) fn of(state: &Arc<AppState>) -> Ctx {
    state.plugins.find::<Displays>().with(state)
}
