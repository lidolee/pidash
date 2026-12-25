//! The code for the first account. It is only shown on the device itself (screen or `pidash
//! setup-code`): whoever knows it has access to the device. So nobody else in the home network can be
//! faster than the owner.

use std::time::Instant;

use super::shown_code::ShownCode;
use super::stored::State;
use super::Gate;
use crate::error::AppError;

/// Many wrong ones are allowed, because a device can wait for its owner for weeks. When they are used
/// up, the device shows a new code the next time someone looks.
pub(super) type Setup = ShownCode<200>;

impl Gate {
    /// The code for the first account, to be shown on the device; `None`: there already is one.
    pub(crate) fn setup_code(&self) -> Result<Option<String>, AppError> {
        match self.state() {
            State::Setup { .. } => self.setup.lock().show(Instant::now()).map(Some),
            _ => Ok(None),
        }
    }
}
