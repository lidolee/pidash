//! Daily database backup: a consistent copy of the broker database, written with
//! `VACUUM INTO` ([`db::backup_to`]) to `broker-YYYYMMDD.db`. Only the newest [`KEEP`]
//! files are kept.
//!
//! The SD card is the only storage medium; without a copy, a damaged `broker.db`
//! (playlists, history, notification credentials) would be lost for good. The copy lives
//! in the same `StateDirectory`, so it protects against corruption and operator error but
//! does not replace an off-device backup. For that there is the full backup file
//! ([`bundle`]), available for download and, if `PIDASH_BACKUP_COPY_DIR` is set, copied to
//! a second drive every day ([`run_copy`]).
//!
//! Target directory: `PIDASH_BACKUP_DIR`, otherwise [`DEFAULT_DIR`] (writable through the
//! unit's `ReadWritePaths=/var/lib/pidash`).

pub mod bundle;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDate;
use parking_lot::Mutex;
use serde::Serialize;

use crate::config::Settings;
use crate::db::{self, Db};
use crate::storage::{self, DiskUsage};
use crate::{files, AppState};

/// Default target directory (inside the systemd `StateDirectory`).
pub const DEFAULT_DIR: &str = "/var/lib/pidash/backup";

/// How many backups are kept.
pub const KEEP: usize = 7;

/// Delay before the first backup, so it does not compete with startup recovery and the
/// pollers.
const FIRST_DELAY: Duration = Duration::from_secs(5 * 60);

/// Time between two backups.
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// This many backups from before the last repair are kept in addition.
const KEEP_BEFORE: usize = 3;

const PREFIX: &str = "broker-";
const SUFFIX: &str = ".db";

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("backup directory {path}: {source}")]
    Dir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("database backup to {path}: {source}")]
    Db {
        path: PathBuf,
        source: rusqlite::Error,
    },
}

/// Target directory from `PIDASH_BACKUP_DIR` (empty = not set) or the default.
pub fn backup_dir() -> PathBuf {
    crate::env_config::global()
        .backup_dir_override()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DIR))
}

/// kv: name of the backup from the day of the last repair; the rotation holds on to
/// backups up to that day ([`backup_once`]).
pub const REPLACED_KEY: &str = "recovery_replaced";

/// File name of the backup for `date`: `broker-YYYYMMDD.db`.
pub fn file_name(date: NaiveDate) -> String {
    format!("{PREFIX}{}{SUFFIX}", date.format("%Y%m%d"))
}

/// Timestamp (digits, `-`) from `<prefix><timestamp><suffix>`; `None` for `.tmp` files and
/// anything foreign, so the rotation never deletes something else.
fn stamp<'a>(name: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    name.strip_prefix(prefix)?
        .strip_suffix(suffix)
        .filter(|d| d.len() >= 8 && d.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
}

/// Is `name` a backup written by us (`broker-` + 8 digits + `.db`)?
fn is_backup_name(name: &str) -> bool {
    date_of(name).is_some()
}

/// Date of a backup, taken from its file name.
pub fn date_of(name: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(stamp(name, PREFIX, SUFFIX)?, "%Y%m%d").ok()
}

/// All backups in `dir`, newest first (missing directory = none). A directory that cannot
/// be read is an error, not "no backups".
pub fn list(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let mut names = Vec::new();
    for e in entries {
        if let Ok(n) = e?.file_name().into_string() {
            names.push(n);
        }
    }
    names.retain(|n| is_backup_name(n));
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names.into_iter().map(|n| dir.join(n)).collect())
}

/// Names the rotation has to delete: all backups except the `keep` newest. The date in the
/// name sorts lexicographically. Of those up to `replaced` (the day the database had to be
/// replaced), the [`KEEP_BEFORE`] newest stay as well: anything later may be an almost
/// empty database.
fn stale_backups(
    names: &[String],
    prefix: &str,
    suffix: &str,
    keep: usize,
    replaced: Option<&str>,
) -> Vec<String> {
    let mut valid: Vec<&String> = names
        .iter()
        .filter(|n| stamp(n, prefix, suffix).is_some())
        .collect();
    valid.sort_unstable_by(|a, b| b.cmp(a));
    let before = valid
        .iter()
        .filter(|n| replaced.is_some_and(|r| n.as_str() <= r))
        .take(KEEP_BEFORE);
    let guarded: Vec<&String> = before.copied().collect();
    let old = valid.into_iter().skip(keep);
    old.filter(|n| !guarded.contains(n)).cloned().collect()
}

/// Leftover `broker-YYYYMMDD.db.tmp` files (crash in the middle of VACUUM). Only one backup
/// runs at a time and `backup_to` has already renamed its own `.tmp` by now, so whatever
/// remains is garbage that would keep a database-sized file on the SD card.
fn stale_tmp(names: &[String], prefix: &str, suffix: &str) -> Vec<String> {
    names
        .iter()
        .filter(|n| {
            [".tmp", ".new", ".snapshot"]
                .iter()
                .find_map(|end| n.strip_suffix(end))
                .is_some_and(|n| stamp(n, prefix, suffix).is_some())
        })
        .cloned()
        .collect()
}

/// One backup run (blocking): create the directory, write the backup (replacing one from
/// the same day) and rotate old files. Rotation errors for individual files are only
/// logged, because the fresh backup already exists at that point.
pub fn backup_once(db: &Db, dir: &Path, date: NaiveDate) -> Result<PathBuf, BackupError> {
    std::fs::create_dir_all(dir).map_err(|source| BackupError::Dir {
        path: dir.to_path_buf(),
        source,
    })?;
    let target = dir.join(file_name(date));
    db::backup_to(db, &target).map_err(|source| BackupError::Db {
        path: target.clone(),
        source,
    })?;
    let replaced = db::kv_get(db, REPLACED_KEY);
    rotate(dir, PREFIX, SUFFIX, KEEP, replaced.as_deref());
    Ok(target)
}

fn rotate(dir: &Path, prefix: &str, suffix: &str, keep: usize, replaced: Option<&str>) {
    let names: Vec<String> = match std::fs::read_dir(dir) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .collect(),
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "backup rotation: cannot read directory");
            return;
        }
    };
    for name in stale_tmp(&names, prefix, suffix) {
        let path = dir.join(&name);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                tracing::info!(file = %path.display(), "removed leftover temporary backup file")
            }
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "cannot delete temporary backup file")
            }
        }
    }
    let stale = stale_backups(&names, prefix, suffix, keep, replaced);
    // Backups written by older versions were world-readable.
    for n in names.iter().filter(|n| stamp(n, prefix, suffix).is_some()) {
        if !stale.contains(n) {
            files::make_private(&dir.join(n));
        }
    }
    for name in stale {
        let path = dir.join(&name);
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!(file = %path.display(), "removed old backup"),
            Err(e) => {
                tracing::warn!(file = %path.display(), error = %e, "cannot delete old backup")
            }
        }
    }
}

/// Does the database only exist in memory?
pub fn in_memory(db: &Db) -> bool {
    db.lock().path().is_none_or(str::is_empty)
}

/// Endless task: first backup after [`FIRST_DELAY`], then every 24 h. The run uses
/// `spawn_blocking` (VACUUM holds the database lock and writes files). Errors are logged
/// and the task carries on.
pub async fn run(db: Db) {
    // Temporary in-memory database (see `repair::open_for_start`): its empty state must not
    // push out the good backups.
    if in_memory(&db) {
        return std::future::pending().await;
    }
    tokio::time::sleep(FIRST_DELAY).await;
    loop {
        let db = db.clone();
        let dir = backup_dir();
        let date = chrono::Local::now().date_naive();
        let res = tokio::task::spawn_blocking(move || backup_once(&db, &dir, date)).await;
        let done = matches!(res, Ok(Ok(_)));
        match res {
            Ok(Ok(path)) => tracing::info!(file = %path.display(), "database backup written"),
            Ok(Err(e)) => tracing::error!(error = %e, "database backup failed"),
            Err(e) => tracing::error!(error = %e, "database backup task aborted"),
        }
        tokio::time::sleep(if done { INTERVAL } else { COPY_RETRY }).await;
    }
}

// ------------------------------ Backup files ------------------------------

/// Extension of the full backup file.
pub const BUNDLE_SUFFIX: &str = ".pidash-backup";
const BUNDLE_PREFIX: &str = "pidash-";
const SAFETY_PREFIX: &str = "before-restore-";
/// This many safety copies (taken before a restore) are kept.
const KEEP_SAFETY: usize = 3;

pub fn bundle_name(date: NaiveDate) -> String {
    format!("{BUNDLE_PREFIX}{}{BUNDLE_SUFFIX}", date.format("%Y%m%d"))
}

/// Safety copy of the current state, taken before a backup is restored.
pub fn safety_copy(
    db: &Db,
    settings: &Settings,
    calendars: &Path,
    dir: &Path,
) -> Result<PathBuf, bundle::BundleError> {
    std::fs::create_dir_all(dir)?;
    let now = chrono::Utc::now();
    let target = dir.join(format!(
        "{SAFETY_PREFIX}{}{BUNDLE_SUFFIX}",
        now.format("%Y%m%d-%H%M%S")
    ));
    bundle::create(db, settings, calendars, &target, now.timestamp())?;
    rotate(dir, SAFETY_PREFIX, BUNDLE_SUFFIX, KEEP_SAFETY, None);
    Ok(target)
}

/// Is `name` a safety copy, whatever its date?
pub fn is_safety_copy(name: &str) -> bool {
    name.starts_with(SAFETY_PREFIX)
}

/// Newest safety copy.
pub fn latest_safety_copy(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| stamp(n, SAFETY_PREFIX, BUNDLE_SUFFIX).is_some())
        .max()
        .map(|n| dir.join(n))
}

// ------------------------------ Second drive ------------------------------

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
/// Time between attempts until today's copy exists (e.g. the USB stick is missing).
const COPY_RETRY: Duration = Duration::from_secs(60 * 60);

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
    rotate(dir, BUNDLE_PREFIX, BUNDLE_SUFFIX, KEEP, None);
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
pub async fn run_copy(state: Arc<AppState>) {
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
        tokio::time::sleep(COPY_RETRY).await;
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

    #[test]
    fn file_name_and_recognition() {
        assert_eq!(file_name(d(2026, 11, 3)), "broker-20261103.db");
        assert!(is_backup_name("broker-20261103.db"));
        assert!(!is_backup_name("broker-20261103.db.tmp"));
        assert!(!is_backup_name("broker.db"));
        assert!(!is_backup_name("broker-2026110.db"));
        assert!(!is_backup_name("broker-2026110x.db"));
    }

    #[test]
    fn leftover_tmp_files_are_recognized() {
        let names: Vec<String> = [
            "broker-20261101.db.tmp",
            "broker-20261101.db.new",
            "broker-20261101.db.snapshot",
            "broker-20261101.db",
            "x.tmp",
            "x.new",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(stale_tmp(&names, PREFIX, SUFFIX), names[..3]);
    }

    #[test]
    fn rotation_keeps_newest_and_ignores_foreign_files() {
        let names: Vec<String> = [
            "broker-20261101.db",
            "broker-20261103.db",
            "broker-20261102.db",
            "notes.txt",
            "broker-20261103.db.tmp",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            stale_backups(&names, PREFIX, SUFFIX, 2, None),
            vec!["broker-20261101.db"]
        );
        assert!(stale_backups(&names, PREFIX, SUFFIX, 3, None).is_empty());
        assert_eq!(stale_backups(&names, PREFIX, SUFFIX, 0, None).len(), 3);
    }

    #[test]
    fn backup_once_writes_readable_db_and_rotates() {
        let db = db::open_in_memory();
        db::kv_set(&db, "probe", "value");
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("new/backup");
        // 9 days in a row: exactly KEEP files remain.
        for day in 1..=9 {
            backup_once(&db, &sub, d(2026, 11, day)).unwrap();
        }
        let mut files: Vec<String> = std::fs::read_dir(&sub)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(files.len(), KEEP);
        assert_eq!(files[0], "broker-20261103.db");
        assert_eq!(files[KEEP - 1], "broker-20261109.db");
        // The content is a real, readable SQLite database with our data.
        let conn = rusqlite::Connection::open(sub.join("broker-20261109.db")).unwrap();
        let v: String = conn
            .query_row("SELECT value FROM kv WHERE key='probe'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "value");
    }

    #[test]
    fn backup_once_fails_if_directory_is_a_file() {
        let db = db::open_in_memory();
        let f = tempfile::NamedTempFile::new().unwrap();
        let err = backup_once(&db, f.path(), d(2026, 11, 1)).unwrap_err();
        assert!(matches!(err, BackupError::Dir { .. }), "{err}");
    }

    // ----------------- Second drive -----------------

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

    #[test]
    fn newest_safety_copies_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        for n in ["20261101-010101", "20261102-010101", "20261103-010101"] {
            std::fs::write(
                dir.path().join(format!("before-restore-{n}.pidash-backup")),
                "",
            )
            .unwrap();
        }
        let db = db::open_in_memory();
        let new = safety_copy(
            &db,
            &Settings::default(),
            Path::new("/does-not-exist"),
            dir.path(),
        );
        assert_eq!(latest_safety_copy(dir.path()), Some(new.unwrap()));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), KEEP_SAFETY);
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

    #[test]
    fn backups_from_before_a_repair_survive_rotation() {
        let db = db::open_in_memory();
        let dir = tempfile::tempdir().unwrap();
        for day in 1..=5 {
            backup_once(&db, dir.path(), d(2026, 11, day)).unwrap();
        }
        db::kv_set(&db, REPLACED_KEY, &file_name(d(2026, 11, 6)));
        for day in 6..=30 {
            backup_once(&db, dir.path(), d(2026, 11, day)).unwrap();
        }
        let days: Vec<_> = list(dir.path())
            .unwrap()
            .iter()
            .map(|p| date_of(p.file_name().unwrap().to_str().unwrap()).unwrap())
            .collect();
        let want: Vec<_> = (24..=30)
            .rev()
            .chain([6, 5, 4])
            .map(|n| d(2026, 11, n))
            .collect();
        assert_eq!(days, want);
    }
}
