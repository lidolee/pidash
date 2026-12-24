//! Helpers shared by several API domains: the `actor` declaration, limits for strings and
//! timestamps and the allowlists of the audit log.
//!
//! All handlers return errors as [`crate::error::AppError`].

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, MutexGuard};

use crate::AppState;

pub(crate) use crate::extract::{declared_actor, ActorParam, JsonBody};

/// Held by everything a restart must not interrupt, and by the restart itself. The operations of
/// the backup also share one work folder, so there is at most one at a time.
pub(super) static BUSY: Mutex<()> = Mutex::const_new(());

/// Restarts ([`crate::helper::restart`]) as soon as `ready` is over, which leaves time for the
/// response, and no plugin is in the middle of something that began since the request. Until then
/// `busy` holds off everything else. What `ready` returns is kept until the end.
pub(super) fn restart<T: Send + 'static>(
    state: &Arc<AppState>,
    busy: MutexGuard<'static, ()>,
    what_for: &'static str,
    ready: impl Future<Output = T> + Send + 'static,
) {
    if cfg!(test) {
        return;
    }
    let own = state.clone();
    let exit = move || async move {
        let busy = || own.plugins.busy_until(&own, 0).is_some();
        crate::helper::restart(what_for, busy).await
    };
    tokio::spawn(before_exit(state.clone(), busy, ready, exit));
}

/// The wait of [`restart`], with the exit handed in. A plugin that panics when asked does not
/// hold the restart off ([`crate::plugins::Plugins::busy_until`] leaves it out).
pub(super) async fn before_exit<T, E: Future>(
    state: Arc<AppState>,
    busy: MutexGuard<'static, ()>,
    ready: impl Future<Output = T>,
    exit: impl FnOnce() -> E,
) {
    let _busy = busy;
    let _kept = ready.await;
    while state.plugins.busy_until(&state, 0).is_some() {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    exit().await;
}

// ------------------------------ Event log ------------------------------

/// Allowed values in the audit log. Deliberately few; anything else is rejected so that the log
/// stays factual.
pub(crate) const EVENT_ACTORS: &[&str] = &["manual", "automatic", "routine", "external", "system"];
pub(crate) const EVENT_CATEGORIES: &[&str] = &[
    "light", "desk", "display", "sensor", "audio", "ambient", "settings", "presence", "system",
];

/// Actors that a **reported** (network) event may declare. Deliberately narrow: a foreign client
/// must NOT pass itself off as `manual` (a person at the dashboard), `automatic` or `system`,
/// which would make the log forgeable. Only `routine` (the desk routine) and `external` (any
/// other observation).
pub(crate) const INGEST_ACTORS: &[&str] = &["routine", "external"];

/// Limits a reported timestamp to a plausible window: not older than the retention period (it
/// would be cleaned up at once) and only slightly in the future (clock skew). Anything else
/// becomes `now`.
pub(crate) fn clamp_ingest_ts(ts: Option<i64>, now: i64) -> i64 {
    match ts {
        Some(t) if t > now - 90 * 86_400 && t <= now + 300 => t,
        _ => now,
    }
}

/// Cuts a string to `max` characters (UTF-8 safe).
pub(crate) fn clamp_str(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::{clamp_ingest_ts, declared_actor, ActorParam};
    use crate::extract::DECLARABLE_ACTORS;

    fn actor(v: Option<&str>) -> ActorParam {
        ActorParam {
            actor: v.map(str::to_string),
        }
    }

    #[test]
    fn declared_actor_must_be_on_the_allowlist() {
        for a in DECLARABLE_ACTORS {
            assert_eq!(declared_actor(&actor(Some(a))), *a);
        }
        // Unknown, empty, missing or misspelled -> `external`.
        for v in [
            None,
            Some(""),
            Some("admin"),
            Some("Manual"),
            Some("manual "),
        ] {
            assert_eq!(declared_actor(&actor(v)), "external", "{v:?}");
        }
    }

    #[test]
    fn internal_actor_system_cannot_be_declared() {
        // A client must not impersonate the server (`system`).
        assert_eq!(declared_actor(&actor(Some("system"))), "external");
    }

    #[test]
    fn ingest_ts_is_limited() {
        let now = 1_000_000_000;
        // Missing -> now.
        assert_eq!(clamp_ingest_ts(None, now), now);
        // Plausible (recent) -> kept.
        assert_eq!(clamp_ingest_ts(Some(now - 3600), now), now - 3600);
        // Slightly in the future (clock skew) -> still fine.
        assert_eq!(clamp_ingest_ts(Some(now + 120), now), now + 120);
        // Too far in the future -> now.
        assert_eq!(clamp_ingest_ts(Some(now + 10_000), now), now);
        // Older than the retention period -> now.
        assert_eq!(clamp_ingest_ts(Some(now - 200 * 86_400), now), now);
        // Nonsense (<=0) -> now.
        assert_eq!(clamp_ingest_ts(Some(0), now), now);
        assert_eq!(clamp_ingest_ts(Some(-5), now), now);
    }
}
