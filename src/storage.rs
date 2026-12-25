//! Disk space of the file systems, measured with `statvfs`.
//!
//! What counts is the space **available** to the service, not "total minus used": ext4 and xfs
//! reserve blocks for root that it cannot write to. A dead network drive makes the call hang, so
//! it runs outside the Tokio workers and at most once per path.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::task::JoinHandle;

/// How long a measurement stays valid.
const DISK_TTL: Duration = Duration::from_secs(30);
/// How long a measurement waits for the file system.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Usage of a file system in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskUsage {
    /// Total size.
    pub total_bytes: u64,
    /// Available to the service user (without the reserve for root).
    pub avail_bytes: u64,
}

impl DiskUsage {
    /// Available share in percent (0–100), one decimal place.
    pub fn free_percent(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        let p = self.avail_bytes as f64 / self.total_bytes as f64 * 100.0;
        (p.clamp(0.0, 100.0) * 10.0).round() / 10.0
    }
}

static CACHE: Mutex<Option<(Instant, Option<DiskUsage>)>> = Mutex::new(None);

/// Usage of the file system under `media`, `None` on error. Either is valid for
/// [`DISK_TTL`].
pub async fn media_disk(media: &Path) -> Option<DiskUsage> {
    if let Some((at, v)) = *CACHE.lock() {
        if at.elapsed() < DISK_TTL {
            return v;
        }
    }
    let v = measure(media).await;
    *CACHE.lock() = Some((Instant::now(), v));
    v
}

/// Measurements still hanging after [`TIMEOUT`].
static STUCK: Mutex<Vec<(PathBuf, JoinHandle<()>)>> = Mutex::new(Vec::new());

/// Like [`media_disk`], for any directory and without a cache.
pub async fn measure(dir: &Path) -> Option<DiskUsage> {
    let path = dir.to_path_buf();
    match bounded(dir, TIMEOUT, move || rustix::fs::statvfs(&path)).await? {
        Ok(s) => Some(DiskUsage {
            total_bytes: s.f_blocks.saturating_mul(s.f_frsize),
            avail_bytes: s.f_bavail.saturating_mul(s.f_frsize),
        }),
        Err(e) => {
            tracing::warn!(error = %e, path = %dir.display(), "cannot measure disk space");
            None
        }
    }
}

/// Is `dir` mounted read-only? Linux does that itself when a memory card fails.
pub async fn read_only(dir: &Path) -> bool {
    use rustix::fs::StatVfsMountFlags;
    let path = dir.to_path_buf();
    let found = bounded(dir, TIMEOUT, move || rustix::fs::statvfs(&path)).await;
    matches!(found, Some(Ok(s)) if s.f_flag.contains(StatVfsMountFlags::RDONLY))
}

/// Runs `f` outside the Tokio workers. `None` if it takes too long or an earlier call for `dir`
/// still hangs: each further one would tie up a thread.
async fn bounded<T: Send + 'static>(
    dir: &Path,
    limit: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    {
        let mut stuck = STUCK.lock();
        stuck.retain(|(_, h)| !h.is_finished());
        if stuck.iter().any(|(p, _)| p == dir) {
            return None;
        }
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let handle = tokio::task::spawn_blocking(move || {
        let _ = tx.send(f());
    });
    match tokio::time::timeout(limit, rx).await {
        Ok(v) => v.ok(),
        Err(_) => {
            tracing::warn!(path = %dir.display(), "file system does not respond");
            STUCK.lock().push((dir.to_path_buf(), handle));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_writable_or_missing_directory_is_not_read_only() {
        assert!(!read_only(tempfile::tempdir().unwrap().path()).await);
        assert!(!read_only(Path::new("/does/not/exist")).await);
    }

    #[test]
    fn free_is_what_the_service_may_use() {
        // ext4: the 5 % reserved for root count as neither used nor free.
        let d = DiskUsage {
            total_bytes: 1000,
            avail_bytes: 450,
        };
        assert_eq!(d.free_percent(), 45.0);
    }

    #[test]
    fn empty_file_system_is_zero_percent() {
        let d = DiskUsage {
            total_bytes: 0,
            avail_bytes: 0,
        };
        assert_eq!(d.free_percent(), 0.0);
    }

    #[tokio::test]
    async fn measures_a_real_directory() {
        let d = measure(&std::env::temp_dir()).await.expect("measurement");
        assert!(d.total_bytes > 0 && d.avail_bytes <= d.total_bytes, "{d:?}");
        assert_eq!(measure(Path::new("/does/not/exist")).await, None);
    }

    #[tokio::test]
    async fn hanging_drive_ties_up_only_one_thread() {
        let dir = Path::new("/hanging");
        let short = Duration::from_millis(20);
        let (release, wait) = std::sync::mpsc::channel::<()>();
        assert_eq!(bounded(dir, short, move || wait.recv().is_ok()).await, None);
        assert_eq!(bounded(dir, TIMEOUT, || true).await, None, "still hanging");
        assert_eq!(bounded(Path::new("/"), TIMEOUT, || true).await, Some(true));
        release.send(()).unwrap();
        while bounded(dir, TIMEOUT, || true).await.is_none() {
            tokio::time::sleep(short).await;
        }
    }
}
