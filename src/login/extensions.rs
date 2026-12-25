//! Whether the browser extension for Sunrise TV (extensions/sunrise-tv) works on the paired screens.
//! It is replaced only when Chrome gets around to it, and a version from before the accounts has no
//! token for its reports: it is refused, the picture stays blank, and nobody at the screen can tell
//! why. In memory only, with one entry per session that exists.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, Method};
use parking_lot::Mutex;

use super::clients::Kind;
use super::credentials::Caller;
use super::stored::Stored;
use super::Gate;

/// Where it reports to.
const SUNRISE: &str = "/api/v1/sunrise/";
/// It reports once an hour; without a report for this long the browser is off.
const REPORT_TTL: Duration = Duration::from_secs(3 * 3600);
/// Time for the extension to update itself: not while its window is open.
const UPDATE_GRACE: Duration = Duration::from_secs(12 * 3600);
/// An old one shows itself only when its window opens.
const REFUSED_TTL: Duration = Duration::from_secs(24 * 3600);
/// A new one can lack its token for a moment.
const REFUSED_GRACE: Duration = Duration::from_secs(60);

/// First and last time of the same observation.
#[derive(Clone, Copy)]
struct Span {
    first: Instant,
    last: Instant,
}

impl Span {
    fn seen(old: Option<Span>, now: Instant) -> Option<Span> {
        let first = old.map_or(now, |s| s.first);
        Some(Span { first, last: now })
    }

    fn counts(self, now: Instant, grace: Duration, ttl: Duration) -> bool {
        now.saturating_duration_since(self.first) >= grace
            && now.saturating_duration_since(self.last) < ttl
    }
}

#[derive(Default)]
struct Seen {
    name: String,
    /// Reports a version older than the one PiDash offers.
    outdated: Option<Span>,
    /// Refused because it sent no token.
    refused: Option<Span>,
}

#[derive(Default)]
pub struct Extensions(Mutex<HashMap<u32, Seen>>);

impl Extensions {
    /// The extension at the address of the screen `id` was refused without a token.
    pub(super) fn refused(&self, id: u32, name: &str, now: Instant) {
        let mut all = self.0.lock();
        let seen = all.entry(id).or_default();
        seen.name = name.into();
        seen.refused = Span::seen(seen.refused, now);
    }

    /// The extension in the browser with the session `id` gave its version.
    pub(super) fn reported(&self, id: u32, name: &str, outdated: bool, now: Instant) {
        let mut all = self.0.lock();
        let old = all.remove(&id).and_then(|s| s.outdated);
        if outdated {
            let seen = Seen {
                name: name.into(),
                outdated: Span::seen(old, now),
                refused: None,
            };
            all.insert(id, seen);
        }
    }

    /// The extension of the screen `id` has a valid token.
    pub(super) fn proved(&self, id: u32) {
        if let Some(seen) = self.0.lock().get_mut(&id) {
            seen.refused = None;
        }
    }

    /// Drops the sessions that no longer exist.
    pub(super) fn keep(&self, exists: impl Fn(u32) -> bool) {
        self.0.lock().retain(|id, _| exists(*id));
    }

    /// Names of the screens whose extension the owner has to look after, sorted.
    pub(crate) fn stale(&self, now: Instant) -> Vec<String> {
        let counts = |s: &Seen| {
            let is =
                |span: Option<Span>, grace, ttl| span.is_some_and(|s| s.counts(now, grace, ttl));
            is(s.outdated, UPDATE_GRACE, REPORT_TTL) || is(s.refused, REFUSED_GRACE, REFUSED_TTL)
        };
        let all = self.0.lock();
        let mut names: Vec<_> = all.values().filter(|s| counts(s)).collect();
        names.sort_by(|a, b| a.name.cmp(&b.name));
        names.into_iter().map(|s| s.name.clone()).collect()
    }
}

impl Gate {
    /// An extension without a token was refused: if a screen is paired from this address, its
    /// extension is too old to know the token. Nobody else can leave a trace here, so there are
    /// never more entries than screens.
    pub(super) fn extension_refused(
        &self,
        ip: IpAddr,
        m: &Method,
        path: &str,
        headers: &HeaderMap,
    ) {
        let report = m == Method::POST && path.starts_with(SUNRISE);
        if !report || headers.contains_key(header::AUTHORIZATION) {
            return;
        }
        let clients = self.clients();
        let here = clients.iter().filter(|c| c.kind == Kind::Screen);
        let here = here.filter(|c| c.addr == Some(ip));
        // Paired again: the older session is no longer in use.
        if let Some(c) = here.max_by_key(|c| c.id) {
            self.extensions.refused(c.id, &c.name, Instant::now());
        }
    }

    /// The extension gave its version; `caller` is the browser that shows the wall.
    pub(crate) fn extension_reported(&self, caller: Caller, outdated: bool) {
        let (Caller::Device(id) | Caller::Screen(id)) = caller else {
            return;
        };
        if let Some(c) = self.clients().iter().find(|c| c.id == id) {
            let now = Instant::now();
            self.extensions.reported(id, &c.name, outdated, now);
        }
    }

    pub(super) fn keep_extensions(&self, stored: &Stored) {
        self.extensions.keep(|id| stored.all().any(|c| c.id == id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);
    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn refused_counts_after_a_moment_until_it_works_or_a_day_has_passed() {
        let (e, t) = (Extensions::default(), Instant::now());
        e.refused(1, "Kitchen", t);
        assert!(
            e.stale(t).is_empty(),
            "a new one can lack its token briefly"
        );
        e.refused(1, "Kitchen", t + MIN);
        assert_eq!(e.stale(t + MIN), ["Kitchen"]);
        assert!(e.stale(t + 25 * HOUR).is_empty(), "browser off");
        e.proved(1);
        assert!(e.stale(t + MIN).is_empty());
        e.refused(1, "Kitchen", t);
        e.reported(1, "Kitchen", false, t + MIN);
        assert!(e.stale(t + MIN).is_empty(), "restarted with the new one");
    }

    #[test]
    fn outdated_counts_once_it_had_time_to_update_itself() {
        let (e, t) = (Extensions::default(), Instant::now());
        for h in 0..12 {
            e.reported(1, "Hall", true, t + h * HOUR);
            assert!(e.stale(t + h * HOUR).is_empty(), "{h} h");
        }
        e.reported(1, "Hall", true, t + 12 * HOUR);
        assert_eq!(e.stale(t + 12 * HOUR), ["Hall"]);
        assert!(e.stale(t + 15 * HOUR).is_empty(), "no more reports");
        e.reported(1, "Hall", false, t + 13 * HOUR);
        assert!(e.stale(t + 13 * HOUR).is_empty(), "updated");
    }

    #[test]
    fn only_existing_sessions_are_kept() {
        let (e, t) = (Extensions::default(), Instant::now());
        for (id, name) in [(1, "Hall"), (2, "Bath"), (3, "Attic")] {
            e.refused(id, name, t);
        }
        e.keep(|id| id != 2);
        assert_eq!(e.stale(t + MIN), ["Attic", "Hall"]);
    }
}
