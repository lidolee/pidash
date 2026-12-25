//! Daily database backup: a consistent copy of the broker database, written with
//! `VACUUM INTO` ([`db::backup_to`]) to `broker-YYYYMMDD.db`. Only the newest [`KEEP`]
//! files are kept.
//!
//! The SD card is the only storage medium; without a copy, a damaged `broker.db`
//! (playlists, history, notification credentials) would be lost for good. The copy lives
//! in the same `StateDirectory`, so it protects against corruption and operator error but
//! does not replace an off-device backup. For that there is the full backup file
//! ([`bundle`]), available for download and, if `PIDASH_BACKUP_COPY_DIR` is set, copied to
//! a second drive every day ([`second_drive`]).
//!
//! Target directory: `PIDASH_BACKUP_DIR`, otherwise [`DEFAULT_DIR`] (writable through the
//! unit's `ReadWritePaths=/var/lib/pidash`).

pub mod bundle;
mod second_drive;

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::NaiveDate;

pub use self::second_drive::{copy_state, run_copy};
use crate::config::Settings;
use crate::db::{self, Db};
use crate::files;

/// Default target directory (inside the systemd `StateDirectory`).
pub const DEFAULT_DIR: &str = "/var/lib/pidash/backup";

/// How many backups are kept.
pub const KEEP: usize = 7;

/// Delay before the first backup, so it does not compete with startup recovery and the
/// pollers.
const FIRST_DELAY: Duration = Duration::from_secs(5 * 60);

/// Time between two backups.
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Time to the next attempt after a backup or its copy failed (e.g. the USB stick is missing).
const RETRY: Duration = Duration::from_secs(60 * 60);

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
        tokio::time::sleep(if done { INTERVAL } else { RETRY }).await;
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
