//! Which groups give a warning signal at the moment. A second call for the same group learns here
//! what became of the first one.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use tokio::sync::watch;

use super::LightError;

/// What the first switching command led to: the estimated end of the warning.
type Outcome = Result<Instant, LightError>;

/// The groups that are blinking, each with the outcome of its first command once it is known.
#[derive(Clone, Default)]
pub struct Blinking(Arc<Mutex<HashMap<String, Running>>>);

pub(crate) enum Begin {
    First(Blink),
    Running(Running),
}

/// One blink in progress. Dropping it releases the group on EVERY path (early error return,
/// panic, or a future dropped by the outer `TimeoutLayer`): a group that stayed marked would
/// swallow every later warning signal.
pub(crate) struct Blink {
    all: Blinking,
    group: String,
    outcome: watch::Sender<Option<Outcome>>,
}

/// The blink of someone else.
#[derive(Clone)]
pub(crate) struct Running(watch::Receiver<Option<Outcome>>);

impl Blinking {
    pub(crate) fn begin(&self, group: &str) -> Begin {
        match self.0.lock().entry(group.to_string()) {
            Entry::Occupied(running) => Begin::Running(running.get().clone()),
            Entry::Vacant(free) => {
                let (outcome, waiting) = watch::channel(None);
                free.insert(Running(waiting));
                Begin::First(Blink {
                    all: self.clone(),
                    group: group.to_string(),
                    outcome,
                })
            }
        }
    }
}

impl Blink {
    pub(crate) fn group(&self) -> &str {
        &self.group
    }

    /// The first switching command is through.
    pub(crate) fn started(&self, outcome: Outcome) {
        self.outcome.send_replace(Some(outcome));
    }
}

impl Drop for Blink {
    fn drop(&mut self) {
        self.all.0.lock().remove(&self.group);
    }
}

impl Running {
    /// Waits for the first switching command; `None` if that blink ended before it was through.
    pub(crate) async fn outcome(mut self) -> Option<Outcome> {
        self.0.wait_for(Option::is_some).await.ok()?.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_blinks_once_and_is_released_on_drop() {
        let all = Blinking::default();
        let first = all.begin("ceiling");
        assert!(matches!(first, Begin::First(_)));
        assert!(matches!(all.begin("ceiling"), Begin::Running(_)));
        assert!(matches!(all.begin("den"), Begin::First(_)));
        drop(first);
        assert!(matches!(all.begin("ceiling"), Begin::First(_)));
    }
}
