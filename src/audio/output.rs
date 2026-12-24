//! Watchdog for the output device: is it still running, and when is it (re)opened?

use std::time::Duration;

use crate::backoff::Backoff;

/// How long the device may pull no samples before it counts as dead. Otherwise it pulls constantly,
/// even silence; rerouting in PipeWire takes less time.
const STALL_SECS: f64 = 3.0;
/// If it still pulls this long after opening, it is really playing.
const PROOF_SECS: f64 = 1.0;
/// If it ran this long, it was stable: the next attempt starts at once.
const STABLE_SECS: f64 = 10.0;

#[derive(Debug, PartialEq, Eq)]
pub enum OutputStep {
    Keep,
    /// The device stopped pulling.
    Lost,
    /// Open now.
    Open,
}

/// Times in monotonic seconds.
pub struct OutputWatch {
    pulse: u64,
    moved_at: f64,
    opened_at: f64,
    retry_at: f64,
    backoff: Backoff,
}

impl OutputWatch {
    pub fn new() -> Self {
        Self {
            pulse: 0,
            moved_at: 0.0,
            opened_at: 0.0,
            retry_at: 0.0,
            // Low cap: an attempt is cheap, and during the adhan every second counts.
            backoff: Backoff::new(Duration::from_secs(1), Duration::from_secs(10)),
        }
    }

    /// `pulse` is the pull counter of the open device, `None` = none open.
    pub fn step(&mut self, mono: f64, pulse: Option<u64>) -> OutputStep {
        match pulse {
            Some(p) if p != self.pulse => {
                self.pulse = p;
                self.moved_at = mono;
                OutputStep::Keep
            }
            Some(_) if mono - self.moved_at > STALL_SECS => {
                if mono - self.opened_at > STABLE_SECS {
                    self.backoff.reset();
                    self.retry_at = mono;
                } else {
                    self.retry_at = mono + self.backoff.next_delay().as_secs_f64();
                }
                OutputStep::Lost
            }
            None if mono >= self.retry_at => {
                // Exactly one attempt runs until `opened`/`failed`.
                self.retry_at = f64::INFINITY;
                OutputStep::Open
            }
            _ => OutputStep::Keep,
        }
    }

    pub fn opened(&mut self, mono: f64) {
        self.moved_at = mono;
        self.opened_at = mono;
    }

    /// Is the open device proven to be playing? Just filling its buffer (far below 1 s) does not
    /// count.
    pub fn proven(&self) -> bool {
        self.moved_at - self.opened_at >= PROOF_SECS
    }

    pub fn failed(&mut self, mono: f64) {
        self.retry_at = mono + self.backoff.next_delay().as_secs_f64();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use OutputStep::*;

    #[test]
    fn opens_once_and_waits_longer_after_a_failure() {
        let mut w = OutputWatch::new();
        assert_eq!(w.step(0.0, None), Open);
        assert_eq!(w.step(500.0, None), Keep, "the attempt is still running");
        w.failed(500.0);
        assert_eq!(w.step(500.9, None), Keep);
        assert_eq!(w.step(501.0, None), Open);
        w.failed(501.0);
        assert_eq!(w.step(502.9, None), Keep);
        assert_eq!(w.step(503.0, None), Open);
    }

    #[test]
    fn a_stall_counts_as_lost_only_after_three_seconds() {
        let mut w = OutputWatch::new();
        w.opened(0.0);
        assert_eq!(w.step(0.1, Some(6)), Keep);
        assert!(!w.proven(), "only the buffer");
        assert_eq!(w.step(1.0, Some(7)), Keep);
        assert!(w.proven());
        assert_eq!(w.step(4.0, Some(7)), Keep);
        assert_eq!(w.step(4.1, Some(8)), Keep, "keeps running");
        assert_eq!(w.step(7.2, Some(8)), Lost);
        assert_eq!(w.step(7.3, None), Keep, "dead again right away: wait");
        assert_eq!(w.step(8.2, None), Open);
    }

    #[test]
    fn reopens_at_once_after_a_stable_run() {
        let mut w = OutputWatch::new();
        w.failed(0.0);
        w.failed(3.0);
        w.opened(10.0);
        assert_eq!(w.step(90.0, Some(1)), Keep);
        assert_eq!(w.step(93.1, Some(1)), Lost);
        assert_eq!(w.step(93.1, None), Open);
    }
}
