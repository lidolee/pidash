//! Can the system clock be trusted even without internet right now?
//!
//! After a power failure without internet, or after hours of internet outage, the adhan should
//! still play. The Pi 5 has a hardware clock (RTC), which chrony keeps set.
//!
//! The rule ([`judge`]): synchronized by NTP, OR all of these:
//! 1. A time is on record at which the clock was known to be right (kv [`KV_LAST_SYNCED`]), and the
//!    clock is not before it.
//! 2. An independent **witness** confirms the clock: the RTC, or the monotonic time elapsed since
//!    the last synchronization in this process. This rules out that something merely set the clock
//!    to a substitute date (systemd: build date; fake-hwclock and the like: last saved time).
//!    Without a battery the RTC starts around 1970 after a power failure and proves nothing.
//! 3. The clock is at most [`MAX_OFFLINE`] past the recorded time.
//!
//! The query runs in the background ([`run`], every [`EVERY`]). Everyone else, including the audio
//! thread, only reads the last result. Until the first answer, whatever can be said without a call
//! applies ([`start`]).
//!
//! Everything is in Unix seconds: time zone and daylight saving time do not matter.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::db::{self, Db};
use crate::process::{self, RunOpts};

/// Allowed deviation between the clock and a witness or the recorded time. The clock is set from
/// the RTC at boot; after that the two drift apart by seconds.
const TOLERANCE: i64 = 120;

/// For this long after the last synchronization the RTC counts as accurate enough: a typical 20 ppm
/// error adds up to about 5 minutes in 180 days. Beyond that the adhan would be noticeably wrong,
/// and a jump that large is more likely a broken RTC.
const MAX_OFFLINE: i64 = 180 * 86_400;

/// The recorded time is written at most this often (SD card wear).
const PERSIST_EVERY: i64 = 3600;

/// Interval between queries (which often run `timedatectl`).
const EVERY: Duration = Duration::from_secs(30);
const TIMEDATECTL_TIMEOUT: Duration = Duration::from_secs(2);
/// Created by systemd-timesyncd once the clock is right.
const TIMESYNCD: &str = "/run/systemd/timesync/synchronized";

const KV_LAST_SYNCED: &str = "clock_last_synced";
const RTC: &str = "/sys/class/rtc/rtc0/since_epoch";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ClockState {
    /// Synchronized over the internet.
    Synced,
    /// Not synchronized but trustworthy: playback is allowed.
    Trusted,
    /// Time of day unknown: nothing plays.
    #[default]
    Untrusted,
}

impl ClockState {
    pub fn plays(self) -> bool {
        self != Self::Untrusted
    }
}

/// The rule from the module docs. `witnesses` are independent readings of the same time.
pub fn judge(synced: bool, now: i64, last_synced: Option<i64>, witnesses: &[i64]) -> ClockState {
    if synced {
        return ClockState::Synced;
    }
    let Some(last) = last_synced else {
        return ClockState::Untrusted;
    };
    let earliest = last.saturating_sub(TOLERANCE);
    let plausible = |t: i64| t >= earliest && t <= last.saturating_add(MAX_OFFLINE);
    let confirmed = witnesses
        .iter()
        .any(|w| *w >= earliest && now.abs_diff(*w) <= TOLERANCE as u64);
    if plausible(now) && confirmed {
        ClockState::Trusted
    } else {
        ClockState::Untrusted
    }
}

/// Remembers the last synchronization and the current rating.
#[derive(Default)]
struct Guard {
    last_synced: Option<i64>,
    /// Value last written to the DB.
    stored: Option<i64>,
    /// Last synchronization in THIS process, anchored monotonically.
    anchor: Option<(Instant, i64)>,
    synced: bool,
    state: ClockState,
}

impl Guard {
    fn rate(&mut self, at: Instant, synced: bool, now: i64, rtc: Option<i64>) -> ClockState {
        if synced {
            // Deliberately also backwards: this repairs a wrongly recorded future time.
            self.last_synced = Some(now);
            self.anchor = Some((at, now));
        }
        let ran_on = self
            .anchor
            .map(|(t, wall)| wall + at.saturating_duration_since(t).as_secs() as i64);
        let witnesses: Vec<i64> = rtc.into_iter().chain(ran_on).collect();
        let state = judge(synced, now, self.last_synced, &witnesses);
        (self.synced, self.state) = (synced, state);
        state
    }

    /// What should be written to the DB now (`None` = the stored value is recent enough).
    fn due(&mut self) -> Option<i64> {
        let last = self.last_synced?;
        let fresh = self
            .stored
            .is_some_and(|s| (0..PERSIST_EVERY).contains(&(last - s)));
        if fresh {
            return None;
        }
        self.stored = Some(last);
        Some(last)
    }
}

fn global() -> &'static Mutex<Guard> {
    static GUARD: OnceLock<Mutex<Guard>> = OnceLock::new();
    GUARD.get_or_init(Mutex::default)
}

/// First rating with the recorded time, before the audio engine starts. Does not wait for
/// `timedatectl`: if that hangs, the UI should still come up at once.
pub fn start(db: &Db) {
    let last = db::kv_get(db, KV_LAST_SYNCED).and_then(|v| v.parse().ok());
    {
        let mut g = global().lock();
        g.last_synced = last;
        g.stored = last;
    }
    note(timesyncd());
}

/// Keeps the rating up to date.
pub async fn run() {
    loop {
        note(ask().await);
        tokio::time::sleep(EVERY).await;
    }
}

fn note(synced: bool) {
    let rtc = std::fs::read_to_string(RTC).ok();
    let rtc = rtc.and_then(|s| s.trim().parse().ok());
    let now = chrono::Utc::now().timestamp();
    global().lock().rate(Instant::now(), synced, now, rtc);
}

fn timesyncd() -> bool {
    std::path::Path::new(TIMESYNCD).exists()
}

/// Is the clock synchronized over the internet? With timesyncd its file is enough, otherwise
/// (chrony, ntpd) `timedatectl` answers. If that is missing or hangs: no.
async fn ask() -> bool {
    if timesyncd() {
        return true;
    }
    let mut cmd = tokio::process::Command::new("timedatectl");
    cmd.args(["show", "-p", "NTPSynchronized", "--value"]);
    let opts = RunOpts::new(TIMEDATECTL_TIMEOUT).max_output(256).log_args();
    match process::run(cmd, opts).await {
        Ok(o) => o.stdout.trim_ascii() == b"yes",
        Err(e) => {
            tracing::debug!("timedatectl: {e}");
            false
        }
    }
}

/// Last answer from [`ask`]; [`clock_state`] says whether playback is allowed.
pub fn synced() -> bool {
    timesyncd() || global().lock().synced
}

/// Writes the recorded time if the stored one is old enough (background task; the engine must never
/// wait for the DB).
pub fn persist(db: &Db) {
    let due = global().lock().due();
    if let Some(t) = due {
        db::kv_set(db, KV_LAST_SYNCED, &t.to_string());
    }
}

/// Time of the last known synchronization.
pub fn last_synced() -> Option<i64> {
    global().lock().last_synced
}

/// Current rating of the system clock. Waits for nothing: the audio thread asks every 100 ms.
pub fn clock_state() -> ClockState {
    global().lock().state
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClockState::*;

    const DAY: i64 = 86_400;
    /// 2026-12-20 12:00 UTC: last synchronization.
    const LAST: i64 = 1_797_768_000;
    /// systemd's build date, half a year earlier.
    const BUILD: i64 = LAST - 180 * DAY;

    #[test]
    fn rule_as_a_table() {
        let t = |name: &str, synced, now, last, rtc: &[i64], want| {
            assert_eq!(judge(synced, now, last, rtc), want, "{name}");
        };
        t("NTP beats everything", true, 5, None, &[], Synced);
        t(
            "first start without internet",
            false,
            LAST,
            None,
            &[LAST],
            Untrusted,
        );
        let last = Some(LAST);
        let h8 = LAST + 8 * 3600;
        t(
            "battery present, 8 h without power",
            false,
            h8,
            last,
            &[h8 - 1],
            Trusted,
        );
        t("RTC is 90 s slow", false, h8, last, &[h8 - 90], Trusted);
        t(
            "no battery: clock = build date",
            false,
            BUILD,
            last,
            &[37],
            Untrusted,
        );
        t(
            "build date, RTC running along with it",
            false,
            BUILD,
            last,
            &[BUILD],
            Untrusted,
        );
        // fake-hwclock or similar: the clock is plausibly just after the recorded time but is only
        // an old saved time.
        t(
            "substitute date after the recorded time",
            false,
            LAST + 600,
            last,
            &[37],
            Untrusted,
        );
        t("no witness readable", false, h8, last, &[], Untrusted);
        t("RTC disagrees", false, h8, last, &[h8 + 3600], Untrusted);
        t("one witness is enough", false, h8, last, &[37, h8], Trusted);
        let far = LAST + 90 * DAY;
        t("90 days offline", false, far, last, &[far], Trusted);
        let too_far = LAST + 181 * DAY;
        t(
            "more than 180 days",
            false,
            too_far,
            last,
            &[too_far],
            Untrusted,
        );
        let y2099 = 4_070_908_800;
        t(
            "nonsense from the RTC",
            false,
            y2099,
            last,
            &[y2099],
            Untrusted,
        );
        t(
            "just recorded, RTC 20 s slow",
            false,
            LAST - 20,
            last,
            &[LAST - 20],
            Trusted,
        );
        t(
            "extreme values do not overflow",
            false,
            i64::MIN,
            Some(i64::MAX),
            &[i64::MAX],
            Untrusted,
        );
    }

    /// Start of daylight saving time (2026-03-29, 01:00 UTC): no jump in Unix time.
    #[test]
    fn dst_change_does_not_matter() {
        let dst = 1_774_746_000;
        for now in [dst - 1, dst, dst + 1, dst + 3600] {
            assert_eq!(judge(false, now, Some(dst - DAY), &[now]), Trusted);
        }
    }

    /// The internet goes down during operation and there is no RTC: a clock that ran on
    /// monotonically stays trustworthy, one that was changed does not.
    #[test]
    fn running_without_an_rtc() {
        let mut g = Guard::default();
        let t0 = Instant::now();
        let day = Duration::from_secs(86_400);
        assert_eq!(g.rate(t0, false, LAST, None), Untrusted);
        assert_eq!(g.rate(t0, true, LAST, None), Synced);
        assert_eq!(g.rate(t0 + day, false, LAST + DAY + 2, None), Trusted);
        assert_eq!(g.rate(t0 + day, false, LAST + DAY + 7200, None), Untrusted);
    }

    #[test]
    fn writes_rarely_and_repairs_a_wrong_future() {
        let mut g = Guard::default();
        let t0 = Instant::now();
        assert_eq!(g.due(), None, "never synchronized: nothing to record");
        g.rate(t0, true, LAST, None);
        assert_eq!(g.due(), Some(LAST), "first synchronization at once");
        g.rate(t0, true, LAST + 3599, None);
        assert_eq!(g.due(), None);
        g.rate(t0, true, LAST + 3600, None);
        assert_eq!(g.due(), Some(LAST + 3600));
        g.rate(t0, true, LAST, None);
        assert_eq!(g.due(), Some(LAST), "recorded time was in the future");
    }
}
