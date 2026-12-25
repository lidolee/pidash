//! Signal recovery after a source change (Samsung MDC).
//!
//! Measured on a QM55C (DP→HDMI1→DP): the signal usually returns by itself after ~8 s. Once
//! it stayed away (ERROR_STATUS byte[3] = 01), and only a power cycle (0x11 = 00, 6 s,
//! 0x11 = 01; the port is then gone for ~17 s) brought the picture back.
//!
//! Steps per display, as a background task (the request stays fast):
//! 1. check the signal every [`RecoveryTimes::poll`] for up to [`RecoveryTimes::signal_wait`];
//! 2. if there is none: **exactly one** power cycle, and only with network standby
//!    (otherwise the display could not be switched on again over the network);
//! 3. switch it back on until "on" is confirmed (backoff 2 → 15 s, at most
//!    [`RecoveryTimes::power_on_limit`] = 5 min; on failure, a `power-on-failed` error in
//!    the event log and the alert [`ALERT_OFF_AFTER_RECOVERY`] in Devices);
//! 4. only then wait up to [`RecoveryTimes::after_wait`] for the port and the signal.
//!
//! The result goes to the event log (`display` / `signal-recovery`, actor `automatic`).
//! At most one recovery runs per display; a new source change replaces the running one
//! (generation counter, checked cooperatively). After "off", nothing aborts it until "on"
//! is confirmed or the limit is reached, because the display would otherwise stay off.
//! Exception: if the user switches it off, it stays off ([`Recoveries::cancel`]).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::mdc::{self, cmd, Command, MdcError, Target, Timeouts};
use crate::db;

/// Timing of the recovery (production: [`Default`]; tests shorten it).
#[derive(Debug, Clone, Copy)]
pub struct RecoveryTimes {
    /// Time between two signal checks.
    pub poll: Duration,
    /// How long to wait for a signal after the source change.
    pub signal_wait: Duration,
    /// Pause between off and on during the power cycle.
    pub off_hold: Duration,
    /// How long to wait for the port and the signal after switching on.
    pub after_wait: Duration,
    /// Connect and read timeout per MDC call.
    pub io: Duration,
    /// Upper limit for switching back on. Deliberately generous (5 min) and independent of
    /// `after_wait`: after "on", port 1515 is gone for ~15–17 s on the QMC, and after "off" it
    /// has not been verified that the display can be reached. Giving up too early would leave
    /// it off for good.
    pub power_on_limit: Duration,
    /// First pause between two attempts to switch on (doubles each time).
    pub backoff_start: Duration,
    /// Longest pause between two attempts to switch on.
    pub backoff_max: Duration,
    /// While an alert is open: how often to check whether the display is on again.
    pub alert_poll: Duration,
}

impl Default for RecoveryTimes {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            signal_wait: Duration::from_secs(20),
            off_hold: Duration::from_secs(6),
            after_wait: Duration::from_secs(60),
            io: Duration::from_secs(2),
            power_on_limit: Duration::from_secs(300),
            backoff_start: Duration::from_secs(2),
            backoff_max: Duration::from_secs(15),
            alert_poll: Duration::from_secs(60),
        }
    }
}

/// May this recovery run the power cycle?
#[derive(Debug, PartialEq, Eq)]
enum Claim {
    Granted,
    /// Meanwhile replaced by a newer recovery.
    Replaced,
    /// This display has only just been power-cycled (never twice in a row).
    Recent,
}

/// Registry of the running recoveries (at most one per display).
pub struct Recoveries {
    times: Mutex<RecoveryTimes>,
    /// Display ID -> generation of the current recovery.
    running: Mutex<HashMap<String, u64>>,
    /// Display ID -> start of the last power cycle.
    last_cycle: Mutex<HashMap<String, Instant>>,
    /// Displays that the user switched off: the power cycle must not switch them on again.
    kept_off: Mutex<HashSet<String>>,
    /// Display ID -> visible alert (stays until `clear_alert`).
    alerts: Mutex<HashMap<String, &'static str>>,
    next_gen: AtomicU64,
    /// Displays that are off in the middle of a power cycle.
    dark: AtomicUsize,
}

/// While it exists, a display is off and only this process switches it on again.
struct Dark<'a>(&'a Recoveries);

impl<'a> Dark<'a> {
    fn new(reg: &'a Recoveries) -> Self {
        reg.dark.fetch_add(1, Ordering::Relaxed);
        Self(reg)
    }
}

impl Drop for Dark<'_> {
    fn drop(&mut self) {
        self.0.dark.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Alert code: the display could not be switched on again after the recovery.
pub const ALERT_OFF_AFTER_RECOVERY: &str = "off-after-recovery";

impl Recoveries {
    pub fn new() -> Self {
        Self {
            times: Mutex::new(RecoveryTimes::default()),
            running: Mutex::new(HashMap::new()),
            last_cycle: Mutex::new(HashMap::new()),
            kept_off: Mutex::new(HashSet::new()),
            alerts: Mutex::new(HashMap::new()),
            next_gen: AtomicU64::new(1),
            dark: AtomicUsize::new(0),
        }
    }

    /// Sets the timing (tests).
    #[cfg(test)]
    pub fn set_times(&self, t: RecoveryTimes) {
        *self.times.lock() = t;
    }

    #[cfg(test)]
    pub fn times(&self) -> RecoveryTimes {
        *self.times.lock()
    }

    /// Sets the alert for a display (e.g. [`ALERT_OFF_AFTER_RECOVERY`]).
    pub fn set_alert(&self, id: &str, alert: &'static str) {
        self.alerts.lock().insert(id.to_string(), alert);
    }

    /// Clears the alert (display read as on again, or power command succeeded).
    pub fn clear_alert(&self, id: &str) {
        self.alerts.lock().remove(id);
    }

    pub fn alert(&self, id: &str) -> Option<&'static str> {
        self.alerts.lock().get(id).copied()
    }

    /// Has a power cycle switched a display off that is not confirmed to be on again?
    pub fn is_dark(&self) -> bool {
        self.dark.load(Ordering::Relaxed) > 0
    }

    pub fn is_recovering(&self, id: &str) -> bool {
        self.running.lock().contains_key(id)
    }

    /// Registers a new recovery; one already running for the same display counts as replaced
    /// from now on and ends at its next checkpoint.
    fn begin(&self, id: &str) -> u64 {
        let gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        self.running.lock().insert(id.to_string(), gen);
        gen
    }

    fn is_current(&self, id: &str, gen: u64) -> bool {
        self.running.lock().get(id) == Some(&gen)
    }

    /// Unregisters, unless a newer recovery is already running.
    fn finish(&self, id: &str, gen: u64) {
        let mut r = self.running.lock();
        if r.get(id) == Some(&gen) {
            r.remove(id);
        }
    }

    /// The user switches the display off: a running recovery ends and does not switch it back
    /// on, even in the middle of the power cycle.
    pub fn cancel(&self, id: &str) {
        let mut running = self.running.lock();
        running.remove(id);
        self.kept_off.lock().insert(id.to_string());
    }

    fn is_kept_off(&self, id: &str) -> bool {
        self.kept_off.lock().contains(id)
    }

    /// Claims the power cycle: atomically "still current" and "no cycle within the window". What
    /// the user switched off before the source change no longer counts.
    fn claim_cycle(&self, id: &str, gen: u64, window: Duration) -> Claim {
        let running = self.running.lock();
        if running.get(id) != Some(&gen) {
            return Claim::Replaced;
        }
        let mut last = self.last_cycle.lock();
        if last.get(id).is_some_and(|t| t.elapsed() < window) {
            return Claim::Recent;
        }
        last.insert(id.to_string(), Instant::now());
        self.kept_off.lock().remove(id);
        Claim::Granted
    }
}

impl Default for Recoveries {
    fn default() -> Self {
        Self::new()
    }
}

/// Next pause between attempts to switch on: doubled, capped at `max`.
fn next_backoff(d: Duration, max: Duration) -> Duration {
    d.saturating_mul(2).min(max)
}

/// Starts the recovery for a display (replaces a running one). Returns immediately.
pub fn start(reg: Arc<Recoveries>, db: db::Db, id: String, target: Target) {
    let gen = reg.begin(&id);
    tokio::spawn(async move {
        let outcome = recover(&reg, &id, gen, &target).await;
        if let Some((result, detail)) = outcome {
            db::log_event(
                &db,
                "automatic",
                "display",
                "signal-recovery",
                Some(&format!("{id}: {detail}")),
                Some(result),
                "intern",
            );
        }
        reg.finish(&id, gen);
        clear_alert_when_on(&reg, &id, &target).await;
    });
}

/// Clears an open alert once the display is on again (e.g. by remote control). Wall displays
/// only read the stored state, so nothing else would check.
async fn clear_alert_when_on(reg: &Recoveries, id: &str, t: &Target) {
    let tm = *reg.times.lock();
    while reg.alert(id).is_some() {
        tokio::time::sleep(tm.alert_poll).await;
        let status = get(t, tm.io, cmd::STATUS).await.ok().flatten();
        if status.is_some_and(|d| d.first() == Some(&1)) {
            reg.clear_alert(id);
        }
    }
}

/// One GET (blocking, in `spawn_blocking`).
async fn get(t: &Target, io: Duration, command: u8) -> Result<Option<Vec<u8>>, MdcError> {
    let t = t.clone();
    tokio::task::spawn_blocking(move || mdc::read_opt(&t, io, command))
        .await
        .unwrap_or_else(|e| Err(MdcError::Io(format!("task: {e}"))))
}

async fn signal(t: &Target, io: Duration) -> Result<Option<bool>, MdcError> {
    Ok(get(t, io, cmd::ERROR_STATUS)
        .await?
        .and_then(|d| mdc::signal_from(&d)))
}

async fn power(t: &Target, io: Duration, on: bool) -> Result<(), MdcError> {
    let t = t.clone();
    let to = Timeouts { io, source_set: io };
    tokio::task::spawn_blocking(move || mdc::apply_with(&t, Command::Power(on), &to))
        .await
        .unwrap_or_else(|e| Err(MdcError::Io(format!("task: {e}"))))
        .map(|_| ())
}

/// How a recovery ended: result and detail for the event log. `None` = replaced or ended by the
/// user (not logged).
type End = Option<(&'static str, String)>;

/// The actual procedure.
async fn recover(reg: &Recoveries, id: &str, gen: u64, t: &Target) -> End {
    let tm = *reg.times.lock();
    if let Some(end) = await_signal(reg, id, gen, t, &tm).await {
        return end;
    }
    // No signal: power cycle only with network standby.
    let ns = get(t, tm.io, cmd::NETWORK_STANDBY)
        .await
        .ok()
        .flatten()
        .and_then(|d| d.first().copied());
    if ns != Some(0x01) {
        return Some((
            "skipped-no-network-standby",
            "no signal; network standby is not on, power cycle skipped".into(),
        ));
    }
    let window = tm.signal_wait + tm.off_hold + tm.power_on_limit + tm.after_wait;
    match reg.claim_cycle(id, gen, window) {
        Claim::Replaced => return None,
        Claim::Recent => {
            return Some((
                "no-signal",
                "no signal; already power-cycled recently".into(),
            ))
        }
        Claim::Granted => {}
    }
    if let Some(end) = power_cycle(reg, id, t, &tm).await {
        return end;
    }
    // Only after a confirmed "on": wait up to `after_wait` for the port and the signal (port
    // 1515 is gone for ~15–17 s). From here on, this recovery may be replaced.
    let on_at = Instant::now();
    loop {
        if !reg.is_current(id, gen) {
            return None;
        }
        if let Ok(Some(true)) = signal(t, tm.io).await {
            let s = on_at.elapsed().as_secs_f32();
            return Some(("ok", format!("signal {s:.1} s after power on")));
        }
        if on_at.elapsed() >= tm.after_wait {
            return Some(("no-signal", "no signal after power cycle".into()));
        }
        tokio::time::sleep(tm.poll).await;
    }
}

/// Waits up to `signal_wait` for the signal. `Some` = the recovery ends here, `None` = the display
/// answers, but has no signal.
async fn await_signal(
    reg: &Recoveries,
    id: &str,
    gen: u64,
    t: &Target,
    tm: &RecoveryTimes,
) -> Option<End> {
    let started = Instant::now();
    loop {
        if !reg.is_current(id, gen) {
            return Some(None);
        }
        let r = signal(t, tm.io).await;
        match r {
            Ok(Some(true)) => {
                let s = started.elapsed().as_secs_f32();
                return Some(Some(("ok", format!("signal after {s:.1} s"))));
            }
            // ERROR_STATUS not supported: nothing to decide.
            Ok(None) => {
                return Some(Some((
                    "skipped-no-signal-status",
                    "display does not report signal status".into(),
                )))
            }
            _ => {}
        }
        if started.elapsed() >= tm.signal_wait {
            let e = r.err()?;
            return Some(Some(("unreachable", e.to_string())));
        }
        tokio::time::sleep(tm.poll).await;
    }
}

/// Switches the display off and on again. `Some` = the recovery ends here, `None` = "on" is
/// confirmed.
///
/// "On" is repeated for at most `power_on_limit`. Being replaced is not checked here: a new source
/// change must not abort this, or the display would stay off. Only a user switching it off ends it.
async fn power_cycle(reg: &Recoveries, id: &str, t: &Target, tm: &RecoveryTimes) -> Option<End> {
    let _dark = Dark::new(reg);
    match power(t, tm.io, false).await {
        // Without its answer the display may be off all the same; switching on one that is still
        // on does no harm.
        Err(e) if !e.may_have_worked() => {
            let detail = format!("no signal; power off failed: {e}");
            return Some(Some(("no-signal", detail)));
        }
        _ => {}
    }
    tokio::time::sleep(tm.off_hold).await;
    let off_at = Instant::now();
    let mut delay = tm.backoff_start;
    let mut attempts = 0u32;
    loop {
        if reg.is_kept_off(id) {
            return Some(None);
        }
        attempts += 1;
        let e = power(t, tm.io, true).await.err()?;
        let spent = off_at.elapsed();
        if spent >= tm.power_on_limit {
            reg.set_alert(id, ALERT_OFF_AFTER_RECOVERY);
            return Some(Some((
                "power-on-failed",
                format!(
                    "display stays OFF: power on not confirmed after {attempts} attempts in {:.0} s ({e}) – please check",
                    spent.as_secs_f32()
                ),
            )));
        }
        tokio::time::sleep(delay.min(tm.power_on_limit - spent)).await;
        delay = next_backoff(delay, tm.backoff_max);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_recovery_replaces_older_and_old_finish_keeps_new() {
        let r = Recoveries::new();
        let a = r.begin("m");
        let b = r.begin("m");
        assert!(!r.is_current("m", a));
        assert!(r.is_current("m", b));
        r.finish("m", a);
        assert!(r.is_recovering("m"));
        r.finish("m", b);
        assert!(!r.is_recovering("m"));
    }

    #[test]
    fn cycle_claim_only_once_per_window_and_not_when_replaced() {
        let r = Recoveries::new();
        let a = r.begin("m");
        let b = r.begin("m");
        let w = Duration::from_secs(60);
        assert_eq!(r.claim_cycle("m", a, w), Claim::Replaced);
        assert_eq!(r.claim_cycle("m", b, w), Claim::Granted);
        let c = r.begin("m");
        assert_eq!(r.claim_cycle("m", c, w), Claim::Recent);
    }

    #[test]
    fn power_on_backoff_doubles_up_to_max() {
        let (start, max) = (Duration::from_secs(2), Duration::from_secs(15));
        let seq: Vec<u64> = std::iter::successors(Some(start), |d| Some(next_backoff(*d, max)))
            .take(6)
            .map(|d| d.as_secs())
            .collect();
        assert_eq!(seq, vec![2, 4, 8, 15, 15, 15]);
    }

    #[test]
    fn power_on_limit_defaults_to_five_minutes() {
        let t = RecoveryTimes::default();
        assert_eq!(t.power_on_limit, Duration::from_secs(300));
        assert_eq!(
            (t.backoff_start, t.backoff_max),
            (Duration::from_secs(2), Duration::from_secs(15))
        );
    }
}
