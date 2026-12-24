//! Sit-stand desk: show, skip and pause the next move.
//!
//! **Who knows what:** a routine on the PC keeps the rhythm (e.g. every 20 min, paused when
//! nobody is there). It polls the Pi about every 5 s via
//! `GET /api/v1/automations/desk/trigger`, which carries both directions:
//! - **Routine → Pi** (query, optional): `next_s` = seconds until the next move, `state` =
//!   `running` | `paused`, `reason` = why it is paused. Without these fields (older routine)
//!   the Pi does not know the time and says so instead of guessing.
//! - **Pi → routine** (reply): `skip: true` exactly once = leave out the upcoming move and
//!   start a new period; `pause_s` = remaining pause in seconds (relative, so that differing
//!   clocks on the two machines do not matter).
//!
//! This module holds only the pure state (testable); HTTP is in [`super::api`].

use serde::{Deserialize, Serialize};

/// After this many seconds without a poll the routine counts as unreachable.
pub const ALIVE_S: i64 = 15;
/// kv key: end of the pause in epoch seconds of the Pi (0 = none).
pub const KV_PAUSE_UNTIL: &str = "desk.pause_until";
/// Allowed pause durations in hours (0 = end the pause).
pub const PAUSE_HOURS: [u32; 4] = [0, 1, 2, 4];

/// What the routine reported with its last poll.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub next_s: Option<i64>,
    pub state: Option<String>,
    pub reason: Option<String>,
    /// Time of the report (epoch seconds of the Pi).
    pub at: i64,
}

/// Control state on the Pi.
#[derive(Debug, Default)]
pub struct DeskCtl {
    /// When a single move was requested. Expires after [`ALIVE_S`]: the desk must not move
    /// hours later just because the PC is only then switched on.
    trigger: Option<i64>,
    skip: bool,
    pause_until: i64,
    report: Option<Report>,
}

/// Optional fields sent by the routine with its poll.
#[derive(Debug, Default, Deserialize)]
pub struct PollQuery {
    pub next_s: Option<i64>,
    pub state: Option<String>,
    pub reason: Option<String>,
}

/// Reply to the routine's poll (fields in alphabetical order).
#[derive(Debug, PartialEq, Serialize)]
pub struct PollReply {
    pub pause_s: i64,
    /// Perform exactly one move.
    pub pending: bool,
    pub skip: bool,
}

/// State for the web app (fields in alphabetical order).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeskStatus {
    /// The routine has polled within the last [`ALIVE_S`] seconds.
    pub alive: bool,
    pub last_poll_age_s: Option<i64>,
    /// Seconds until the next move; `None` = unknown, paused or routine unreachable.
    pub next_in_s: Option<i64>,
    /// Remaining pause (set from here), 0 = none.
    pub pause_s: i64,
    /// Reason for a pause as reported by the routine (e.g. "nobody at the computer").
    pub reason: Option<String>,
    pub skip_pending: bool,
    /// `running` | `paused` according to the routine; `None` = it reports nothing.
    pub state: Option<String>,
}

fn clean_reason(r: Option<String>) -> Option<String> {
    let r = r?.trim().to_string();
    if r.is_empty() || r.chars().count() > 80 || r.chars().any(char::is_control) {
        return None;
    }
    Some(r)
}

impl DeskCtl {
    /// Poll by the routine: remember its report and reply. This consumes a requested single
    /// move and a skip (exactly once).
    pub fn on_poll(&mut self, now: i64, q: PollQuery) -> PollReply {
        let state = q.state.filter(|s| s == "running" || s == "paused");
        let next_s = q.next_s.filter(|n| (0..=86_400).contains(n));
        if next_s.is_some() || state.is_some() {
            self.report = Some(Report {
                next_s,
                state,
                reason: clean_reason(q.reason),
                at: now,
            });
        }
        PollReply {
            pause_s: self.pause_s(now),
            pending: self
                .trigger
                .take()
                .is_some_and(|t| (0..ALIVE_S).contains(&(now - t))),
            skip: std::mem::take(&mut self.skip),
        }
    }

    /// Requests a single move.
    pub fn trigger(&mut self, now: i64) {
        self.trigger = Some(now);
    }

    pub fn skip_next(&mut self) {
        self.skip = true;
    }

    /// Pauses for `hours` hours (0 = end the pause). `false` if the duration is not allowed.
    pub fn pause(&mut self, now: i64, hours: u32) -> bool {
        if !PAUSE_HOURS.contains(&hours) {
            return false;
        }
        self.pause_until = if hours == 0 {
            0
        } else {
            now + i64::from(hours) * 3600
        };
        true
    }

    /// Control state after a restart: the pause is stored in the database
    /// ([`KV_PAUSE_UNTIL`]), otherwise the desk would move in the middle of it.
    pub fn load(db: &crate::db::Db) -> Self {
        let pause_until = crate::db::kv_get(db, KV_PAUSE_UNTIL)
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|t| *t > 0)
            .unwrap_or(0);
        Self {
            pause_until,
            ..Self::default()
        }
    }

    /// End of the current pause (epoch seconds, 0 = none), for saving.
    pub fn pause_until(&self) -> i64 {
        self.pause_until
    }

    pub fn pause_s(&self, now: i64) -> i64 {
        (self.pause_until - now).max(0)
    }

    pub fn status(&self, now: i64, last_poll: i64) -> DeskStatus {
        let alive = last_poll > 0 && now - last_poll < ALIVE_S;
        let pause_s = self.pause_s(now);
        let r = self.report.as_ref();
        let running = r.and_then(|r| r.state.as_deref()) == Some("running");
        let next_in_s = match r {
            Some(r) if alive && running && pause_s == 0 => {
                r.next_s.map(|n| (n - (now - r.at)).max(0))
            }
            _ => None,
        };
        DeskStatus {
            alive,
            last_poll_age_s: (last_poll > 0).then_some(now - last_poll),
            next_in_s,
            pause_s,
            reason: r.and_then(|r| r.reason.clone()),
            skip_pending: self.skip,
            state: r.and_then(|r| r.state.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(next: Option<i64>, state: Option<&str>, reason: Option<&str>) -> PollQuery {
        PollQuery {
            next_s: next,
            state: state.map(str::to_string),
            reason: reason.map(str::to_string),
        }
    }

    #[test]
    fn countdown_from_the_routines_report() {
        let mut c = DeskCtl::default();
        c.on_poll(1000, q(Some(600), Some("running"), None));
        let s = c.status(1030, 1030);
        assert!(s.alive);
        assert_eq!(s.next_in_s, Some(570), "600 s reported, 30 s passed");
        assert_eq!(
            c.status(2000, 1030).next_in_s,
            None,
            "routine silent -> unknown"
        );
    }

    #[test]
    fn nothing_is_guessed_without_a_report() {
        let mut c = DeskCtl::default();
        c.on_poll(1000, PollQuery::default());
        let s = c.status(1001, 1000);
        assert!(s.alive);
        assert_eq!((s.next_in_s, s.state), (None, None));
    }

    #[test]
    fn skip_exactly_once() {
        let mut c = DeskCtl::default();
        c.skip_next();
        assert!(c.status(1, 1).skip_pending);
        assert!(c.on_poll(1, PollQuery::default()).skip);
        assert!(!c.on_poll(2, PollQuery::default()).skip);
    }

    #[test]
    fn single_move_exactly_once_and_never_late() {
        let mut c = DeskCtl::default();
        let poll = |c: &mut DeskCtl, now| c.on_poll(now, PollQuery::default()).pending;
        c.trigger(1000);
        assert!(poll(&mut c, 1005));
        assert!(!poll(&mut c, 1006));
        c.trigger(2000);
        assert!(!poll(&mut c, 2000 + ALIVE_S), "PC was off");
        assert!(!poll(&mut c, 2001), "expired stays expired");
    }

    #[test]
    fn pause_is_relative_and_can_be_ended() {
        let mut c = DeskCtl::default();
        assert!(c.pause(1000, 2));
        assert_eq!(c.on_poll(1600, PollQuery::default()).pause_s, 7200 - 600);
        c.on_poll(1600, q(Some(300), Some("running"), None));
        assert_eq!(
            c.status(1600, 1600).next_in_s,
            None,
            "paused -> no countdown"
        );
        assert!(c.pause(1700, 0));
        assert_eq!(c.pause_s(1700), 0);
        assert!(!c.pause(1700, 3), "only 1/2/4 h");
    }

    #[test]
    fn reports_are_validated() {
        let mut c = DeskCtl::default();
        c.on_poll(1, q(Some(-5), Some("broken"), Some("a\nb")));
        assert_eq!(c.status(1, 1).state, None);
        c.on_poll(2, q(None, Some("paused"), Some("nobody at the computer")));
        let s = c.status(2, 2);
        assert_eq!(s.state.as_deref(), Some("paused"));
        assert_eq!(s.reason.as_deref(), Some("nobody at the computer"));
    }
}
