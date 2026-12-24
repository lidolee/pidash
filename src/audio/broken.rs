//! Remembers ambient files that cannot be decoded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backoff::Backoff;

/// Ambient files that cannot be decoded. Without this record, filling the queue would reopen and
/// probe a broken file on EVERY 100 ms tick. Each file has its own backoff (10 s to 10 min).
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct BrokenFiles {
    entries: HashMap<PathBuf, (f64, Backoff)>,
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl BrokenFiles {
    const MIN: Duration = Duration::from_secs(10);
    const MAX: Duration = Duration::from_secs(600);

    /// May this file be tried (again)?
    pub fn should_try(&self, path: &Path, now: f64) -> bool {
        self.entries
            .get(path)
            .is_none_or(|(retry_at, _)| now >= *retry_at)
    }

    /// Decoding failed: retry only after the backoff. Returns `true` the first time, the only time
    /// it should be logged.
    pub fn mark_failed(&mut self, path: &Path, now: f64) -> bool {
        let first = !self.entries.contains_key(path);
        let (retry_at, backoff) = self
            .entries
            .entry(path.to_path_buf())
            .or_insert_with(|| (0.0, Backoff::new(Self::MIN, Self::MAX)));
        *retry_at = now + backoff.next_delay().as_secs_f64();
        first
    }

    /// Decoding worked: forget the entry.
    pub fn mark_ok(&mut self, path: &Path) {
        self.entries.remove(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_file_is_not_retried_every_tick() {
        let mut b = BrokenFiles::default();
        let p = PathBuf::from("broken.mp3");
        assert!(b.should_try(&p, 0.0));
        assert!(b.mark_failed(&p, 0.0), "first failure is logged");
        for t in 1..10 {
            assert!(!b.should_try(&p, t as f64 * 0.1), "in backoff");
        }
        assert!(b.should_try(&p, 10.0));
        // second failure: 20 s
        assert!(!b.mark_failed(&p, 10.0), "not logged twice");
        assert!(!b.should_try(&p, 29.0));
        assert!(b.should_try(&p, 30.0));
        b.mark_ok(&p);
        assert!(b.should_try(&p, 30.1));
        assert!(b.mark_failed(&p, 30.1), "played in between: report again");
        // Other files are unaffected.
        assert!(b.should_try(&PathBuf::from("ok.mp3"), 0.0));
    }
}
