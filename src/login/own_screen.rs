//! The screen connected to the device itself is paired without a code, once, right after the first
//! account was created: until then it showed the code for that account, so it is the one the owner
//! stands in front of. Everything later goes through a code ([`super::screens`]); otherwise a screen
//! the owner removed would come back by itself.

use std::time::{Duration, Instant};

use super::Gate;
use crate::i18n;

/// The screen asks within seconds. A longer wait means that there is none.
const WAIT: Duration = Duration::from_secs(600);

/// Is the device's own screen expected, since when, and under which name?
#[derive(Default)]
pub(super) struct OwnScreen(Option<(Instant, String)>);

impl OwnScreen {
    fn expect(&mut self, name: String, now: Instant) {
        self.0 = Some((now, name));
    }

    /// The name for the screen, only once.
    fn take(&mut self, now: Instant) -> Option<String> {
        let (since, name) = self.0.take()?;
        (now.saturating_duration_since(since) < WAIT).then_some(name)
    }
}

impl Gate {
    /// Called just before the first account is stored, so that the screen cannot ask too early.
    pub(super) fn expect_own_screen(&self, lang: &str) {
        let name = i18n::server_text(lang, "own_screen");
        self.own_screen.lock().expect(name, Instant::now());
    }

    /// Pairs the device's own screen with the `code` it was just given, if it is still expected. Only
    /// for requests that [`crate::request::own_screen`] recognizes. If it fails, the screen shows the
    /// code like any other.
    pub(crate) fn pair_own_screen(&self, code: &str) {
        let Some(name) = self.own_screen.lock().take(Instant::now()) else {
            return;
        };
        if let Err(e) = self.pair(code, &name) {
            tracing::warn!(error = %e, "The device's own screen needs a code");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expected_once_and_not_for_long() {
        let t = Instant::now();
        let mut own = OwnScreen::default();
        assert!(own.take(t).is_none(), "not before there is an account");
        own.expect("Screen".into(), t);
        assert_eq!(own.take(t).as_deref(), Some("Screen"));
        assert!(own.take(t).is_none());
        own.expect("Screen".into(), t);
        assert!(own.take(t + WAIT).is_none());
    }
}
