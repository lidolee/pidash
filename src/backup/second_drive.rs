//! Copies the full backup file to a second drive (`PIDASH_BACKUP_COPY_DIR`) once a day, and says how
//! the last copy went. What is in that file is decided in [`bundle`].

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use parking_lot::Mutex;
use serde::Serialize;

use super::{
    bundle, bundle_name, in_memory, rotate, BUNDLE_PREFIX, BUNDLE_SUFFIX, CLOCK_RETRY, FIRST_DELAY,
    KEEP, RETRY,
};
use crate::storage::{self, DiskUsage};
use crate::{db, files, AppState};

/// State of the daily copy to a second drive (for the UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CopyState {
    pub ok: bool,
    pub at: i64,
    pub message: String,
}

static COPY_STATE: Mutex<Option<CopyState>> = Mutex::new(None);

pub fn copy_state() -> Option<CopyState> {
    COPY_STATE.lock().clone()
}

/// Always left free on the target, which may hold other files too.
const RESERVE: u64 = 64 << 20;
/// Time limit for one run; a dead network drive would otherwise hang forever.
const COPY_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Is `dir` usable as a second drive? If the USB stick is not mounted, there is an empty
/// directory on the system disk in its place (or none at all). Writing there would protect
/// against nothing and fill up the system disk.
fn check_target(dir: &Path, state_dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let gone = || {
        format!(
            "{} is not available. Is the USB stick or network drive connected?",
            dir.display()
        )
    };
    let target = std::fs::metadata(dir).map_err(|_| gone())?;
    let own = std::fs::metadata(state_dir).map_err(|e| e.to_string())?;
    if !target.is_dir() || target.dev() == own.dev() {
        return Err(gone());
    }
    Ok(())
}

/// Stores `file` in `dir` as today's copy and keeps the newest [`KEEP`].
fn copy_to(
    file: &Path,
    dir: &Path,
    date: NaiveDate,
    disk: Option<DiskUsage>,
) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("Could not write to {}: {e}", dir.display());
    let size = std::fs::metadata(file).map_err(fail)?.len();
    match disk {
        Some(d) if d.avail_bytes < size + RESERVE => {
            return Err(format!(
                "There is not enough free space on {}.",
                dir.display()
            ))
        }
        Some(_) => {}
        None => {
            return Err(format!(
                "Could not measure the free space on {}.",
                dir.display()
            ))
        }
    }
    let target = dir.join(bundle_name(date));
    let tmp = files::sibling(&target, ".tmp");
    let res = copy_private(file, &tmp).and_then(|()| std::fs::rename(&tmp, &target));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res.map_err(fail)?;
    files::sync_dir(dir);
    rotate(dir, BUNDLE_PREFIX, BUNDLE_SUFFIX, KEEP, None, date);
    Ok(())
}

/// Copies so that only the service can read the result: the file contains secret calendar
/// URLs.
fn copy_private(from: &Path, to: &Path) -> std::io::Result<()> {
    let _ = std::fs::remove_file(to);
    let mut out = files::create_private(to)?;
    std::io::copy(&mut std::fs::File::open(from)?, &mut out)?;
    out.sync_all()
}

/// Endless task: copies the full backup file to the second drive
/// (`PIDASH_BACKUP_COPY_DIR`) once a day. If the drive is missing, retries every hour.
/// Waits for the clock like [`super::run`].
pub async fn run_copy(state: Arc<AppState>, clock_ok: fn() -> bool) {
    let Some(dir) = crate::env_config::global().backup_copy_dir() else {
        return std::future::pending().await;
    };
    if in_memory(&state.db) {
        return std::future::pending().await;
    }
    tokio::time::sleep(FIRST_DELAY).await;
    let mut done: Option<NaiveDate> = None;
    let mut running = None;
    loop {
        if !clock_ok() {
            tokio::time::sleep(CLOCK_RETRY).await;
            continue;
        }
        let today = chrono::Local::now().date_naive();
        if done != Some(today) {
            let (st, to) = (state.clone(), dir.clone());
            let res = attempt(&mut running, COPY_TIMEOUT, move || async move {
                copy_once(&st, &to, today).await
            })
            .await
            .unwrap_or_else(|| Err(format!("{} does not respond.", dir.display())));
            match &res {
                Ok(()) => {
                    tracing::info!(dir = %dir.display(), "backup copied to second drive");
                    done = Some(today);
                }
                Err(e) => tracing::warn!(error = %e, "backup to second drive failed"),
            }
            *COPY_STATE.lock() = Some(CopyState {
                ok: res.is_ok(),
                at: db::now(),
                message: res.err().unwrap_or_default(),
            });
        }
        tokio::time::sleep(RETRY).await;
    }
}

type Attempt = tokio::task::JoinHandle<Result<(), String>>;

/// One attempt with a time limit (`None` = no response). While the previous attempt still
/// hangs on a dead network drive, no new one starts: each would cost a thread forever.
async fn attempt<F>(
    running: &mut Option<Attempt>,
    limit: Duration,
    start: impl FnOnce() -> F,
) -> Option<Result<(), String>>
where
    F: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    if running.as_ref().is_some_and(|h| !h.is_finished()) {
        return None;
    }
    let task = running.insert(tokio::spawn(start()));
    let res = tokio::time::timeout(limit, task).await.ok()?;
    *running = None;
    Some(res.unwrap_or_else(|e| Err(e.to_string())))
}

async fn copy_once(state: &Arc<AppState>, dir: &Path, date: NaiveDate) -> Result<(), String> {
    let places = bundle::Places::from_env();
    let own = places.db.parent().unwrap_or(Path::new("/")).to_path_buf();
    let target = dir.to_path_buf();
    let blocking = |f: Box<dyn FnOnce() -> Result<(), String> + Send>| async {
        tokio::task::spawn_blocking(f)
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };
    let t = target.clone();
    blocking(Box::new(move || check_target(&t, &own))).await?;
    let disk = storage::measure(dir).await;
    let (db, settings) = (state.db.clone(), state.settings.read().clone());
    blocking(Box::new(move || {
        let local = files::sibling(&places.db, ".copy");
        let res = bundle::create(&db, &settings, &places.calendars, &local, db::now())
            .map_err(|e| e.to_string())
            .and_then(|()| copy_to(&local, &target, date, disk));
        let _ = db::remove_db_files(&local);
        res
    }))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn disk(avail_bytes: u64) -> Option<DiskUsage> {
        Some(DiskUsage {
            total_bytes: 1 << 40,
            avail_bytes,
        })
    }

    #[test]
    fn only_another_drive_is_a_valid_target() {
        let dir = tempfile::tempdir().unwrap();
        // Stick not mounted: the directory is missing or an empty mount point.
        for d in [dir.path().join("usb"), dir.path().to_path_buf()] {
            let e = check_target(&d, dir.path()).unwrap_err();
            assert!(e.contains("connected?"), "{e}");
        }
        assert!(!dir.path().join("usb").exists(), "must not be created");
        // /proc is always a separate file system.
        assert_eq!(check_target(Path::new("/proc"), dir.path()), Ok(()));
    }

    #[test]
    fn copy_rotates_own_files_and_leaves_foreign_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (src, usb) = (dir.path().join("src"), dir.path().join("usb"));
        std::fs::create_dir(&usb).unwrap();
        std::fs::write(&src, "content").unwrap();
        std::fs::write(usb.join("photos.zip"), "x").unwrap();
        std::fs::write(usb.join("pidash-20261031.pidash-backup.tmp"), "leftover").unwrap();
        for day in 1..=9 {
            copy_to(&src, &usb, d(2026, 11, day), disk(1 << 30)).unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(&usb)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), KEEP + 1, "{names:?}");
        assert_eq!(names[0], "photos.zip");
        assert_eq!(names[1], "pidash-20261103.pidash-backup");
        assert_eq!(
            std::fs::read_to_string(usb.join(&names[KEEP])).unwrap(),
            "content"
        );
    }

    #[test]
    fn full_or_unmeasurable_target_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::write(&src, "content").unwrap();
        for (space, want) in [(disk(RESERVE), "free space"), (None, "measure")] {
            let e = copy_to(&src, dir.path(), d(2026, 11, 1), space).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let e = copy_to(
            &src,
            &dir.path().join("gone"),
            d(2026, 11, 1),
            disk(1 << 30),
        );
        assert!(e.unwrap_err().contains("Could not write"));
    }

    #[tokio::test]
    async fn hanging_drive_gets_no_second_attempt() {
        let (free, hang) = std::sync::mpsc::channel::<()>();
        let mut running = None;
        let short = Duration::from_millis(20);
        let first = attempt(&mut running, short, || async move {
            let _ = tokio::task::spawn_blocking(move || hang.recv()).await;
            Ok(())
        });
        assert_eq!(first.await, None);
        let second = attempt(&mut running, short, || async { panic!("second attempt") });
        assert_eq!(second.await, None);
        // The drive is back: the old attempt ends and the next one may start.
        drop(free);
        while running.as_ref().is_some_and(|h| !h.is_finished()) {
            tokio::task::yield_now().await;
        }
        let third = attempt(&mut running, short * 100, || async { Ok(()) });
        assert_eq!(third.await, Some(Ok(())));
    }
}
