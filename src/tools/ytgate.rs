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
//! Calls are refused WITHOUT starting a process, with a clear message ([`Denied`]). The logic
//! ([`GateState`]) is pure, with the time as a parameter (testable).

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;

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

/// Time of day (local, HH:MM) for messages.
fn hhmm(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_else(|| "?".into())
}

impl std::fmt::Display for Denied {
    /// Shown like this in the UI. Fixed wording: [`error_kind`] recognizes "YouTube paused" as
    /// `bot_check` and "YouTube limit" as `rate_limited`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Denied::Blocked { until_ms } => {
                write!(f, "YouTube paused until {} (bot check)", hhmm(until_ms))
            }
            Denied::Cap { free_at_ms } => write!(
                f,
                "YouTube limit reached ({MAX_PER_HOUR} per hour), continues at {}",
                hhmm(free_at_ms)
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
    fn prune(&mut self, now_ms: i64) {
        while self
            .calls
            .front()
            .is_some_and(|(t, _)| now_ms - t >= WINDOW_MS)
        {
            self.calls.pop_front();
        }
    }

    /// Checks without counting. The block never applies to live TV, the cap applies to each
    /// purpose separately.
    pub fn check(&mut self, now_ms: i64, purpose: Purpose) -> Result<(), Denied> {
        self.prune(now_ms);
        if purpose != Purpose::LiveTv && now_ms < self.blocked_until_ms {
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

    /// A call succeeded: any block is obsolete. `true` if an active block was lifted.
    pub fn clear(&mut self, now_ms: i64) -> bool {
        let was = now_ms < self.blocked_until_ms;
        self.blocked_until_ms = 0;
        was
    }

    /// Active block until (Unix ms).
    pub fn blocked_until(&self, now_ms: i64) -> Option<i64> {
        (now_ms < self.blocked_until_ms).then_some(self.blocked_until_ms)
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
    /// kv for [`KV_BLOCKED_UNTIL`] (from [`YtGate::attach`]).
    db: Mutex<Option<Db>>,
}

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

    /// Attaches the kv and takes over a stored block (startup).
    pub fn attach(&self, db: &Db) {
        match db::try_kv_get(db, KV_BLOCKED_UNTIL) {
            Ok(v) => {
                let until = v.and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
                self.state.lock().set_blocked_until(until);
                if until > now_ms() {
                    tracing::warn!(
                        until = %hhmm(until),
                        "YouTube block restored from the DB: yt-dlp is suspended until then"
                    );
                }
            }
            Err(e) => tracing::error!(error = %e, "cannot read the YouTube block"),
        }
        *self.db.lock() = Some(db.clone());
    }

    fn persist(&self, until_ms: i64) {
        if let Some(db) = self.db.lock().as_ref() {
            if let Err(e) = db::try_kv_set(db, KV_BLOCKED_UNTIL, &until_ms.to_string()) {
                tracing::error!(error = %e, "cannot save the YouTube block");
            }
        }
    }

    /// May yt-dlp start now? Counts the call if allowed.
    pub fn admit(&self, purpose: Purpose) -> Result<(), Denied> {
        let r = self.state.lock().admit(now_ms(), purpose);
        if let Err(d) = &r {
            tracing::info!(?purpose, reason = %d, "yt-dlp refused (YouTube protection)");
        }
        r
    }

    /// Why a call for `purpose` would be refused now (`None` = allowed). Counts nothing
    /// (download worker: pause instead of an attempt).
    pub fn closed(&self, purpose: Purpose) -> Option<Denied> {
        self.state.lock().check(now_ms(), purpose).err()
    }

    /// Active block until (Unix ms).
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
            until = %hhmm(until),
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
        assert!(d.to_string().contains("YouTube limit"));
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
        let own = Denied::Blocked { until_ms: T0 }.to_string();
        assert_eq!(error_kind(&own), Some("bot_check"));
        let cap = Denied::Cap { free_at_ms: T0 }.to_string();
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
        let g = YtGate::new();
        g.attach(&db);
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
        g2.attach(&db);
        assert_eq!(g2.blocked_until_ms(), Some(until));
        assert!(matches!(
            g2.admit(Purpose::Other),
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
        g3.attach(&db);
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
