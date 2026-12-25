//! Opening the broker database: path, PRAGMAs, `quick_check`, copy. What happens to a
//! damaged file is described in [`crate::repair`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, ErrorCode, OpenFlags};

use super::migrations::migrate;
use super::playlists::free_reserved_ids;
use super::{Db, DbResult};
use crate::files;

/// Error while opening the database. Lets the caller (main) log it and exit with a code
/// instead of panicking.
#[derive(Debug, thiserror::Error)]
pub enum DbOpenError {
    /// The directory of the database file could not be created.
    #[error("create database directory {path}: {source}")]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    /// SQLite reports an error (open, PRAGMA, migration).
    #[error("SQLite {context}: {source}")]
    Sqlite {
        context: &'static str,
        source: rusqlite::Error,
    },
    /// A mandatory feature (e.g. foreign keys) could not be enabled.
    #[error("{0}")]
    Pragma(String),
    /// `quick_check` reports damage (the first lines).
    #[error("damaged: {0}")]
    Damaged(String),
    /// Valid SQLite file without a single table (creation was interrupted).
    #[error("empty")]
    Blank,
    /// Renaming or copying during a repair.
    #[error("repair {path}: {source}")]
    Repair {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl DbOpenError {
    pub(crate) fn sqlite(context: &'static str) -> impl FnOnce(rusqlite::Error) -> Self {
        move |source| DbOpenError::Sqlite { context, source }
    }

    pub(crate) fn code(&self) -> Option<ErrorCode> {
        match self {
            DbOpenError::Sqlite { source, .. } => source.sqlite_error_code(),
            _ => None,
        }
    }

    /// Is the content of the file provably damaged? Locks, a full disk, I/O errors and
    /// permission errors explicitly do not count.
    pub(crate) fn is_damage(&self) -> bool {
        matches!(self, DbOpenError::Damaged(_))
            || matches!(
                self.code(),
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
            )
    }

    pub(crate) fn is_busy(&self) -> bool {
        matches!(
            self.code(),
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        )
    }
}

/// Path of the broker database. Can be changed with `PIDASH_DB` (tests, development).
pub fn db_path() -> PathBuf {
    let set = crate::env_config::global().db_override();
    set.unwrap_or_else(|| "data/broker.db".into())
}

/// How long SQLite waits for a lock (short in tests).
const BUSY_WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 5000 });

/// Opens the file, sets the PRAGMAs, checks and migrates.
///
/// PRAGMAs: `journal_mode=WAL` (reads do not block writes), `synchronous=NORMAL` (safe
/// against corruption in WAL mode and easy on the SD card), `foreign_keys=ON` (cascading
/// deletion of tracks depends on it, so failing to enable it is an error).
pub(crate) fn open_checked(path: &Path) -> Result<Connection, DbOpenError> {
    // Before opening: SQLite creates `-wal`/`-shm` with the permissions of the database.
    for suffix in ["", "-wal", "-shm"] {
        files::make_private(&files::sibling(path, suffix));
    }
    // Without CREATE: an empty database must never be created here.
    let flags = OpenFlags::default() & !OpenFlags::SQLITE_OPEN_CREATE;
    let conn = Connection::open_with_flags(path, flags).map_err(DbOpenError::sqlite("open"))?;
    conn.busy_timeout(BUSY_WAIT)
        .map_err(DbOpenError::sqlite("busy_timeout"))?;
    let tables: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
        .map_err(DbOpenError::sqlite("read"))?;
    if tables == 0 {
        return Err(DbOpenError::Blank);
    }
    apply_pragmas(&conn)?;
    let problems = quick_check(&conn).map_err(DbOpenError::sqlite("quick_check"))?;
    if !problems.is_empty() {
        let first: Vec<_> = problems.iter().take(3).map(String::as_str).collect();
        return Err(DbOpenError::Damaged(first.join("; ")));
    }
    migrate(&conn).map_err(DbOpenError::sqlite("migration"))?;
    free_reserved_ids(&conn).map_err(DbOpenError::sqlite("playlist ids"))?;
    Ok(conn)
}

/// Puts the finished file `new` in place of `path` (fsync, `rename`). Remains of an old WAL
/// are removed first; otherwise SQLite would replay them into the new file.
pub(crate) fn install_db(new: &Path, path: &Path) -> std::io::Result<()> {
    files::make_private(new);
    std::fs::File::open(new)?.sync_all()?;
    for suffix in ["-wal", "-shm"] {
        remove_file(&files::sibling(path, suffix))?;
    }
    std::fs::rename(new, path)?;
    if let Some(dir) = path.parent() {
        files::sync_dir(dir);
    }
    Ok(())
}

/// Creates or migrates a database file (without WAL: a single file).
pub(crate) fn open_fresh(path: &Path) -> DbResult<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&conn)?;
    Ok(conn)
}

/// Removes a (private, temporary) database file and its side files.
pub(crate) fn remove_db_files(path: &Path) -> std::io::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        remove_file(&files::sibling(path, suffix))?;
    }
    Ok(())
}

fn remove_file(p: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Size the WAL file may keep after a checkpoint.
const WAL_KEEP_BYTES: i64 = 1 << 20;

/// Sets `journal_mode`/`synchronous`/`foreign_keys` and checks the result.
fn apply_pragmas(conn: &Connection) -> Result<(), DbOpenError> {
    let mode: String = conn
        .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
        .map_err(DbOpenError::sqlite("journal_mode"))?;
    if !mode.eq_ignore_ascii_case("wal") {
        // Not a hard error (a rollback journal works too), but unusual.
        tracing::warn!(%mode, "DB: journal_mode=WAL not active");
    }
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(DbOpenError::sqlite("synchronous"))?;
    // Shorten the WAL file after a checkpoint; without a limit it stays at the largest size
    // it ever reached.
    conn.pragma_update_and_check(None, "journal_size_limit", WAL_KEEP_BYTES, |_| Ok(()))
        .map_err(DbOpenError::sqlite("journal_size_limit"))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(DbOpenError::sqlite("foreign_keys"))?;
    let fk: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .map_err(DbOpenError::sqlite("read foreign_keys"))?;
    if fk != 1 {
        return Err(DbOpenError::Pragma("could not enable foreign_keys".into()));
    }
    Ok(())
}

/// `PRAGMA quick_check`: empty list = fine, otherwise the reported problems.
pub fn quick_check(conn: &Connection) -> DbResult<Vec<String>> {
    let mut stmt = conn.prepare("PRAGMA quick_check")?;
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    Ok(rows.into_iter().filter(|l| l != "ok").collect())
}

/// Consistent backup of the running database to `path`.
///
/// `VACUUM INTO` yields a transactionally consistent snapshot, compact and without WAL side
/// files, and unlike the online backup API it needs no extra rusqlite feature. It is
/// written to `<path>.tmp` first and then renamed atomically, so there is never half a
/// backup under the target name; after an error nothing of it stays behind. The database lock is
/// held for the duration (the database is small; controls wait briefly).
pub fn backup_to(db: &Db, path: &Path) -> DbResult<()> {
    let tmp = files::sibling(path, ".tmp");
    let io = |e: std::io::Error| rusqlite::Error::ToSqlConversionFailure(e.into());
    let res = vacuum_into(db, &tmp).and_then(|()| std::fs::rename(&tmp, path).map_err(io));
    if res.is_err() {
        // On a full disk it would take the space that is missing.
        let _ = remove_db_files(&tmp);
    }
    res
}

/// Writes a private, compact copy to the new file `tmp` and flushes it to the disk.
fn vacuum_into(db: &Db, tmp: &Path) -> DbResult<()> {
    let io = |e: std::io::Error| rusqlite::Error::ToSqlConversionFailure(e.into());
    // VACUUM INTO requires a target that does not exist or is empty. Creating it empty gives
    // it the right permissions from the start (the database holds credentials).
    remove_file(tmp).map_err(io)?;
    files::create_private(tmp).map_err(io)?;
    let tmp_str = tmp.to_str().ok_or_else(|| {
        rusqlite::Error::ToSqlConversionFailure("backup path is not UTF-8".into())
    })?;
    {
        let conn = db.lock();
        conn.execute("VACUUM INTO ?1", params![tmp_str])?;
    }
    // Without fsync the backup could be empty after a power loss.
    let file = std::fs::File::open(tmp).map_err(io)?;
    file.sync_all().map_err(io)
}

/// Fresh, migrated in-memory database (foreign keys on) for tests. Uses neither `PIDASH_DB`
/// nor the file system, so parallel tests do not interfere through the process environment.
#[cfg(test)]
pub(crate) fn open_in_memory() -> Db {
    let conn = Connection::open_in_memory().expect("open in-memory SQLite");
    conn.pragma_update(None, "foreign_keys", "ON")
        .expect("foreign_keys");
    migrate(&conn).expect("migration");
    std::sync::Arc::new(parking_lot::Mutex::new(conn))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use parking_lot::Mutex;

    use crate::db::tests::{mem, user_version};
    use crate::db::{insert_playlist, kv_set};

    // ----------------- Open, PRAGMAs, backup -----------------

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "pidash-dbtest-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pragmas_wal_and_foreign_keys_on_file_db() {
        let dir = temp_dir("pragma");
        let conn = Connection::open(dir.join("t.db")).unwrap();
        apply_pragmas(&conn).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        let sync: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sync, 1, "NORMAL");
        let busy: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert!(busy >= 5000, "busy_timeout={busy}");
        let wal: i64 = conn
            .query_row("PRAGMA journal_size_limit", [], |r| r.get(0))
            .unwrap();
        assert_eq!(wal, WAL_KEEP_BYTES);
        migrate(&conn).unwrap();
        assert!(quick_check(&conn).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn backup_to_yields_consistent_readable_copy() {
        let dir = temp_dir("backup");
        let src = Connection::open(dir.join("src.db")).unwrap();
        apply_pragmas(&src).unwrap();
        migrate(&src).unwrap();
        let db: Db = Arc::new(Mutex::new(src));
        insert_playlist(&db, "p", "Backup", "u");
        kv_set(&db, "k", "v");

        let target = dir.join("backup.db");
        backup_to(&db, &target).unwrap();
        // A second backup overwrites the first (no "already exists").
        kv_set(&db, "k", "v2");
        backup_to(&db, &target).unwrap();
        assert!(
            !dir.join("backup.db.tmp").exists(),
            "no temporary files left"
        );

        let copy = Connection::open(&target).unwrap();
        assert!(quick_check(&copy).unwrap().is_empty());
        assert_eq!(user_version(&copy), 11);
        let v: String = copy
            .query_row("SELECT value FROM kv WHERE key='k'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "v2");
        let name: String = copy
            .query_row("SELECT name FROM playlists WHERE id='p'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(name, "Backup");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// At the start and after a restore: what an older version stored can be played again.
    #[test]
    fn opening_frees_the_reserved_playlist_ids() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let old: Db = Arc::new(Mutex::new(open_fresh(&path).unwrap()));
        insert_playlist(&old, "favorites", "Favorites", "u");
        drop(old);
        let db: Db = Arc::new(Mutex::new(open_checked(&path).unwrap()));
        let all = crate::db::try_list_playlists(&db).unwrap();
        let ids = all.into_iter().map(|p| p.id);
        assert_eq!(ids.collect::<Vec<_>>(), ["favorites-2"]);
    }

    #[test]
    fn a_failed_backup_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let taken = dir.path().join("backup.db");
        std::fs::create_dir_all(taken.join("full")).unwrap();
        assert!(backup_to(&mem(), &taken).is_err());
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 1, "only the folder in its place");
    }

    #[test]
    fn backup_to_missing_directory_is_an_error() {
        let db = mem();
        let r = backup_to(&db, Path::new("/nonexistent-dir-pidash/x.db"));
        assert!(r.is_err());
    }
}
