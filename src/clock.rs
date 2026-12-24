//! Clock port: domain logic asks a [`Clock`] for the time instead of calling `Utc::now()`.
//!
//! This makes DST changes, midnight and "after Isha" testable: with [`FixedClock`] a test sets the
//! exact time and moves it forward; in production [`SystemClock`] returns the system clock.
//! Deliberately UTC only: converting to local time stays domain logic (the time zone comes from the
//! settings).

use chrono::{DateTime, Utc};

/// Time source. `Send + Sync` so that it can be passed to tasks and the audio thread.
pub trait Clock: Send + Sync {
    /// Current time in UTC.
    fn now_utc(&self) -> DateTime<Utc>;
}

/// The production clock: the system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_utc(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Test clock: stands still until [`FixedClock::set`] or [`FixedClock::advance`] moves it. Interior
/// mutability lets a test adjust a shared `Arc<FixedClock>` while the code under test reads it.
#[cfg(test)]
#[derive(Debug)]
pub struct FixedClock {
    now: parking_lot::Mutex<DateTime<Utc>>,
}

#[cfg(test)]
impl FixedClock {
    pub fn new(at: DateTime<Utc>) -> Self {
        Self {
            now: parking_lot::Mutex::new(at),
        }
    }

    /// Sets the clock to a fixed time.
    pub fn set(&self, at: DateTime<Utc>) {
        *self.now.lock() = at;
    }

    /// Moves the clock forward by `by` (negative = back).
    pub fn advance(&self, by: chrono::TimeDelta) {
        let mut now = self.now.lock();
        *now += by;
    }
}

#[cfg(test)]
impl Clock for FixedClock {
    fn now_utc(&self) -> DateTime<Utc> {
        *self.now.lock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::sync::Arc;

    #[test]
    fn fixed_clock_set_and_advance() {
        let t0 = Utc.with_ymd_and_hms(2026, 3, 29, 0, 59, 0).unwrap();
        let c = Arc::new(FixedClock::new(t0));
        let dyn_c: Arc<dyn Clock> = c.clone();
        assert_eq!(dyn_c.now_utc(), t0);
        c.advance(chrono::TimeDelta::minutes(2));
        assert_eq!(
            dyn_c.now_utc(),
            Utc.with_ymd_and_hms(2026, 3, 29, 1, 1, 0).unwrap()
        );
        let t1 = Utc.with_ymd_and_hms(2026, 10, 25, 23, 59, 0).unwrap();
        c.set(t1);
        assert_eq!(dyn_c.now_utc(), t1);
    }

    #[test]
    fn system_clock_runs() {
        let before = Utc::now();
        let now = SystemClock.now_utc();
        assert!(now >= before);
    }
}
