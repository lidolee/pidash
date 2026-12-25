//! Opens the broker database for startup and replaces it if necessary.
//!
//! **Repair at startup** ([`open_or_recover`]): only if SQLite itself reports the file as
//! damaged (`SQLITE_CORRUPT`, `SQLITE_NOTADB`, `quick_check`), or if it is missing or empty, does
//! the newest verified backup take its place; the damaged file is renamed, and the last
//! [`KEEP_DAMAGED`] of them are kept. Anything else (locked, disk full, no permission) says
//! nothing about the content: the file then stays untouched and the service runs with an empty
//! in-memory database ([`open_for_start`]), so the call to prayer never depends on the database.
//!
//! **An empty database must never win unnoticed:** a new file is only created in
//! [`open_or_recover`], fully prepared next to the old one and then renamed. If a backup merely
//! cannot be read or copied, the repair is aborted and retried later instead of starting empty.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::{params, Connection, ErrorCode, OpenFlags};

use crate::db::{
    install_db, open_checked, open_fresh, quick_check, remove_db_files, Db, DbOpenError,
};
use crate::recovery::{self, Level, Notice};
use crate::{backup, files, login, start};

/// ID of the notice about the database.
const NOTICE_ID: &str = "db-recovered";

/// Opens the database for startup. Always returns a usable one; [`recovery::notices`] says what
/// was needed for that. `true` = only temporary, in memory (the file was not usable, but not
/// damaged either).
pub fn open_for_start(path: &Path, backups: &Path) -> (Db, bool) {
    let (conn, notice, temporary) = open_or_memory(path, backups);
    let db: Db = Arc::new(Mutex::new(conn));
    if let Some(n) = notice {
        recovery::report(n);
    }
    recovery::attach(&db);
    (db, temporary)
}

fn open_or_memory(path: &Path, backups: &Path) -> (Connection, Option<Notice>, bool) {
    let mut last = None;
    // A lock usually resolves itself (each attempt already waits 5 s).
    for _ in 0..3 {
        match open_or_recover(path, backups) {
            Ok((conn, how)) => return (conn, how.map(|r| r.notice()), false),
            Err(e) => {
                tracing::error!(error = %e, path = %path.display(), "broker database not usable");
                let busy = e.is_busy();
                last = Some(e);
                if !busy {
                    break;
                }
            }
        }
    }
    tracing::error!(error = ?last, "starting with an empty in-memory database");
    let conn = open_fresh(Path::new(":memory:")).expect("in-memory SQLite");
    login::locked_database(&conn).expect("in-memory SQLite");
    let notice = Notice::new(
        NOTICE_ID,
        Level::Error,
        "The database cannot be opened right now. Prayer times work, but playlists are missing, \
         changes are not saved, and nobody can sign in.",
        Some(
            "Check under Settings > Help that the disk is not full. PiDash keeps trying by itself.",
        ),
    );
    (conn, Some(notice), true)
}

/// Space a repair needs in addition to the backup (WAL, migration).
const REPAIR_RESERVE: u64 = 1 << 20;

/// Is a restart worthwhile because the database file is usable now or a repair would succeed?
/// For temporary operation; never creates a database. `avail` = free space in the directory of
/// the database (`None` = unknown).
pub fn usable_again(path: &Path, backups: &Path, avail: Option<u64>) -> bool {
    match has_content(path).and_then(|full| full.then(|| open_checked(path)).transpose()) {
        Ok(Some(_)) => return true,
        Ok(None) => {}
        Err(e) if e.is_damage() || matches!(e, DbOpenError::Blank) => {}
        Err(_) => return false,
    }
    let Ok(backup) = find_backup(backups) else {
        return false;
    };
    let need = backup
        .and_then(|b| std::fs::metadata(b).ok())
        .map_or(0, |m| m.len())
        + REPAIR_RESERVE;
    avail.is_none_or(|a| a >= need) && can_rename_beside(path)
}

/// Can a file be created and renamed next to `path`?
fn can_rename_beside(path: &Path) -> bool {
    let (a, b) = (
        files::sibling(path, ".probe"),
        files::sibling(path, ".probe2"),
    );
    let res = std::fs::write(&a, "x").and_then(|()| std::fs::rename(&a, &b));
    let _ = (std::fs::remove_file(&a), std::fs::remove_file(&b));
    res.is_ok()
}

/// What a damaged database was replaced with.
#[derive(Debug, PartialEq, Eq)]
enum Recovered {
    Backup(String),
    Fresh,
}

impl Recovered {
    fn notice(&self) -> Notice {
        match self {
            Recovered::Backup(name) => {
                let day = backup::date_of(name)
                    .map(|d| d.format(" of %-d %B %Y").to_string())
                    .unwrap_or_default();
                Notice::new(
                    NOTICE_ID,
                    Level::Warn,
                    format!(
                        "The database was damaged or missing. PiDash restored the backup{day}; \
                         playlist changes made after that are gone."
                    ),
                    Some(
                        "Browsers and screens have to sign in again. API keys removed since then \
                         work again: check them on the device with `pidash key list`. If this \
                         happens again, the memory card or disk should be replaced.",
                    ),
                )
            }
            Recovered::Fresh => Notice::new(
                NOTICE_ID,
                Level::Error,
                "The database was damaged or missing and there was no usable backup. \
                 PiDash started with an empty one: prayer times work, but playlists and paired \
                 devices are gone, and so is your account.",
                Some("Create your account again; the screen on the device shows the code for it. \
                 Then restore your backup file under Settings > Update and backup, if you have one, and pair your devices again. \
                 Without a screen, `sudo pidash setup-code` on the device shows the code."),
            ),
        }
    }
}

/// Opens the database. If it is damaged, missing or empty, the newest usable backup takes its
/// place, or else a fresh database.
fn open_or_recover(
    path: &Path,
    backups: &Path,
) -> Result<(Connection, Option<Recovered>), DbOpenError> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|source| DbOpenError::CreateDir {
            path: dir.to_path_buf(),
            source,
        })?;
    }
    if has_content(path)? {
        match open_checked(path) {
            Err(DbOpenError::Blank) => {}
            // A second look guards against a one-time read error.
            Err(e) if e.is_damage() => match open_checked(path) {
                Err(e) if e.is_damage() => {
                    tracing::error!(error = %e, path = %path.display(), "broker database damaged");
                }
                other => return other.map(|c| (c, None)),
            },
            other => return other.map(|c| (c, None)),
        }
    }
    let backup = find_backup(backups)?;
    let how = match &backup {
        Some(b) => {
            let name = b.file_name().unwrap_or_default().to_string_lossy();
            Some(Recovered::Backup(name.into_owned()))
        }
        // It is only a first start if there is no trace of an earlier database.
        None => had_db(path, backups)?.then_some(Recovered::Fresh),
    };
    // First finish the new file next to the old one (this is where a full disk fails), then move
    // the old one aside: nothing is changed until then.
    let tmp = files::sibling(path, ".restore");
    let res = prepare(&tmp, backup.as_deref(), how.as_ref())
        .and_then(|()| how.as_ref().map_or(Ok(None), |_| quarantine(path)))
        .and_then(|aside| {
            install_db(&tmp, path).map_err(repair_error(path))?;
            Ok(aside)
        });
    if res.is_err() {
        let _ = remove_db_files(&tmp);
    }
    let aside = res?;
    if let Some(how) = &how {
        tracing::warn!(?how, "broker database replaced");
        // Only now is there a good one again.
        prune_damaged(path, aside.as_deref());
    }
    Ok((open_checked(path)?, how))
}

fn repair_error(path: &Path) -> impl FnOnce(std::io::Error) -> DbOpenError + '_ {
    move |source| DbOpenError::Repair {
        path: path.to_path_buf(),
        source,
    }
}

/// Does the file exist, and is there anything in it?
fn has_content(path: &Path) -> Result<bool, DbOpenError> {
    match std::fs::metadata(path) {
        Ok(m) => Ok(m.len() > 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(repair_error(path)(e)),
    }
}

/// Was there ever a database here? Traces: the file itself, one that was moved aside, or
/// (unusable) backups.
fn had_db(path: &Path, backups: &Path) -> Result<bool, DbOpenError> {
    if path.exists() || !list_backups(backups)?.is_empty() {
        return Ok(true);
    }
    let dir = files::dir_of(path);
    let mark = format!(
        "{}.damaged-",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    for e in std::fs::read_dir(dir).map_err(repair_error(dir))? {
        let e = e.map_err(repair_error(dir))?;
        if e.file_name().to_string_lossy().starts_with(&mark) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn list_backups(dir: &Path) -> Result<Vec<PathBuf>, DbOpenError> {
    backup::list(dir).map_err(repair_error(dir))
}

/// The newest usable backup. If none is usable but one could not be read, that is an error: it
/// may be the good one.
fn find_backup(dir: &Path) -> Result<Option<PathBuf>, DbOpenError> {
    let mut unreadable = None;
    for file in list_backups(dir)? {
        match check_backup(&file) {
            Ok(()) => return Ok(Some(file)),
            Err(e) => {
                tracing::error!(error = %e, file = %file.display(), "backup not usable");
                // SQLITE_ERROR = table missing: readable, but not a backup.
                let useless = e.is_damage() || e.code() == Some(ErrorCode::Unknown);
                if !useless {
                    unreadable = Some(e);
                }
            }
        }
    }
    unreadable.map_or(Ok(None), Err)
}

fn check_backup(file: &Path) -> Result<(), DbOpenError> {
    let conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(DbOpenError::sqlite("open backup"))?;
    let problems = quick_check(&conn).map_err(DbOpenError::sqlite("check backup"))?;
    if !problems.is_empty() {
        return Err(DbOpenError::Damaged(problems.join("; ")));
    }
    // An empty file passes the quick_check but is not a backup.
    conn.query_row("SELECT count(*) FROM playlists", [], |r| r.get::<_, i64>(0))
        .map_err(DbOpenError::sqlite("read backup"))?;
    Ok(())
}

/// Builds the complete new database in `tmp`: a copy of the backup or a fresh one. The notice and
/// the mark of the repair are already in it, so even a power loss right after the rename does not
/// lose them.
fn prepare(tmp: &Path, backup: Option<&Path>, how: Option<&Recovered>) -> Result<(), DbOpenError> {
    remove_db_files(tmp).map_err(repair_error(tmp))?;
    if let Some(b) = backup {
        std::fs::copy(b, tmp).map_err(repair_error(tmp))?;
        check_backup(tmp)?;
    }
    let conn = open_fresh(tmp).map_err(DbOpenError::sqlite("new database"))?;
    let login = match backup {
        Some(_) => login::after_repair(&conn),
        None => login::new_database(&conn),
    };
    login.map_err(DbOpenError::sqlite("login"))?;
    if backup.is_none() && how.is_none() {
        start::mark_fresh(&conn).map_err(DbOpenError::sqlite("first start"))?;
    }
    if let Some(how) = how {
        let note = serde_json::to_string(&[how.notice()]).unwrap_or_default();
        let replaced = backup::REPLACED_JUST_NOW.to_string();
        for (key, value) in [(recovery::KV_KEY, note), (backup::REPLACED_KEY, replaced)] {
            conn.execute(
                "INSERT OR REPLACE INTO kv(key,value) VALUES(?1,?2)",
                params![key, value],
            )
            .map_err(DbOpenError::sqlite("new database"))?;
        }
    }
    conn.close()
        .map_err(|(_, e)| DbOpenError::sqlite("close new database")(e))
}

/// Renames the database with its WAL files (`….damaged-<time>`) and returns the new name, `None`
/// if there was nothing. The WAL has to go along: SQLite would otherwise replay it into the new
/// file.
fn quarantine(path: &Path) -> Result<Option<PathBuf>, DbOpenError> {
    let mut to = files::sibling(
        path,
        &chrono::Utc::now()
            .format(".damaged-%Y%m%d-%H%M%S")
            .to_string(),
    );
    while to.exists() {
        to = files::sibling(&to, "x");
    }
    let mut moved = false;
    for suffix in ["", "-wal", "-shm"] {
        let from = files::sibling(path, suffix);
        match std::fs::rename(&from, files::sibling(&to, suffix)) {
            Ok(()) => {
                moved = true;
                tracing::warn!(from = %from.display(), to = %to.display(), "moved aside");
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => return Err(DbOpenError::Repair { path: from, source }),
        }
    }
    Ok(moved.then_some(to))
}

/// This many damaged databases are kept.
const KEEP_DAMAGED: usize = 3;

/// Removes older files that [`quarantine`] moved aside, so a dying disk does not fill itself up.
/// `newest` is the one of this repair and always stays: with a wrong clock its name may sort
/// before the others. Files with other names stay untouched.
fn prune_damaged(path: &Path, newest: Option<&Path>) {
    let dir = files::dir_of(path);
    let mark = format!(
        "{}.damaged-",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut stamps: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|n| Some(n.strip_prefix(&mark)?.to_string()))
        .filter(|s| {
            let time = s.trim_end_matches('x');
            chrono::NaiveDateTime::parse_from_str(time, "%Y%m%d-%H%M%S").is_ok()
        })
        .collect();
    let newest = newest.and_then(|p| p.file_name()?.to_str()?.strip_prefix(&mark));
    // `false` sorts first.
    stamps.sort_unstable_by_key(|s| (Some(s.as_str()) != newest, std::cmp::Reverse(s.clone())));
    for s in stamps.iter().skip(KEEP_DAMAGED) {
        let old = dir.join(format!("{mark}{s}"));
        match remove_db_files(&old) {
            Ok(()) => tracing::info!(file = %old.display(), "removed old damaged database"),
            Err(e) => {
                tracing::warn!(file = %old.display(), error = %e, "cannot delete old damaged database")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{backup_to, insert_playlist};

    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// This includes a database that an older version created world-readable.
    #[test]
    fn only_the_service_can_read_db_wal_and_backup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broker.db");
        let files = ["", "-wal", "-shm"].map(|s| files::sibling(&path, s));
        let (conn, _) = open_or_recover(&path, dir.path()).unwrap();
        conn.execute("INSERT INTO kv VALUES('a','1')", []).unwrap();
        assert!(files.iter().all(|f| mode(f) == 0o600), "new database");
        for f in &files {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        // As after a crash: `-wal` and `-shm` still exist when opening.
        let again = open_checked(&path).unwrap();
        assert!(files.iter().all(|f| mode(f) == 0o600), "existing database");
        drop(conn);

        let copy = dir.path().join("copy.db");
        backup_to(&Arc::new(Mutex::new(again)), &copy).unwrap();
        assert_eq!(mode(&copy), 0o600);
    }

    #[test]
    fn at_most_three_damaged_databases_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let put = |n: &str| std::fs::write(dir.path().join(n), "x").unwrap();
        for d in 1..=4 {
            put(&format!("broker.db.damaged-2026110{d}-010101"));
        }
        put("broker.db.damaged-20261101-010101-wal");
        put("broker.db.damaged-20261104-010101x");
        put("broker.db.damaged-by-hand");
        put("broker.db.pre-0.2.37");
        prune_damaged(&dir.path().join("broker.db"), None);
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "broker.db.damaged-20261103-010101",
                "broker.db.damaged-20261104-010101",
                "broker.db.damaged-20261104-010101x",
                "broker.db.damaged-by-hand",
                "broker.db.pre-0.2.37",
            ]
        );
    }

    /// Database file with one playlist; closed, so without WAL files.
    fn db_file(path: &Path, playlist: &str) {
        drop(open_fresh(path).unwrap());
        let db: Db = Arc::new(Mutex::new(open_checked(path).unwrap()));
        insert_playlist(&db, playlist, playlist, "");
    }

    fn playlists(conn: &Connection) -> Vec<String> {
        let mut st = conn
            .prepare("SELECT id FROM playlists ORDER BY id")
            .unwrap();
        let ids = st.query_map([], |r| r.get(0)).unwrap();
        ids.collect::<Result<_, _>>().unwrap()
    }

    fn damaged(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains(".damaged-"))
            .collect()
    }

    /// Database `old` with the backups `one` (November 1) and `two` (November 2).
    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (db, backups) = (dir.path().join("broker.db"), dir.path().join("backup"));
        std::fs::create_dir(&backups).unwrap();
        db_file(&db, "old");
        db_file(&backups.join("broker-20261101.db"), "one");
        db_file(&backups.join("broker-20261102.db"), "two");
        (dir, db, backups)
    }

    /// Overwrites all pages from the second on: valid header, broken content.
    fn destroy_pages(path: &Path) {
        let mut b = std::fs::read(path).unwrap();
        b[4096..].fill(0xA5);
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn intact_db_stays_untouched() {
        let (dir, db, backups) = fixture();
        let (conn, how) = open_or_recover(&db, &backups).unwrap();
        assert_eq!((playlists(&conn), how), (vec!["old".to_string()], None));
        assert!(damaged(dir.path()).is_empty());
    }

    #[test]
    fn damaged_db_comes_from_the_newest_backup() {
        type Damage = fn(&Path);
        let cases: [(&str, Damage); 4] = [
            ("garbage", |p| std::fs::write(p, vec![b'x'; 9000]).unwrap()),
            ("pages", destroy_pages),
            ("truncated", |p| {
                let b = std::fs::read(p).unwrap();
                std::fs::write(p, &b[..b.len() / 2]).unwrap();
            }),
            ("header", |p| {
                let mut b = std::fs::read(p).unwrap();
                b[..100].fill(0);
                std::fs::write(p, b).unwrap();
            }),
        ];
        for (name, damage) in cases {
            let (dir, db, backups) = fixture();
            damage(&db);
            let bytes = std::fs::read(&db).unwrap();
            let (conn, how) = open_or_recover(&db, &backups).unwrap();
            assert_eq!(playlists(&conn), ["two"], "{name}");
            let how = how.expect(name);
            assert_eq!(
                how,
                Recovered::Backup("broker-20261102.db".into()),
                "{name}"
            );
            assert!(how.notice().text.contains("2 November 2026"), "{name}");
            let q = damaged(dir.path());
            assert!(
                q.iter().any(|p| std::fs::read(p).unwrap() == bytes),
                "{name}: original kept"
            );
            assert!(backups.join("broker-20261102.db").exists());
        }
    }

    /// The daily backups that follow a repair do not push out those from before it, whatever the
    /// clock said during the repair: here it is behind all backups, or one of them has a date that
    /// is yet to come.
    #[test]
    fn a_repair_with_a_wrong_clock_protects_the_backups_before_it() {
        for (year, wrong) in [(2099, None), (2026, Some("broker-21000101.db"))] {
            let (_dir, path, backups) = fixture();
            for (old, day) in [("broker-20261101.db", 1), ("broker-20261102.db", 2)] {
                let new = format!("broker-{year}110{day}.db");
                std::fs::rename(backups.join(old), backups.join(new)).unwrap();
            }
            if let Some(name) = wrong {
                db_file(&backups.join(name), "wrong clock");
            }
            destroy_pages(&path);
            let (conn, how) = open_or_recover(&path, &backups).unwrap();
            assert!(how.is_some());
            let db: Db = Arc::new(Mutex::new(conn));
            let first = chrono::NaiveDate::from_ymd_opt(year, 11, 3).unwrap();
            for day in first.iter_days().take(2 * backup::KEEP) {
                backup::backup_once(&db, &backups, day).unwrap();
            }
            for day in [1, 2] {
                let kept = backups.join(format!("broker-{year}110{day}.db"));
                assert!(kept.exists(), "{}", kept.display());
            }
        }
    }

    /// Whatever was signed out since the backup stays signed out after the repair.
    #[test]
    fn repair_does_not_revive_signed_out_browsers() {
        let (_dir, db, backups) = fixture();
        let client = |id: u32, kind: &str| {
            serde_json::json!({"id": id, "kind": kind, "name": kind, "hash": kind,
                               "created": 1, "last_used": 1})
        };
        let stored = serde_json::json!({
            "enabled": true, "last_id": 3,
            "clients": [client(1, "device"), client(2, "key")],
            "screens": [client(3, "screen")],
            "google": {"sub": "1", "email": "a@example.com", "name": "A", "picture": null},
        });
        let backup = Connection::open(backups.join("broker-20261102.db")).unwrap();
        let set = "INSERT INTO kv(key,value) VALUES('pairing',?1)";
        backup.execute(set, [stored.to_string()]).unwrap();
        drop(backup);
        destroy_pages(&db);
        let (conn, how) = open_or_recover(&db, &backups).unwrap();
        let get = "SELECT value FROM kv WHERE key='pairing'";
        let now: String = conn.query_row(get, [], |r| r.get(0)).unwrap();
        let now: serde_json::Value = serde_json::from_str(&now).unwrap();
        assert_eq!(now["enabled"], true, "stays locked");
        assert_eq!(now["clients"].as_array().unwrap().len(), 1);
        assert_eq!(now["clients"][0]["kind"], "key");
        assert_eq!(
            (&now["screens"], &now["google"]),
            (&serde_json::json!([]), &serde_json::Value::Null)
        );
        assert!(how
            .unwrap()
            .notice()
            .hint
            .unwrap()
            .contains("pidash key list"));
    }

    /// The file with the data of the user stays, even if the clock was wrong when the others were
    /// moved aside; and while there is no good database again, none of them goes.
    #[test]
    fn the_file_just_moved_aside_is_never_removed() {
        let (dir, path, backups) = fixture();
        let old: Vec<_> = (1..=3)
            .map(|d| {
                dir.path()
                    .join(format!("broker.db.damaged-2099010{d}-010101"))
            })
            .collect();
        old.iter().for_each(|f| std::fs::write(f, "old").unwrap());
        std::fs::write(&path, "the data of the user").unwrap();
        open_or_recover(&path, &backups).unwrap();
        let left = damaged(dir.path());
        assert_eq!(left.len(), KEEP_DAMAGED, "{left:?}");
        let text = |p: &PathBuf| std::fs::read_to_string(p).unwrap_or_default();
        assert!(left.iter().any(|p| text(p) == "the data of the user"));
        assert!(!old[0].exists() && old[2].exists());
    }

    #[test]
    fn damaged_and_empty_backups_are_skipped() {
        let (_dir, db, backups) = fixture();
        std::fs::write(&db, "garbage, not a database").unwrap();
        destroy_pages(&backups.join("broker-20261102.db"));
        std::fs::write(backups.join("broker-20261103.db"), "").unwrap();
        let (conn, _) = open_or_recover(&db, &backups).unwrap();
        assert_eq!(playlists(&conn), ["one"]);
    }

    #[test]
    fn fresh_db_starts_without_a_backup() {
        let (dir, db, _) = fixture();
        std::fs::write(&db, "garbage, not a database").unwrap();
        let (conn, how) = open_or_recover(&db, &dir.path().join("missing")).unwrap();
        assert!(playlists(&conn).is_empty());
        assert_eq!(how, Some(Recovered::Fresh));
        let notice = how.unwrap().notice();
        assert_eq!(notice.level, Level::Error);
        recovery::assert_plain(notice);
        assert_eq!(damaged(dir.path()).len(), 1);
    }

    #[test]
    fn first_start_is_no_repair_and_missing_db_comes_from_the_backup() {
        let (dir, db, backups) = fixture();
        let new = dir.path().join("new/broker.db");
        let (_c, how) = open_or_recover(&new, &dir.path().join("new/backup")).unwrap();
        assert_eq!(how, None);
        // Power loss after moving the file aside: only an old WAL is left.
        std::fs::remove_file(&db).unwrap();
        std::fs::write(files::sibling(&db, "-wal"), "leftover").unwrap();
        let (conn, how) = open_or_recover(&db, &backups).unwrap();
        assert_eq!(playlists(&conn), ["two"]);
        assert!(how.is_some());
    }

    /// A locked database is not damaged: replace nothing, rename nothing.
    #[test]
    fn locked_db_is_never_replaced() {
        let (dir, db, backups) = fixture();
        let other = Connection::open(&db).unwrap();
        other
            .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE;")
            .unwrap();
        let err = open_or_recover(&db, &backups).unwrap_err();
        assert!(err.is_busy() && !err.is_damage(), "{err}");
        assert!(!usable_again(&db, &backups, None));
        assert!(damaged(dir.path()).is_empty());
        other.execute_batch("COMMIT").unwrap();
        drop(other);
        assert!(usable_again(&db, &backups, None));
        assert_eq!(playlists(&open_checked(&db).unwrap()), ["old"]);
    }

    /// Not usable, but not damaged (here: the path is a directory).
    #[test]
    fn unusable_path_starts_temporarily_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("broker.db");
        std::fs::create_dir(&db).unwrap();
        std::fs::write(db.join("x"), "x").unwrap();
        let (conn, notice, temporary) = open_or_memory(&db, dir.path());
        assert!(temporary && playlists(&conn).is_empty());
        recovery::assert_plain(notice.clone().unwrap());
        assert_eq!(notice.unwrap().level, Level::Error);
        assert!(db.join("x").exists() && damaged(dir.path()).is_empty());
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut n: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        n.sort();
        n
    }

    /// Disk full during the repair (here: the temporary file cannot be created): change nothing,
    /// create nothing empty, and succeed later.
    #[test]
    fn failed_repair_changes_nothing_and_succeeds_later() {
        for content in [Some("garbage, not a database"), Some(""), None] {
            let (dir, db, backups) = fixture();
            std::fs::remove_file(&db).unwrap();
            if let Some(t) = content {
                std::fs::write(&db, t).unwrap();
            }
            let blocker = files::sibling(&db, ".restore");
            std::fs::create_dir_all(blocker.join("x")).unwrap();
            let before = file_names(dir.path());
            let (conn, notice, temporary) = open_or_memory(&db, &backups);
            assert!(temporary && playlists(&conn).is_empty());
            assert_eq!(notice.unwrap().level, Level::Error);
            if content.is_none() {
                assert!(open_checked(&db).is_err());
            }
            // Too little space: no restart, and checking creates nothing.
            assert!(!usable_again(&db, &backups, Some(1000)), "{content:?}");
            assert!(usable_again(&db, &backups, Some(1 << 30)), "{content:?}");
            assert_eq!(file_names(dir.path()), before, "{content:?}");
            std::fs::remove_dir_all(&blocker).unwrap();
            let (conn, how) = open_or_recover(&db, &backups).unwrap();
            assert_eq!(playlists(&conn), ["two"], "{content:?}");
            assert!(how.is_some());
        }
    }

    /// A database that was started but has no tables yet is not a database.
    #[test]
    fn db_without_tables_comes_from_the_backup() {
        let (_dir, db, backups) = fixture();
        std::fs::remove_file(&db).unwrap();
        let c = Connection::open(&db).unwrap();
        c.pragma_update(None, "journal_mode", "WAL").unwrap();
        c.close().unwrap();
        assert!(std::fs::metadata(&db).unwrap().len() > 0);
        let (conn, how) = open_or_recover(&db, &backups).unwrap();
        assert_eq!(playlists(&conn), ["two"]);
        assert!(how.is_some());
    }

    /// A backup that cannot be read may be good: neither skip it and start empty nor restart
    /// forever.
    #[test]
    fn unreadable_backup_never_leads_to_an_empty_db() {
        let (dir, db, backups) = fixture();
        std::fs::remove_file(&db).unwrap();
        for n in ["broker-20261101.db", "broker-20261102.db"] {
            std::fs::remove_file(backups.join(n)).unwrap();
            std::fs::create_dir(backups.join(n)).unwrap();
        }
        assert!(open_or_recover(&db, &backups).is_err());
        assert!(!usable_again(&db, &backups, None));
        // The same if the directory itself cannot be read.
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(open_or_recover(&db, &file).is_err());
        assert!(!db.exists());
        // An older, readable backup is enough.
        db_file(&backups.join("broker-20261031.db"), "zero");
        let (conn, _) = open_or_recover(&db, &backups).unwrap();
        assert_eq!(playlists(&conn), ["zero"]);
    }

    /// Starting empty although there was a database before: always with a notice, which also
    /// survives a power loss right afterwards.
    #[test]
    fn starting_empty_is_always_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (db, backups) = (dir.path().join("broker.db"), dir.path().join("backup"));
        std::fs::create_dir(&backups).unwrap();
        std::fs::write(
            backups.join("broker-20261101.db"),
            "garbage, not a database",
        )
        .unwrap();
        let (_c, how) = open_or_recover(&db, &backups).unwrap();
        assert_eq!(how, Some(Recovered::Fresh), "only damaged backups");
        // Power loss between moving aside and renaming, without a backup.
        std::fs::remove_dir_all(&backups).unwrap();
        std::fs::rename(&db, dir.path().join("broker.db.damaged-20261101-010101")).unwrap();
        let (conn, how) = open_or_recover(&db, &backups).unwrap();
        assert_eq!(how, Some(Recovered::Fresh), "database moved aside");
        let note: String = conn
            .query_row(
                "SELECT value FROM kv WHERE key=?1",
                [recovery::KV_KEY],
                |r| r.get(0),
            )
            .unwrap();
        assert!(note.contains("no usable backup"), "{note}");
    }

    /// Card mounted read-only: damaged, but not repairable. No restart every minute.
    #[test]
    fn read_only_directory_triggers_no_restart() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, db, backups) = fixture();
        std::fs::write(&db, "garbage, not a database").unwrap();
        let chmod =
            |m| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(m)).unwrap();
        chmod(0o555);
        // root can write anyway: the test then proves nothing.
        let root = std::fs::write(dir.path().join("root"), "").is_ok();
        let (_c, _, temporary) = open_or_memory(&db, &backups);
        let usable = usable_again(&db, &backups, None);
        chmod(0o755);
        if !root {
            assert!(temporary && !usable);
            assert!(usable_again(&db, &backups, None), "writable again");
        }
    }
}
