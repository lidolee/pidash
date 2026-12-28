//! Remembers ambient files that cannot be decoded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backoff::Backoff;

/// What tells one file under a path from the next: inode, size and time of the last change. A
/// download that is repaired gets at least one of them anew; `None` = there is no file.
type Stamp = Option<(u64, u64, i64, i64)>;

fn stamp(path: &Path) -> Stamp {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    Some((m.ino(), m.size(), m.mtime(), m.mtime_nsec()))
}

/// A file that failed, and when to try it again.
#[derive(Debug)]
struct Entry {
    stamp: Stamp,
    retry_at: f64,
    backoff: Backoff,
}

/// Ambient files that cannot be decoded. Without this record, filling the queue would reopen and
/// probe a broken file on EVERY 100 ms tick. Each file has its own backoff (10 s to 10 min), which
/// ends as soon as another file is under its path ([`Stamp`]): asking for that costs one `stat`.
#[derive(Debug, Default)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct BrokenFiles {
    entries: HashMap<PathBuf, Entry>,
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl BrokenFiles {
    const MIN: Duration = Duration::from_secs(10);
    const MAX: Duration = Duration::from_secs(600);

    /// The entry of the file that is under `path` now, if that one has failed.
    fn known(&self, path: &Path) -> Option<&Entry> {
        self.entries.get(path).filter(|e| e.stamp == stamp(path))
    }

    /// May this file be tried (again)?
    pub fn should_try(&self, path: &Path, now: f64) -> bool {
        self.known(path).is_none_or(|e| now >= e.retry_at)
    }

    /// Decoding failed: retry only after the backoff. Returns `true` the first time for this file,
    /// the only time it should be logged.
    pub fn mark_failed(&mut self, path: &Path, now: f64) -> bool {
        let first = self.known(path).is_none();
        if first {
            let entry = Entry {
                stamp: stamp(path),
                retry_at: 0.0,
                backoff: Backoff::new(Self::MIN, Self::MAX),
            };
            self.entries.insert(path.to_path_buf(), entry);
        }
        if let Some(e) = self.entries.get_mut(path) {
            e.retry_at = now + e.backoff.next_delay().as_secs_f64();
        }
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

    /// A broken download is repaired: the new file plays at once, not after the backoff of the old.
    #[test]
    fn a_replaced_file_is_tried_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("song.mp3");
        std::fs::write(&p, b"half").unwrap();
        let mut b = BrokenFiles::default();
        assert!(b.mark_failed(&p, 0.0));
        assert!(!b.should_try(&p, 1.0), "the same file: in backoff");
        // Written anew in place (another size) ...
        std::fs::write(&p, b"whole song").unwrap();
        assert!(b.should_try(&p, 1.0));
        assert!(b.mark_failed(&p, 1.0), "another file: reported again");
        assert!(!b.should_try(&p, 10.5), "and its own backoff starts over");
        assert!(b.should_try(&p, 11.0));
        // ... or put in its place (same size, another file).
        assert!(!b.mark_failed(&p, 11.0));
        let new = dir.path().join("song.part");
        std::fs::write(&new, b"other song").unwrap();
        std::fs::rename(&new, &p).unwrap();
        assert!(b.should_try(&p, 12.0));
        // A file that is still missing stays in backoff, and counts as new once it appears.
        let missing = dir.path().join("ambient.mp3");
        assert!(b.mark_failed(&missing, 0.0));
        assert!(!b.should_try(&missing, 1.0));
        std::fs::write(&missing, b"there").unwrap();
        assert!(b.should_try(&missing, 1.0));
    }
}
