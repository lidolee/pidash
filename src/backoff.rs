//! Exponential backoff shared by all retry loops: start at `min`, double after each
//! failure, cap at `max`, reset after a success.
//!
//! Deliberately without jitter: a single device causes no thundering herd, and the tests
//! stay exact.
//!
//! ```ignore
//! let mut b = Backoff::new(Duration::from_secs(20), Duration::from_secs(600));
//! loop {
//!     if attempt().await.is_ok() { b.reset(); sleep(REGULAR).await; }
//!     else { sleep(b.next_delay()).await; }
//! }
//! ```

use std::time::Duration;

/// State of one exponential backoff; every loop owns its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backoff {
    min: Duration,
    max: Duration,
    current: Duration,
}

/// Growth factor per failure.
const FACTOR: u32 = 2;

impl Backoff {
    /// Backoff `min → min·2 → … → max`.
    ///
    /// If `min > max`, `min` is lowered to `max` instead of panicking: a misconfiguration
    /// must not crash a retry loop.
    pub fn new(min: Duration, max: Duration) -> Self {
        let min = min.min(max);
        Self {
            min,
            max,
            current: min,
        }
    }

    /// Returns the next delay and advances for the following call
    /// (`current · 2`, capped at `max`, no overflow).
    pub fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.current = self.current.saturating_mul(FACTOR).min(self.max);
        delay
    }

    /// After a success: the next failure starts at `min` again.
    pub fn reset(&mut self) {
        self.current = self.min;
    }
}

#[cfg(test)]
mod tests {
    use super::Backoff;
    use std::time::Duration;

    fn s(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn doubles_up_to_max_like_the_calendar() {
        // Same sequence as plugins/calendar/feeds.rs (RETRY_MIN_SECS 20, REFRESH_SECS 600).
        let mut b = Backoff::new(s(20), s(600));
        let delays: Vec<_> = (0..7).map(|_| b.next_delay()).collect();
        assert_eq!(
            delays,
            vec![s(20), s(40), s(80), s(160), s(320), s(600), s(600)]
        );
    }

    #[test]
    fn reset_starts_at_min_again() {
        let mut b = Backoff::new(s(1), s(30));
        assert_eq!(b.next_delay(), s(1));
        assert_eq!(b.next_delay(), s(2));
        assert_eq!(b.next_delay(), s(4));
        b.reset();
        assert_eq!(b.next_delay(), s(1));
    }

    #[test]
    fn cap_is_reached_exactly_and_held() {
        let mut b = Backoff::new(s(1), s(100));
        let delays: Vec<_> = (0..9).map(|_| b.next_delay()).collect();
        assert_eq!(
            delays,
            vec![s(1), s(2), s(4), s(8), s(16), s(32), s(64), s(100), s(100)]
        );
    }

    #[test]
    fn min_above_max_is_capped() {
        let mut b = Backoff::new(s(50), s(10));
        assert_eq!(b.next_delay(), s(10));
        assert_eq!(b.next_delay(), s(10));
    }

    #[test]
    fn does_not_overflow() {
        let mut b = Backoff::new(Duration::MAX / 2, Duration::MAX);
        let last = (0..4).map(|_| b.next_delay()).last();
        assert_eq!(last, Some(Duration::MAX));
        assert_eq!(b.next_delay(), Duration::MAX);
    }
}
