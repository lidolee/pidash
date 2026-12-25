//! YouTube protection: ONE process-wide gate in front of every yt-dlp call.
//!
//! YouTube flags an IP address ("Sign in to confirm you're not a bot") that resolves too often
//! in quick succession. Every yt-dlp start (live TV, downloads, listing, search) is therefore
//! subject to:
//!
//! - **Block:** if YouTube demands the bot check for downloads, metadata, listing or search,
//!   THESE calls are suspended for [`BLOCK_MS`] (6 h). The time is stored in the kv
//!   ([`KV_BLOCKED_UNTIL`]) and survives a restart. Live TV never triggers the block and is never
//!   affected by it: in practice, rejection and success alternate from call to call for the same
//!   station. A successful call lifts the block.
//! - **Cap:** at most [`MAX_PER_HOUR`] calls per sliding hour and purpose ([`Purpose`]). Each
//!   purpose counts separately: a large playlist in the background takes nothing away from live
//!   TV or search.
//!
//! Calls are refused WITHOUT starting a process, with a clear message ([`Refusal`]). The logic
//! ([`GateState`]) is pure, with the time as a parameter (testable).

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};

use chrono_tz::Tz;
use parking_lot::{Mutex, RwLock};

use crate::config::Settings;
use crate::db::{self, Db};

/// How long yt-dlp is suspended after a bot check (ms).
pub const BLOCK_MS: i64 = 6 * 3600 * 1000;
/// Sliding window of the caps (ms).
pub const WINDOW_MS: i64 = 3600 * 1000;
/// Maximum number of calls per window and purpose.
pub const MAX_PER_HOUR: usize = 40;
/// kv: blocked until (Unix ms; `0` = not blocked).
pub const KV_BLOCKED_UNTIL: &str = "yt_blocked_until_ms";

/// What yt-dlp is started for (determines the cap and whether it can trigger the block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Resolve stream URLs for live TV (never blocked, never triggers the block).
    LiveTv,
    /// Load a track in the background (the block applies).
    Download,
    /// Everything else: metadata, listing, search (the block applies).
    Other,
}

/// Why yt-dlp must not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    /// Blocked after a bot check until `until_ms` (never live TV).
    Blocked { until_ms: i64 },
    /// Hourly cap reached, free again from `free_at_ms`.
    Cap { free_at_ms: i64 },
}

impl Denied {
    /// From this time (Unix ms) a call would be allowed again.
    pub fn until_ms(&self) -> i64 {
        match *self {
            Denied::Blocked { until_ms } => until_ms,
            Denied::Cap { free_at_ms } => free_at_ms,
        }
    }
}

/// Time of day in the zone of the settings (HH:MM) for messages. The clock of the system may
/// run in another one.
fn hhmm(ms: i64, zone: Tz) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.with_timezone(&zone).format("%H:%M").to_string())
        .unwrap_or_else(|| "?".into())
}

/// A [`Denied`] with the zone in which its message gives the time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    why: Denied,
    zone: Tz,
}

impl Refusal {
    /// See [`Denied::until_ms`].
    pub fn until_ms(&self) -> i64 {
        self.why.until_ms()
    }
}

impl std::fmt::Display for Refusal {
    /// Shown like this in the UI. Fixed wording: [`error_kind`] recognizes "YouTube paused" as
    /// `bot_check` and "YouTube limit" as `rate_limited`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = hhmm(self.until_ms(), self.zone);
        match self.why {
            Denied::Blocked { .. } => write!(f, "YouTube paused until {at} (bot check)"),
            Denied::Cap { .. } => write!(
                f,
                "YouTube limit reached ({MAX_PER_HOUR} per hour), continues at {at}"
            ),
        }
    }
}

/// Short cause of an error, suitable for the UI, from a yt-dlp or ffmpeg message (the full
/// message is in the journal). `None` = nothing known.
pub fn error_kind(msg: &str) -> Option<&'static str> {
    let m = msg.to_lowercase();
    if m.contains("youtube paused") {
        // Our own message ([`Denied::Blocked`]): yt-dlp did not run at all, but the cause is
        // the earlier bot check.
        Some("bot_check")
    } else if m.contains("youtube limit") {
        // Our own message: hourly cap reached.
        Some("rate_limited")
    } else if m.contains("confirm you") && m.contains("not a bot") {
        // Wording: "Sign in to confirm you're not a bot".
        Some("bot_check")
    } else if m.contains("sign in") || m.contains("login required") || m.contains("private video") {
        Some("login_required")
    } else if m.contains("video unavailable")
        || m.contains("live event has ended")
        || m.contains("is not available")
        || m.contains("has been removed")
    {
        Some("unavailable")
    } else if m.contains("timed out") || m.contains("timeout") {
        Some("timeout")
    } else if m.contains("unable to download")
        || m.contains("connection")
        || m.contains("network is unreachable")
        || m.contains("name or service not known")
    {
        Some("network")
    } else {
        None
    }
}

/// Does this yt-dlp message trigger the block? Only the bot check does. Never for live TV:
/// there the check hits individual videos, and the supervisor retries a limited number of times
/// (2, 4, 8, 16 s) before slowing down.
pub fn trips(msg: &str, purpose: Purpose) -> bool {
    purpose != Purpose::LiveTv && error_kind(msg) == Some("bot_check")
}

/// Pure state of the gate (time as a parameter).
#[derive(Debug, Default)]
pub struct GateState {
    /// Blocked until (Unix ms; ≤ now = open).
    blocked_until_ms: i64,
    /// Admitted calls within the window (time, purpose), oldest first.
    calls: VecDeque<(i64, Purpose)>,
}

impl GateState {
    /// Forgets calls outside the window. What lies in the future was noted while the clock ran
    /// ahead and counts no more.
    fn prune(&mut self, now_ms: i64) {
        self.calls
            .retain(|(t, _)| (0..WINDOW_MS).contains(&(now_ms - t)));
    }

    /// Is the block active? One that ends later than a new one would was noted while the clock ran
    /// ahead and does not count. It is only passed over: after a start without the right time the
    /// clock may be far behind, and then the block holds again as soon as the clock is set.
    fn is_blocked(&self, now_ms: i64) -> bool {
        (1..=BLOCK_MS).contains(&(self.blocked_until_ms - now_ms))
    }

    /// Checks without counting. The block never applies to live TV, the cap applies to each
    /// purpose separately.
    pub fn check(&mut self, now_ms: i64, purpose: Purpose) -> Result<(), Denied> {
        self.prune(now_ms);
        if purpose != Purpose::LiveTv && self.is_blocked(now_ms) {
            return Err(Denied::Blocked {
                until_ms: self.blocked_until_ms,
            });
        }
        let mut same = self.calls.iter().filter(|(_, p)| *p == purpose);
        if let Some((oldest, _)) = same.next() {
            if same.count() + 1 >= MAX_PER_HOUR {
                return Err(Denied::Cap {
                    free_at_ms: oldest + WINDOW_MS,
                });
            }
        }
        Ok(())
    }

    /// Checks and, if allowed, counts the call.
    pub fn admit(&mut self, now_ms: i64, purpose: Purpose) -> Result<(), Denied> {
        self.check(now_ms, purpose)?;
        self.calls.push_back((now_ms, purpose));
        Ok(())
    }

    /// Bot check reported: block for [`BLOCK_MS`]; returns the end.
    pub fn trip(&mut self, now_ms: i64) -> i64 {
        self.blocked_until_ms = now_ms + BLOCK_MS;
        self.blocked_until_ms
    }

    /// A call succeeded: any block is obsolete, also one that is only passed over. `true` if one
    /// was lifted.
    pub fn clear(&mut self, now_ms: i64) -> bool {
        let was = now_ms < self.blocked_until_ms;
        self.blocked_until_ms = 0;
        was
    }

    /// Active block until (Unix ms).
    pub fn blocked_until(&self, now_ms: i64) -> Option<i64> {
        self.is_blocked(now_ms).then_some(self.blocked_until_ms)
    }

    /// Takes over a stored block (startup).
    pub fn set_blocked_until(&mut self, until_ms: i64) {
        self.blocked_until_ms = until_ms;
    }
}

/// The gate with a clock and kv storage. There is exactly one in operation
/// ([`YtGate::global`]); tests build their own.
#[derive(Default)]
pub struct YtGate {
    state: Mutex<GateState>,
    /// kv for [`KV_BLOCKED_UNTIL`] and the settings with the time zone (from
    /// [`YtGate::attach`]).
    attached: Mutex<Option<(Db, SharedSettings)>>,
}

type SharedSettings = Arc<RwLock<Settings>>;

impl std::fmt::Debug for YtGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("YtGate")
            .field("state", &*self.state.lock())
            .finish_non_exhaustive()
    }
}

static GLOBAL: LazyLock<Arc<YtGate>> = LazyLock::new(|| Arc::new(YtGate::default()));

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

impl YtGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process-wide gate (all `Tools::from_env`/`Tools::default`).
    pub fn global() -> Arc<YtGate> {
        GLOBAL.clone()
    }

    /// Attaches kv and settings and takes over a stored block (startup).
    pub fn attach(&self, db: &Db, settings: &SharedSettings) {
        *self.attached.lock() = Some((db.clone(), settings.clone()));
        match db::try_kv_get(db, KV_BLOCKED_UNTIL) {
            Ok(v) => {
                let until = v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                self.state.lock().set_blocked_until(until);
                let blocked = self.state.lock().blocked_until(now_ms());
                if let Some(until) = blocked {
                    tracing::warn!(
                        until = %hhmm(until, self.zone()),
                        "YouTube block restored from the DB: yt-dlp is suspended until then"
                    );
                }
            }
            Err(e) => tracing::error!(error = %e, "cannot read the YouTube block"),
        }
    }

    fn zone(&self) -> Tz {
        let attached = self.attached.lock();
        attached.as_ref().map_or(Tz::UTC, |(_, s)| s.read().tz())
    }

    fn refusal(&self, why: Denied) -> Refusal {
        let zone = self.zone();
        Refusal { why, zone }
    }

    fn persist(&self, until_ms: i64) {
        if let Some((db, _)) = self.attached.lock().as_ref() {
            if let Err(e) = db::try_kv_set(db, KV_BLOCKED_UNTIL, &until_ms.to_string()) {
                tracing::error!(error = %e, "cannot save the YouTube block");
            }
        }
    }

    /// May yt-dlp start now? Counts the call if allowed.
    pub fn admit(&self, purpose: Purpose) -> Result<(), Refusal> {
        let r = self.state.lock().admit(now_ms(), purpose);
        let r = r.map_err(|why| self.refusal(why));
        if let Err(d) = &r {
            tracing::info!(?purpose, reason = %d, "yt-dlp refused (YouTube protection)");
        }
        r
    }

    /// Why a call for `purpose` would be refused now (`None` = allowed). Counts nothing
    /// (download worker: pause instead of an attempt).
    pub fn closed(&self, purpose: Purpose) -> Option<Refusal> {
        let why = self.state.lock().check(now_ms(), purpose).err()?;
        Some(self.refusal(why))
    }

    /// Active block until (Unix ms), for tests.
    #[cfg(test)]
    pub fn blocked_until_ms(&self) -> Option<i64> {
        self.state.lock().blocked_until(now_ms())
    }

    /// yt-dlp failed with `msg`: block on a bot check (not for live TV, see [`trips`]). `true`
    /// = block set.
    pub fn report_failure(&self, msg: &str, purpose: Purpose) -> bool {
        if !trips(msg, purpose) {
            return false;
        }
        let until = self.state.lock().trip(now_ms());
        self.persist(until);
        tracing::warn!(
            ?purpose,
            until = %hhmm(until, self.zone()),
            "YouTube demands the bot check: downloads, search and listing are suspended for 6 h (live TV not affected)"
        );
        true
    }

    /// yt-dlp succeeded: lifts an active block (the IP address is free again).
    pub fn report_success(&self) {
        if self.state.lock().clear(now_ms()) {
            self.persist(0);
            tracing::info!("YouTube responds again: block lifted");
        }
    }

    /// Sets the block immediately (tests).
    #[cfg(test)]
    pub fn trip_now(&self) -> i64 {
        let until = self.state.lock().trip(now_ms());
        self.persist(until);
        until
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000_000;

    fn said(why: Denied) -> String {
        let zone = Tz::UTC;
        Refusal { why, zone }.to_string()
    }

    /// The time in a message is the one on the wall of the user, also after moving.
    #[test]
    fn messages_give_the_time_in_the_zone_of_the_settings() {
        let settings = SharedSettings::default();
        let gate = YtGate::new();
        gate.attach(&db::open_in_memory(), &settings);
        for (zone, at) in [("Asia/Kathmandu", "13:45"), ("America/New_York", "03:00")] {
            settings.write().timezone = zone.into();
            let refusal = gate.refusal(Denied::Blocked { until_ms: T0 });
            assert_eq!(
                refusal.to_string(),
                format!("YouTube paused until {at} (bot check)")
            );
        }
    }

    #[test]
    fn block_lasts_six_hours_and_expires() {
        let mut g = GateState::default();
        assert!(g.admit(T0, Purpose::Other).is_ok());
        let until = g.trip(T0);
        assert_eq!(until, T0 + BLOCK_MS);
        assert_eq!(
            g.admit(T0 + BLOCK_MS - 1, Purpose::Other),
            Err(Denied::Blocked { until_ms: until })
        );
        assert_eq!(g.blocked_until(T0 + BLOCK_MS - 1), Some(until));
        assert_eq!(g.blocked_until(T0 + BLOCK_MS), None);
        assert!(g.admit(T0 + BLOCK_MS, Purpose::Other).is_ok());
    }

    /// The clock was three weeks ahead when YouTube asked, and then it was corrected.
    #[test]
    fn a_clock_that_ran_ahead_extends_nothing() {
        let ahead = T0 + 21 * 24 * WINDOW_MS;
        let mut g = GateState::default();
        for i in 0..MAX_PER_HOUR as i64 {
            assert!(g.admit(ahead + i, Purpose::Download).is_ok());
        }
        let stored = g.trip(ahead);
        // The same after a restart.
        let mut restarted = GateState::default();
        restarted.set_blocked_until(stored);
        for mut g in [g, restarted] {
            assert_eq!(g.blocked_until(T0), None);
            assert_eq!(g.admit(T0, Purpose::Download), Ok(()));
            assert!(g.clear(T0), "a success removes it for good");
            assert_eq!(g.blocked_until(ahead), None);
        }
    }

    /// Started without power for the clock: it is weeks behind until the network sets it.
    #[test]
    fn a_clock_that_is_behind_at_the_start_does_not_lift_the_block() {
        let mut g = GateState::default();
        g.set_blocked_until(T0 + BLOCK_MS);
        let _ = g.check(T0 - 21 * 24 * WINDOW_MS, Purpose::Download);
        assert!(g.check(T0 + 1000, Purpose::Download).is_err());
        assert_eq!(g.check(T0 + BLOCK_MS, Purpose::Download), Ok(()));
    }

    #[test]
    fn block_never_applies_to_live_tv() {
        let mut g = GateState::default();
        g.trip(T0);
        for i in 0..10 {
            assert!(g.admit(T0 + 1 + i, Purpose::LiveTv).is_ok(), "live TV {i}");
        }
        assert!(
            g.check(T0 + 20, Purpose::Other).is_err(),
            "downloads blocked"
        );
        // A success lifts the block.
        assert!(g.clear(T0 + 200));
        assert!(!g.clear(T0 + 201), "nothing left to lift");
        assert_eq!(g.blocked_until(T0 + 202), None);
    }

    #[test]
    fn live_tv_cap_slides_with_the_hour() {
        let mut g = GateState::default();
        for i in 0..MAX_PER_HOUR as i64 {
            assert!(g.admit(T0 + i * 60_000, Purpose::LiveTv).is_ok());
        }
        let d = g.admit(T0 + WINDOW_MS - 1, Purpose::LiveTv).unwrap_err();
        assert_eq!(d.until_ms(), T0 + WINDOW_MS);
        assert!(said(d).contains("YouTube limit"));
        // Other calls continue (they have their own cap).
        assert!(g.admit(T0 + WINDOW_MS - 1, Purpose::Other).is_ok());
        // After an hour the oldest one drops out.
        assert!(g.admit(T0 + WINDOW_MS, Purpose::LiveTv).is_ok());
        assert!(g.admit(T0 + WINDOW_MS + 1, Purpose::LiveTv).is_err());
    }

    /// Normal use never hits the cap: eight clicks with five attempts each (1 + 4 retries)
    /// within an hour.
    #[test]
    fn caps_suffice_for_clicks_with_retries() {
        let mut g = GateState::default();
        for i in 0..8 * 5 {
            assert!(g.admit(T0 + i, Purpose::LiveTv).is_ok(), "attempt {i}");
        }
    }

    /// A large playlist in the background blocks neither live TV nor search.
    #[test]
    fn downloads_take_nothing_away_from_live_tv_and_search() {
        let mut g = GateState::default();
        for i in 0..MAX_PER_HOUR as i64 {
            assert!(g.admit(T0 + i, Purpose::Download).is_ok(), "download {i}");
        }
        assert_eq!(
            g.admit(T0 + 100, Purpose::Download),
            Err(Denied::Cap {
                free_at_ms: T0 + WINDOW_MS
            })
        );
        assert!(g.admit(T0 + 100, Purpose::LiveTv).is_ok());
        assert!(g.admit(T0 + 100, Purpose::Other).is_ok());
        // check does not count.
        let mut h = GateState::default();
        for _ in 0..100 {
            assert!(h.check(T0, Purpose::Other).is_ok());
        }
        assert!(h.calls.is_empty());
    }

    /// yt-dlp aborts with the bot check; the UI gets a fixed key for it instead of the long
    /// message.
    #[test]
    fn error_cause_is_recognized() {
        let bot = "yt-dlp: exit code Some(1): ERROR: [youtube] gCNeDWCI0vo: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser or --cookies for the authentication.";
        assert_eq!(error_kind(bot), Some("bot_check"));
        assert_eq!(error_kind(&bot.replace('\u{2019}', "'")), Some("bot_check"));
        assert_eq!(
            error_kind("ERROR: [youtube] x: Video unavailable"),
            Some("unavailable")
        );
        assert_eq!(
            error_kind("ERROR: [youtube] x: This live event has ended."),
            Some("unavailable")
        );
        assert_eq!(
            error_kind("ERROR: [youtube] x: Sign in to view this private video"),
            Some("login_required")
        );
        assert_eq!(
            error_kind("yt-dlp: timed out after 60s, process killed"),
            Some("timeout")
        );
        assert_eq!(error_kind("yt-dlp returned no suitable formats"), None);
    }

    #[test]
    fn what_triggers_the_block() {
        let bot = "ERROR: [youtube] x: Sign in to confirm you\u{2019}re not a bot.";
        assert!(trips(bot, Purpose::Other));
        assert!(!trips(bot, Purpose::LiveTv), "live TV never blocks");
        let login = "ERROR: [youtube] x: Sign in to confirm your age";
        assert!(!trips(login, Purpose::LiveTv));
        assert!(!trips(login, Purpose::Other), "download: a single video");
        assert!(!trips("ERROR: Video unavailable", Purpose::Other));
        // Our own message counts as a bot check (UI) but does not extend the block: it arises
        // without yt-dlp.
        let own = said(Denied::Blocked { until_ms: T0 });
        assert_eq!(error_kind(&own), Some("bot_check"));
        let cap = said(Denied::Cap { free_at_ms: T0 });
        assert_eq!(error_kind(&cap), Some("rate_limited"));
    }

    #[test]
    fn live_tv_bot_check_blocks_nothing() {
        let g = YtGate::new();
        assert!(!g.report_failure(
            "ERROR: [youtube] x: Sign in to confirm you're not a bot",
            Purpose::LiveTv
        ));
        assert_eq!(g.blocked_until_ms(), None);
        assert!(g.admit(Purpose::Other).is_ok());
    }

    #[test]
    fn block_survives_a_restart_through_the_kv() {
        let db = db::open_in_memory();
        let settings = SharedSettings::default();
        let g = YtGate::new();
        g.attach(&db, &settings);
        assert_eq!(g.blocked_until_ms(), None);
        assert!(g.report_failure(
            "ERROR: [youtube] x: Sign in to confirm you're not a bot",
            Purpose::Other
        ));
        let until = g.blocked_until_ms().expect("blocked");
        assert_eq!(
            db::try_kv_get(&db, KV_BLOCKED_UNTIL).unwrap(),
            Some(until.to_string())
        );
        // "Restart": a new gate, the same DB.
        let g2 = YtGate::new();
        assert!(g2.admit(Purpose::Other).is_ok(), "open before attach");
        g2.attach(&db, &settings);
        assert_eq!(g2.blocked_until_ms(), Some(until));
        assert!(matches!(
            g2.admit(Purpose::Other).map_err(|r| r.why),
            Err(Denied::Blocked { .. })
        ));
        assert!(g2.closed(Purpose::Other).is_some());
        // A success (after a click) lifts it and stores that.
        g2.report_success();
        assert_eq!(g2.blocked_until_ms(), None);
        assert_eq!(
            db::try_kv_get(&db, KV_BLOCKED_UNTIL).unwrap().as_deref(),
            Some("0")
        );
        let g3 = YtGate::new();
        g3.attach(&db, &settings);
        assert_eq!(g3.blocked_until_ms(), None);
    }

    /// One scripted day, minute by minute: who is let in and who is refused, and until when.
    #[test]
    fn transcript_of_a_scripted_day() {
        const MIN: i64 = 60_000;
        let mut g = GateState::default();
        let mut lines = Vec::new();
        let mut note = |min: i64, what: &str, r: Result<(), Denied>| {
            let r = match r {
                Ok(()) => "ok".to_string(),
                Err(Denied::Blocked { until_ms }) => format!("blocked {}", (until_ms - T0) / MIN),
                Err(Denied::Cap { free_at_ms }) => format!("cap {}", (free_at_ms - T0) / MIN),
            };
            lines.push(format!("{min} {what} {r}"));
        };
        // A stubborn live TV loop: one attempt a minute.
        let mut let_in = 0;
        for min in 0..45 {
            let_in += i32::from(g.admit(T0 + min * MIN, Purpose::LiveTv).is_ok());
        }
        note(45, "livetv", g.admit(T0 + 45 * MIN, Purpose::LiveTv));
        note(45, "download", g.admit(T0 + 45 * MIN, Purpose::Download));
        note(45, "other", g.admit(T0 + 45 * MIN, Purpose::Other));
        // The first attempt leaves the window after an hour.
        note(59, "livetv", g.admit(T0 + 59 * MIN, Purpose::LiveTv));
        note(60, "livetv", g.admit(T0 + 60 * MIN, Purpose::LiveTv));
        note(60, "livetv", g.admit(T0 + 60 * MIN, Purpose::LiveTv));
        // YouTube asks a download for the bot check.
        g.trip(T0 + 70 * MIN);
        note(71, "download", g.admit(T0 + 71 * MIN, Purpose::Download));
        note(71, "other", g.check(T0 + 71 * MIN, Purpose::Other));
        note(71, "livetv", g.admit(T0 + 71 * MIN, Purpose::LiveTv));
        note(429, "other", g.admit(T0 + 429 * MIN, Purpose::Other));
        note(430, "other", g.admit(T0 + 430 * MIN, Purpose::Other));
        // Blocked again; a success lifts it at once.
        g.trip(T0 + 500 * MIN);
        note(501, "download", g.check(T0 + 501 * MIN, Purpose::Download));
        let lifted = g.clear(T0 + 502 * MIN);
        note(502, "download", g.admit(T0 + 502 * MIN, Purpose::Download));
        assert!(lifted && !g.clear(T0 + 503 * MIN));
        assert_eq!(let_in, EXPECTED_LET_IN);
        assert_eq!(lines.join("\n"), EXPECTED.trim());
    }

    const EXPECTED_LET_IN: i32 = 40;
    const EXPECTED: &str = "
45 livetv cap 60
45 download ok
45 other ok
59 livetv cap 60
60 livetv ok
60 livetv cap 61
71 download blocked 430
71 other blocked 430
71 livetv ok
429 other blocked 430
430 other ok
501 download blocked 860
502 download ok
";
}
