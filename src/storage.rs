//! Disk space of the file systems, measured with `statvfs`.
//!
//! What counts is the space **available** to the service, not "total minus used": ext4 and xfs
//! reserve blocks for root that it cannot write to. A dead network drive makes the call hang, so
//! it runs outside the Tokio workers and at most once per path.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::watch;

/// Free space that must remain where the media are. Below it no download starts, and the owner is
/// told: a full disk would also break the database, the journal and the backups.
pub const MIN_FREE_BYTES: u64 = 2 << 30;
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

/// What `statvfs` says about a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileSystem {
    usage: DiskUsage,
    read_only: bool,
}

type Answer = rustix::io::Result<FileSystem>;

/// A measurement that everyone who asks for the same path waits for.
struct Running {
    path: PathBuf,
    /// It should be done by then; from then on nobody waits for it any more.
    due: Instant,
    /// The other end is dropped when the thread is done.
    answer: watch::Receiver<Option<Answer>>,
}

/// Known from their start on: whoever waits for one can give up earlier, for example because the
/// browser hung up.
static RUNNING: Mutex<Vec<Running>> = Mutex::new(Vec::new());

/// Like [`media_disk`], for any directory and without a cache.
pub async fn measure(dir: &Path) -> Option<DiskUsage> {
    match file_system(dir).await? {
        Ok(found) => Some(found.usage),
        Err(e) => {
            tracing::warn!(error = %e, path = %dir.display(), "cannot measure disk space");
            None
        }
    }
}

/// Is `dir` mounted read-only? Linux does that itself when a memory card fails.
pub async fn read_only(dir: &Path) -> bool {
    matches!(file_system(dir).await, Some(Ok(found)) if found.read_only)
}

/// `None` if the file system does not respond.
async fn file_system(dir: &Path) -> Option<Answer> {
    use rustix::fs::StatVfsMountFlags;
    let path = dir.to_path_buf();
    let ask = move || {
        rustix::fs::statvfs(&path).map(|s| FileSystem {
            usage: DiskUsage {
                total_bytes: s.f_blocks.saturating_mul(s.f_frsize),
                avail_bytes: s.f_bavail.saturating_mul(s.f_frsize),
            },
            read_only: s.f_flag.contains(StatVfsMountFlags::RDONLY),
        })
    };
    once_per_path(dir, TIMEOUT, ask).await
}

/// Runs `ask` outside the Tokio workers, or waits for the answer of a call for `dir` that is still
/// running: a second one would tie up another thread. `None` if it takes longer than `limit` from
/// its start.
async fn once_per_path(
    dir: &Path,
    limit: Duration,
    ask: impl FnOnce() -> Answer + Send + 'static,
) -> Option<Answer> {
    let (due, mut answer) = running_or_new(dir, limit, ask);
    if due <= Instant::now() {
        return None;
    }
    let found = async { answer.wait_for(Option::is_some).await.ok().and_then(|a| *a) };
    let found = tokio::time::timeout_at(due.into(), found).await;
    if found.is_err() {
        tracing::warn!(path = %dir.display(), "file system does not respond");
    }
    found.ok().flatten()
}

fn running_or_new(
    dir: &Path,
    limit: Duration,
    ask: impl FnOnce() -> Answer + Send + 'static,
) -> (Instant, watch::Receiver<Option<Answer>>) {
    let mut running = RUNNING.lock();
    // An error means that the thread is done.
    running.retain(|r| r.answer.has_changed().is_ok());
    if let Some(r) = running.iter().find(|r| r.path == dir) {
        return (r.due, r.answer.clone());
    }
    let (tx, answer) = watch::channel(None);
    let due = Instant::now() + limit;
    tokio::task::spawn_blocking(move || {
        tx.send_replace(Some(ask()));
    });
    running.push(Running {
        path: dir.to_path_buf(),
        due,
        answer: answer.clone(),
    });
    (due, answer)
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

    const FOUND: Answer = Ok(FileSystem {
        usage: DiskUsage {
            total_bytes: 2,
            avail_bytes: 1,
        },
        read_only: false,
    });

    #[tokio::test]
    async fn hanging_drive_ties_up_only_one_thread() {
        let dir = Path::new("/hanging");
        let short = Duration::from_millis(20);
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let hang = move || {
            let _ = wait.recv();
            FOUND
        };
        assert_eq!(once_per_path(dir, short, hang).await, None);
        let again = once_per_path(dir, TIMEOUT, || FOUND).await;
        assert_eq!(again, None, "still hanging");
        let other = once_per_path(Path::new("/other"), TIMEOUT, || FOUND).await;
        assert_eq!(other, Some(FOUND));
        release.send(()).unwrap();
        while once_per_path(dir, TIMEOUT, || FOUND).await.is_none() {
            tokio::time::sleep(short).await;
        }
    }

    /// Whoever asks while a measurement runs gets its answer, not a thread of their own.
    #[tokio::test]
    async fn callers_at_the_same_time_share_one_measurement() {
        let dir = Path::new("/shared");
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let first = once_per_path(dir, TIMEOUT, move || {
            let _ = wait.recv();
            FOUND
        });
        let second = once_per_path(dir, TIMEOUT, || panic!("a second thread"));
        let let_go = async { release.send(()).unwrap() };
        let (first, second, ()) = tokio::join!(first, second, let_go);
        assert_eq!((first, second), (Some(FOUND), Some(FOUND)));
    }

    /// The one who asked is gone before the time is up: the thread hangs all the same.
    #[tokio::test]
    async fn a_measurement_nobody_waits_for_still_counts() {
        let dir = Path::new("/hanging-unattended");
        let (short, limit) = (Duration::from_millis(5), Duration::from_millis(30));
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let asked = once_per_path(dir, limit, move || {
            let _ = wait.recv();
            FOUND
        });
        assert!(tokio::time::timeout(short, asked).await.is_err());
        tokio::time::sleep(limit).await;
        assert_eq!(once_per_path(dir, limit, || FOUND).await, None);
        release.send(()).unwrap();
    }
}
