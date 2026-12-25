//! The backup file: database, settings and calendar addresses in one.
//!
//! **Format:** itself an SQLite file: the known tables plus [`INFO_TABLE`] with settings,
//! calendars and header data. No archive, hence no file names and no path traversal;
//! `integrity_check` detects a truncated file.
//!
//! **Not included** (the web app says so too): pairings, tokens, passwords, cookies
//! ([`private_kv`], unknown tables) and the media files.
//!
//! **Restoring:** the uploaded file never replaces anything directly. Its rows are checked and
//! copied into a freshly created DB (which keeps out foreign triggers, views and columns); the
//! finished result goes to `ready/`. The `rename` to that place is the point of no return:
//! [`apply_pending`] swaps everything in at the next start and can be repeated any number of
//! times after a power failure.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::config::{self, Settings, ValidatedSettings};
use crate::db::{self, Db, PlaylistId, YtId};
use crate::{files, library, plugins};

/// Largest accepted file (the DB without media is a few MB).
pub const MAX_BYTES: usize = 32 << 20;
const FORMAT: i64 = 1;
const INFO_TABLE: &str = "pidash_backup";
/// Tables in the backup, parents before children; [`tables`] adds those of the plugins.
/// Everything else stays on the device.
const TABLES: &[&str] = &[
    "playlists",
    "tracks",
    "kv",
    "events",
    "play_history",
    "library_loudness",
];
/// kv keys that never leave the device and never come from outside: secrets and short-lived
/// state; [`private_kv`] adds those of the plugins. The general patterns also catch what a plugin
/// forgot to name.
const PRIVATE_KV: &str = "key LIKE '%token%' OR key LIKE '%secret%' OR key LIKE '%password%' \
    OR key LIKE '%cookie%' OR key LIKE '%pair%' OR key LIKE '%session%' \
    OR key LIKE '%credential%' OR key LIKE '%apikey%' OR key LIKE 'recovery%' OR key LIKE 'btduck%' \
    OR key IN ('local_level', 'local_in_use', 'yt_blocked_until_ms', 'clock_last_synced', 'sleep_until')";

fn tables() -> Vec<&'static str> {
    [TABLES, &plugins::backup().tables].concat()
}

/// Condition in SQL.
fn private_kv() -> String {
    let private = plugins::backup().private;
    let own = private.iter().map(|k| format!(" OR key LIKE '{k}%'"));
    format!("({PRIVATE_KV}{})", own.collect::<String>())
}

#[derive(Debug, thiserror::Error)]
pub enum BundleError {
    /// The file is unusable (text for the user).
    #[error("{0}")]
    Rejected(String),
    #[error("backup: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("backup: {0}")]
    Io(#[from] std::io::Error),
}

fn reject<T>(msg: impl Into<String>) -> Result<T, BundleError> {
    Err(BundleError::Rejected(msg.into()))
}

/// What a backup file contains (for the confirmation in the web app).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub created_at: i64,
    pub app_version: String,
    pub playlists: i64,
    pub tracks: i64,
    pub calendars: usize,
    /// Entries dropped because of invalid values.
    pub skipped: usize,
}

/// Where everything lives (temporary in tests).
#[derive(Clone, Debug)]
pub struct Places {
    pub db: PathBuf,
    pub config: PathBuf,
    pub calendars: PathBuf,
    /// Working directory next to the DB (same file system, otherwise `rename` fails).
    pub work: PathBuf,
}

impl Places {
    pub fn from_env() -> Self {
        let db = db::db_path();
        Self {
            work: files::sibling(&db, ".restore.d"),
            config: config::config_path(),
            calendars: crate::env_config::global().calendars_file().into(),
            db,
        }
    }

    fn ready(&self) -> PathBuf {
        self.work.join("ready")
    }
    fn result(&self) -> PathBuf {
        self.work.join("last.json")
    }
}

const STAGED_DB: &str = "broker.db";
const STAGED_CONFIG: &str = "pidash.toml";
const STAGED_CALENDARS: &str = "calendars.txt";

// ---------- Create ----------

/// Writes the backup file to `target` (atomically).
pub fn create(
    db: &Db,
    settings: &Settings,
    calendars: &Path,
    target: &Path,
    now: i64,
) -> Result<(), BundleError> {
    let snapshot = files::sibling(target, ".snapshot");
    let tmp = files::sibling(target, ".new");
    let res = (|| {
        db::backup_to(db, &snapshot)?;
        db::remove_db_files(&tmp)?;
        let conn = db::open_fresh(&tmp)?;
        copy_tables(&conn, &snapshot)?;
        conn.execute_batch(&format!(
            "CREATE TABLE {INFO_TABLE}(key TEXT PRIMARY KEY, value TEXT NOT NULL)"
        ))?;
        let put = |k: &str, v: &str| {
            conn.execute(
                &format!("INSERT INTO {INFO_TABLE} VALUES(?1,?2)"),
                params![k, v],
            )
        };
        put("format", &FORMAT.to_string())?;
        put("created_at", &now.to_string())?;
        put("app_version", env!("CARGO_PKG_VERSION"))?;
        put(
            "settings",
            &toml::to_string_pretty(settings).map_err(std::io::Error::other)?,
        )?;
        // Always there: "no calendars" is a state to restore as well.
        let calendars = match std::fs::read_to_string(calendars) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            text => text?,
        };
        put("calendars", &calendars)?;
        conn.close().map_err(|(_, e)| e)?;
        db::install_db(&tmp, target)?;
        Ok(())
    })();
    let _ = db::remove_db_files(&snapshot);
    let _ = db::remove_db_files(&tmp);
    res
}

/// Copies the backed-up tables from the file `from` to `conn`: only columns known to both
/// (older schemas get the default values).
fn copy_tables(conn: &Connection, from: &Path) -> Result<(), BundleError> {
    let from = from
        .to_str()
        .ok_or_else(|| std::io::Error::other("path is not UTF-8"))?;
    conn.execute("ATTACH ?1 AS src", params![from])?;
    // `sanitize` removes orphaned tracks; they must not abort the copy here.
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    let tx = conn.unchecked_transaction()?;
    for t in tables() {
        let theirs = columns(&tx, "src", t)?;
        let cols: Vec<String> = columns(&tx, "main", t)?
            .into_iter()
            .filter(|c| theirs.contains(c))
            .map(|c| format!("\"{c}\""))
            .collect();
        if cols.is_empty() {
            continue;
        }
        let cols = cols.join(",");
        let filter = if t == "kv" {
            format!(" WHERE NOT {}", private_kv())
        } else {
            String::new()
        };
        tx.execute(
            &format!("INSERT INTO main.{t}({cols}) SELECT {cols} FROM src.{t}{filter}"),
            [],
        )?;
    }
    tx.commit()?;
    conn.execute("DETACH src", [])?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

/// Columns of a table, empty if it does not exist.
fn columns(conn: &Connection, schema: &str, table: &str) -> rusqlite::Result<Vec<String>> {
    let mut st = conn.prepare("SELECT name FROM pragma_table_info(?1, ?2)")?;
    let rows = st.query_map([table, schema], |r| r.get(0))?;
    rows.collect()
}

// ---------- Check and prepare ----------

/// Checked content, ready as a new DB in `dir`.
pub struct Checked {
    pub summary: Summary,
    dir: PathBuf,
}

/// Checks the uploaded file completely and builds the new state from it in `places.work`.
/// Changes nothing on the running device.
pub fn check(bytes: &[u8], places: &Places) -> Result<Checked, BundleError> {
    if !bytes.starts_with(b"SQLite format 3\0") {
        return reject("This is not a PiDash backup file.");
    }
    let dir = places.work.join("staged");
    let _ = std::fs::remove_dir_all(&dir);
    private_dir(&places.work)?;
    private_dir(&dir)?;
    let upload = dir.join("upload");
    let res = std::fs::write(&upload, bytes)
        .map_err(BundleError::from)
        .and_then(|()| build_staged(&upload, &dir));
    let _ = db::remove_db_files(&upload);
    match res {
        Ok(summary) => Ok(Checked { summary, dir }),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(match e {
                // With a foreign file, every SQL error is a defect of the file.
                BundleError::Sql(e) if !is_local(&e) => {
                    tracing::warn!(error = %e, "backup file rejected");
                    BundleError::Rejected("The backup file is damaged or incomplete.".into())
                }
                e => e,
            })
        }
    }
}

/// An error of the device (disk full, I/O), not of the file.
fn is_local(e: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::*;
    matches!(
        e.sqlite_error_code(),
        Some(DiskFull | SystemIoFailure | CannotOpen | ReadOnly | PermissionDenied | OutOfMemory)
    )
}

fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

fn build_staged(upload: &Path, dir: &Path) -> Result<Summary, BundleError> {
    let src = Connection::open(upload)?;
    src.pragma_update(None, "trusted_schema", "OFF")?;
    src.pragma_update(None, "cell_size_check", "ON")?;
    let ok: String = src.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    if ok != "ok" {
        return reject("The backup file is damaged or incomplete.");
    }
    let info = |k: &str| {
        src.query_row(
            &format!("SELECT value FROM {INFO_TABLE} WHERE key=?1"),
            [k],
            |r| r.get::<_, String>(0),
        )
        .optional()
    };
    let is_backup: bool = src.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [INFO_TABLE],
        |r| r.get(0),
    )?;
    if !is_backup {
        return reject("This is not a PiDash backup file.");
    }
    // A newer schema could not be taken over without loss.
    let format: i64 = info("format")?.and_then(|v| v.parse().ok()).unwrap_or(0);
    let version: i64 = src.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if format > FORMAT || version > db::schema_version() {
        return reject(
            "This backup was made by a newer PiDash version. Update this device first, then restore.",
        );
    }
    if format != FORMAT || version < 1 {
        return reject("The backup file is damaged or incomplete.");
    }
    // Plain tables only: nothing that runs foreign SQL code when read.
    let odd: i64 = src.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type IN ('view','trigger') \
           OR sql LIKE 'CREATE VIRTUAL%'",
        [],
        |r| r.get(0),
    )?;
    let mut generated = 0i64;
    for t in tables().into_iter().chain([INFO_TABLE]) {
        generated += src.query_row(
            "SELECT count(*) FROM pragma_table_xinfo(?1) WHERE hidden<>0",
            [t],
            |r| r.get::<_, i64>(0),
        )?;
    }
    if odd + generated > 0 {
        return reject("The backup file contains unexpected content and was not accepted.");
    }

    let settings = info("settings")?.unwrap_or_default();
    let settings = config::parse_validated(&settings, None).map_err(|e| {
        BundleError::Rejected(format!(
            "The settings in the backup file are not valid: {e}"
        ))
    })?;
    let mut skipped = 0;
    let calendars = info("calendars")?.map(|t| clean_calendars(&t, &mut skipped));
    let created_at = info("created_at")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let app_version = info("app_version")?.unwrap_or_default();
    src.close().map_err(|(_, e)| e)?;

    let staged = dir.join(STAGED_DB);
    let conn = db::open_fresh(&staged)?;
    conn.pragma_update(None, "trusted_schema", "OFF")?;
    copy_tables(&conn, upload)?;
    skipped += sanitize(&conn)?;
    let count = |t: &str| conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0));
    let summary = Summary {
        created_at,
        app_version: app_version.chars().take(40).collect(),
        playlists: count("playlists")?,
        tracks: count("tracks")?,
        calendars: calendars.as_deref().map_or(0, calendar_count),
        skipped,
    };
    conn.close().map_err(|(_, e)| e)?;

    write_settings(&dir.join(STAGED_CONFIG), &settings)?;
    if let Some(text) = calendars {
        files::write_atomic(&dir.join(STAGED_CALENDARS), text.as_bytes(), 0o600)?;
    }
    Ok(summary)
}

fn write_settings(path: &Path, s: &ValidatedSettings) -> std::io::Result<()> {
    let body = toml::to_string_pretty(&**s).map_err(std::io::Error::other)?;
    files::write_atomic(path, body.as_bytes(), 0o640)
}

fn calendar_count(text: &str) -> usize {
    let real = |l: &&str| !l.trim().is_empty() && !l.trim().starts_with('#');
    text.lines().filter(real).count()
}

/// Only http(s) addresses and comments: `curl` would open `file://` as well.
fn clean_calendars(text: &str, skipped: &mut usize) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let l = line.trim();
        let ok = l.is_empty()
            || l.starts_with('#')
            || !l.chars().any(char::is_control)
                && url::Url::parse(l).is_ok_and(|u| matches!(u.scheme(), "http" | "https"));
        if ok {
            out.push_str(l);
            out.push('\n');
        } else {
            *skipped += 1;
        }
    }
    out
}

/// Checks the copied rows by the same rules as the API. Invalid rows are dropped (or fields
/// emptied) instead of making an otherwise good backup unusable. Returns the number of
/// affected rows.
fn sanitize(conn: &Connection) -> Result<usize, BundleError> {
    let tx = conn.unchecked_transaction()?;
    let mut n = 0;
    // SQLite accepts any type in any column; a BLOB in a text column would later make every
    // query of the table fail.
    for t in tables() {
        let mut st = tx.prepare("SELECT name, type FROM pragma_table_info(?1)")?;
        let cols: Vec<(String, String)> = st
            .query_map([t], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (col, ty) in cols {
            let allowed = match ty.as_str() {
                "TEXT" => "'text','null'",
                "INTEGER" => "'integer','null'",
                _ => "'real','integer','null'",
            };
            n += tx.execute(
                &format!("DELETE FROM {t} WHERE typeof(\"{col}\") NOT IN ({allowed})"),
                [],
            )?;
        }
    }
    let texts = |sql: &str| -> rusqlite::Result<Vec<(i64, String, String)>> {
        let mut st = tx.prepare(sql)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect()
    };
    // Whether the address of a playlist can be fetched from is up to the feature that fetches.
    for (row, id, _url) in texts("SELECT rowid, id, url FROM playlists")? {
        if PlaylistId::parse(&id).is_err() {
            n += tx.execute("DELETE FROM playlists WHERE rowid=?1", [row])?;
        }
    }
    for (row, id, file) in texts("SELECT rowid, yt_id, file FROM tracks")? {
        if YtId::parse(&id).is_err() {
            n += tx.execute("DELETE FROM tracks WHERE rowid=?1", [row])?;
        } else if !file.is_empty() && library::safe_file_name(&file).is_none() {
            n += tx.execute("UPDATE tracks SET file='' WHERE rowid=?1", [row])?;
        }
    }
    n += plugins::check_restored(&tx)?;
    n += tx.execute(
        "DELETE FROM tracks WHERE playlist_id NOT IN (SELECT id FROM playlists)",
        [],
    )?;
    tx.commit()?;
    Ok(n)
}

impl Checked {
    /// Only inspected: discard what was prepared.
    pub fn discard(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// Takes the pairings and other private data of the running device into the new state and
    /// releases it for the next start. From here on it counts, even after a power failure.
    pub fn commit(self, live: &Db, places: &Places) -> Result<(), BundleError> {
        let staged = self.dir.join(STAGED_DB);
        let snapshot = self.dir.join("live");
        db::backup_to(live, &snapshot)?;
        let conn = Connection::open(&staged)?;
        keep_private(&conn, &snapshot)?;
        conn.close().map_err(|(_, e)| e)?;
        db::remove_db_files(&snapshot)?;
        files::write_atomic(
            &self.dir.join("summary.json"),
            &serde_json::to_vec(&self.summary).map_err(std::io::Error::other)?,
            0o600,
        )?;
        std::fs::File::open(&staged)?.sync_all()?;
        files::sync_dir(&self.dir);
        let ready = places.ready();
        let _ = std::fs::remove_dir_all(&ready);
        std::fs::rename(&self.dir, &ready)?;
        files::sync_dir(&places.work);
        Ok(())
    }
}

/// What is never part of a backup is kept from the device itself when restoring.
fn keep_private(conn: &Connection, live: &Path) -> Result<(), BundleError> {
    let live = live
        .to_str()
        .ok_or_else(|| std::io::Error::other("path is not UTF-8"))?;
    conn.execute("ATTACH ?1 AS live", params![live])?;
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        &format!(
            "INSERT OR REPLACE INTO main.kv SELECT * FROM live.kv WHERE {}",
            private_kv()
        ),
        [],
    )?;
    let own: Vec<(String, String)> = {
        let mut st = tx.prepare(
            "SELECT name, sql FROM live.sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    let ours = tables();
    for (name, sql) in own {
        if ours.contains(&name.as_str()) {
            continue;
        }
        if columns(&tx, "main", &name)?.is_empty() {
            tx.execute(&sql, [])?;
        }
        tx.execute(
            &format!("INSERT OR REPLACE INTO main.\"{name}\" SELECT * FROM live.\"{name}\""),
            [],
        )?;
    }
    tx.commit()?;
    conn.execute("DETACH live", [])?;
    Ok(())
}

// ---------- Apply at startup ----------

/// Result of the last restore (for the web app).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub at: i64,
    pub ok: bool,
    /// When the restored backup was created.
    pub created_at: i64,
    pub message: String,
}

pub fn last_outcome(places: &Places) -> Option<Outcome> {
    serde_json::from_slice(&std::fs::read(places.result()).ok()?).ok()
}

/// Swaps in a released state at startup, before anything opens the files. If preparing the
/// files already fails, everything stays as it was.
pub fn apply_pending(places: &Places, now: DateTime<Utc>) {
    let ready = places.ready();
    let done = places.work.join("done");
    let _ = std::fs::remove_dir_all(&done);
    if !ready.is_dir() {
        return;
    }
    let created_at = std::fs::read(ready.join("summary.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["created_at"].as_i64())
        .unwrap_or(0);
    let (ok, message) = match apply(&ready, places) {
        Ok(()) => (true, "The backup was restored."),
        Err(e) => {
            tracing::error!(error = %e, "restore failed");
            (
                false,
                "The backup could not be restored. PiDash is running with its previous data.",
            )
        }
    };
    let out = Outcome {
        at: now.timestamp(),
        ok,
        created_at,
        message: message.into(),
    };
    let saved = serde_json::to_vec(&out)
        .map_err(std::io::Error::other)
        .and_then(|b| files::write_atomic(&places.result(), &b, 0o600));
    if let Err(e) = saved {
        tracing::warn!(error = %e, "restore result not saved");
    }
    // Only now is the operation done. Rename first: an interrupted delete would otherwise
    // leave half a state behind, which would "fail" at the next start.
    let gone = std::fs::rename(&ready, &done).and_then(|()| std::fs::remove_dir_all(&done));
    if let Err(e) = gone {
        tracing::error!(error = %e, "prepared state not removed");
    }
    tracing::warn!(ok, "backup applied");
}

fn apply(ready: &Path, places: &Places) -> Result<(), BundleError> {
    // 1. Read everything and place the (large) DB next to the old one; nothing is replaced yet.
    let settings = std::fs::read_to_string(ready.join(STAGED_CONFIG))?;
    let settings = config::parse_validated(&settings, None)
        .map_err(|e| BundleError::Rejected(e.to_string()))?;
    let calendars = match std::fs::read(ready.join(STAGED_CALENDARS)) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let new_db = files::sibling(&places.db, ".restore");
    db::remove_db_files(&new_db)?;
    if let Err(e) = std::fs::copy(ready.join(STAGED_DB), &new_db) {
        let _ = db::remove_db_files(&new_db);
        return Err(e.into());
    }
    let conn = Connection::open(&new_db)?;
    if !db::quick_check(&conn)?.is_empty() {
        let _ = db::remove_db_files(&new_db);
        return reject("prepared database is damaged");
    }
    conn.close().map_err(|(_, e)| e)?;
    // 2. Replace. If the power fails here, the next start repeats everything; on an error the
    //    files already replaced are put back.
    let old = [&places.config, &places.calendars].map(|p| (p, std::fs::read(p)));
    let res = config::save_to(&places.config, &settings)
        .and_then(|()| match calendars {
            Some(bytes) if bytes.trim_ascii().is_empty() => remove_if_there(&places.calendars),
            Some(bytes) => files::write_atomic(&places.calendars, &bytes, 0o600),
            // A file from an older version does not say whether there were any.
            None => Ok(()),
        })
        .and_then(|()| db::install_db(&new_db, &places.db));
    if res.is_err() {
        for (path, before) in old {
            let undone = match before {
                Ok(bytes) => files::write_atomic(path, &bytes, 0o600),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => remove_if_there(path),
                Err(e) => Err(e),
            };
            if let Err(e) = undone {
                tracing::error!(file = %path.display(), error = %e, "previous state not put back");
            }
        }
        let _ = db::remove_db_files(&new_db);
    }
    Ok(res?)
}

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use parking_lot::Mutex;

    /// A device with its own DB file, settings and calendars.
    struct Device {
        _dir: tempfile::TempDir,
        places: Places,
        db: Db,
        settings: Settings,
    }

    const CALENDARS: &str = "# private\nhttps://calendar.example/secret.ics\n";

    fn device(playlist: &str, latitude: f64) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let places = Places {
            db: dir.path().join("broker.db"),
            config: dir.path().join("pidash.toml"),
            calendars: dir.path().join("calendars.txt"),
            work: dir.path().join("work"),
        };
        let settings = Settings {
            latitude,
            ..Settings::default()
        };
        config::save_to(&places.config, &settings.clone().validate().unwrap()).unwrap();
        std::fs::write(&places.calendars, CALENDARS).unwrap();
        let conn = db::open_fresh(&places.db).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        let db: Db = Arc::new(Mutex::new(conn));
        db::try_insert_playlist(&db, playlist, "Name", "").unwrap();
        db::try_upsert_track(&db, playlist, "abc", Some("T"), "abc.mp3", 1, Some(9)).unwrap();
        db::kv_set(&db, "normalize", "0");
        db::kv_set(&db, "pairing", &format!("SECRET-{playlist}"));
        db::kv_set(&db, "google_calendars", &format!("SECRET-{playlist}"));
        db.lock()
            .execute_batch(&format!(
                "CREATE TABLE paired(id TEXT PRIMARY KEY, hash TEXT); \
                 INSERT INTO paired VALUES('{playlist}','TOPSECRET');"
            ))
            .unwrap();
        Device {
            _dir: dir,
            places,
            db,
            settings,
        }
    }

    impl Device {
        fn backup(&self) -> Vec<u8> {
            let f = self.places.work.with_file_name("out.pidash-backup");
            create(&self.db, &self.settings, &self.places.calendars, &f, 77).unwrap();
            std::fs::read(f).unwrap()
        }
        /// Everything a restore may replace.
        fn state(&self) -> (Vec<String>, String, String) {
            let c = Connection::open(&self.places.db).unwrap();
            (
                list(&c, "SELECT id FROM playlists"),
                std::fs::read_to_string(&self.places.config).unwrap(),
                std::fs::read_to_string(&self.places.calendars).unwrap(),
            )
        }
        fn restart(&self) {
            apply_pending(&self.places, DateTime::from_timestamp(99, 0).unwrap());
        }
    }

    fn list(c: &Connection, sql: &str) -> Vec<String> {
        let mut st = c.prepare(sql).unwrap();
        let rows = st.query_map([], |r| r.get(0)).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }

    /// Modifies a backup file afterwards (as an attacker would).
    fn tampered(bytes: &[u8], sql: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x");
        std::fs::write(&f, bytes).unwrap();
        let c = Connection::open(&f).unwrap();
        c.pragma_update(None, "foreign_keys", "OFF").unwrap();
        c.execute_batch(sql).unwrap();
        c.close().unwrap();
        std::fs::read(f).unwrap()
    }

    fn rejection(bytes: &[u8], places: &Places) -> String {
        match check(bytes, places) {
            Err(BundleError::Rejected(m)) => m,
            Err(e) => panic!("wrong kind of error: {e}"),
            Ok(_) => panic!("accepted"),
        }
    }

    #[test]
    fn backup_restores_on_another_device() {
        let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
        let checked = check(&a.backup(), &b.places).unwrap();
        assert_eq!(
            checked.summary,
            Summary {
                created_at: 77,
                app_version: env!("CARGO_PKG_VERSION").into(),
                playlists: 1,
                tracks: 1,
                calendars: 1,
                skipped: 0
            }
        );
        let before = b.state();
        checked.commit(&b.db, &b.places).unwrap();
        assert_eq!(b.state(), before, "unchanged until the restart");
        b.restart();
        assert_eq!(b.state(), a.state());
        let c = Connection::open(&b.places.db).unwrap();
        assert_eq!(
            list(&c, "SELECT value FROM kv WHERE key='normalize'"),
            ["0"]
        );
        assert_eq!(list(&c, "SELECT yt_id FROM tracks"), ["abc"]);
        // Pairings remain those of the device, not those of the backup.
        assert_eq!(list(&c, "SELECT id FROM paired"), ["rock"]);
        assert_eq!(
            list(&c, "SELECT value FROM kv WHERE key='pairing'"),
            ["SECRET-rock"]
        );
        let out = last_outcome(&b.places).unwrap();
        assert!(out.ok && out.created_at == 77 && out.at == 99);
        // Interrupted during cleanup: the next start does not report a failure.
        let half = b.places.work.join("done");
        std::fs::create_dir(&half).unwrap();
        std::fs::write(half.join("summary.json"), "{}").unwrap();
        b.restart();
        assert!(last_outcome(&b.places).unwrap().ok && !half.exists());
        assert!(!b.places.ready().exists());
    }

    #[test]
    fn file_contains_no_secrets() {
        let a = device("jazz", 10.0);
        let bytes = a.backup();
        assert!(!bytes.windows(6).any(|w| w == b"SECRET"));
        // Nor can a backup smuggle in a pairing.
        let evil = tampered(
            &bytes,
            "INSERT INTO kv VALUES('pairing','stranger'); \
             CREATE TABLE paired(id TEXT PRIMARY KEY, hash TEXT); \
             INSERT INTO paired VALUES('stranger','x');",
        );
        check(&evil, &a.places)
            .unwrap()
            .commit(&a.db, &a.places)
            .unwrap();
        a.restart();
        let c = Connection::open(&a.places.db).unwrap();
        assert_eq!(list(&c, "SELECT id FROM paired"), ["jazz"]);
        assert_eq!(
            list(&c, "SELECT value FROM kv WHERE key='pairing'"),
            ["SECRET-jazz"]
        );
    }

    /// Switch and devices (kv `pairing`, see module `pairing`) belong to the device: a backup
    /// does not even overwrite "never set up".
    #[test]
    fn backup_neither_enables_nor_disables_pairing() {
        let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
        let evil = tampered(&a.backup(), "INSERT INTO kv VALUES('pairing','{}')");
        for own in [None, Some(r#"{"enabled":true,"last_id":3,"clients":[]}"#)] {
            b.db.lock()
                .execute("DELETE FROM kv WHERE key='pairing'", [])
                .unwrap();
            if let Some(v) = own {
                db::kv_set(&b.db, "pairing", v);
            }
            check(&evil, &b.places)
                .unwrap()
                .commit(&b.db, &b.places)
                .unwrap();
            let c = Connection::open(b.places.ready().join(STAGED_DB)).unwrap();
            let got = list(&c, "SELECT value FROM kv WHERE key='pairing'");
            assert_eq!(got.first().map(String::as_str), own);
        }
    }

    /// An older time would make the device distrust its clock, an older timer stop the music.
    #[test]
    fn state_of_the_moment_stays_that_of_the_device() {
        let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
        db::kv_set(&b.db, "clock_last_synced", "2000");
        let old = tampered(
            &a.backup(),
            "INSERT INTO kv VALUES('clock_last_synced','1000'); \
             INSERT INTO kv VALUES('sleep_until','1000'); \
             INSERT INTO kv VALUES('adhan_last','{}'); \
             INSERT INTO kv VALUES('resume','{}');",
        );
        let checked = check(&old, &b.places).unwrap();
        checked.commit(&b.db, &b.places).unwrap();
        b.restart();
        let c = Connection::open(&b.places.db).unwrap();
        let value = |key| list(&c, &format!("SELECT value FROM kv WHERE key='{key}'"));
        assert_eq!(value("clock_last_synced"), ["2000"]);
        assert!(value("sleep_until").is_empty() && value("adhan_last").is_empty());
        assert_eq!(
            value("resume"),
            ["{}"],
            "belongs to the music in the backup"
        );
    }

    #[test]
    fn unusable_files_are_rejected_and_change_nothing() {
        let g = device("jazz", 10.0);
        let good = g.backup();
        let before = g.state();
        let mut corrupted = good.clone();
        corrupted[4096..12288].fill(0xA5);
        let newer = format!("PRAGMA user_version={}", db::schema_version() + 1);
        let no_table = format!("DROP TABLE {INFO_TABLE}");
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("empty", vec![], "not a PiDash"),
            (
                "ZIP",
                b"PK\x03\x04../../etc/passwd".to_vec(),
                "not a PiDash",
            ),
            ("foreign DB", tampered(&good, &no_table), "not a PiDash"),
            ("truncated", good[..good.len() / 2].to_vec(), "damaged"),
            ("corrupted", corrupted, "damaged"),
            ("newer schema", tampered(&good, &newer), "newer PiDash"),
            (
                "newer format",
                tampered(
                    &good,
                    "UPDATE pidash_backup SET value='2' WHERE key='format'",
                ),
                "newer PiDash",
            ),
            (
                "invalid settings",
                tampered(
                    &good,
                    "UPDATE pidash_backup SET value='latitude = 999.0' WHERE key='settings'",
                ),
                "settings",
            ),
            (
                "no settings",
                tampered(&good, "DELETE FROM pidash_backup WHERE key='settings'"),
                "settings",
            ),
            (
                "Trigger",
                tampered(
                    &good,
                    "CREATE TRIGGER t AFTER INSERT ON kv BEGIN DELETE FROM kv; END",
                ),
                "unexpected",
            ),
            (
                "View",
                tampered(
                    &good,
                    "DROP TABLE events; CREATE VIEW events AS SELECT 1 AS id",
                ),
                "unexpected",
            ),
        ];
        for (name, bytes, want) in cases {
            let msg = rejection(&bytes, &g.places);
            assert!(msg.contains(want), "{name}: {msg}");
            g.restart();
            assert_eq!(g.state(), before, "{name}");
            assert!(!g.places.work.join("staged").exists(), "{name}: leftovers");
        }
    }

    /// Single unusable rows are dropped, the rest of the backup counts.
    #[test]
    fn dangerous_rows_are_defused() {
        let g = device("jazz", 10.0);
        let evil = tampered(
            &g.backup(),
            "INSERT INTO playlists(id,name,url,created_at) VALUES('../etc','x','',1); \
             INSERT INTO playlists(id,name,url,created_at) VALUES('evil','x','--exec=rm',1); \
             INSERT INTO playlists(id,name,url,created_at) VALUES('blob',x'ff','',1); \
             INSERT INTO tracks(playlist_id,yt_id,file,added_at) VALUES('jazz','t2','../../x',1); \
             INSERT INTO tracks(playlist_id,yt_id,file,added_at) VALUES('gone','t3','',1); \
             INSERT INTO livetv_channels(id,url,title,created_at) VALUES('tv','file:///etc/passwd','x',1); \
             INSERT INTO kv VALUES('displays','[{\"host\":\"; rm\"}]'); \
             UPDATE pidash_backup SET value=value||'file:///etc/shadow' || char(10) WHERE key='calendars';",
        );
        let c = check(&evil, &g.places).unwrap();
        assert_eq!(c.summary.skipped, 8);
        c.commit(&g.db, &g.places).unwrap();
        g.restart();
        let c = Connection::open(&g.places.db).unwrap();
        assert_eq!(
            list(&c, "SELECT id||'|'||url FROM playlists ORDER BY id"),
            ["evil|", "jazz|"]
        );
        assert_eq!(
            list(&c, "SELECT yt_id||'|'||file FROM tracks ORDER BY yt_id"),
            ["abc|abc.mp3", "t2|"]
        );
        assert!(list(&c, "SELECT id FROM livetv_channels").is_empty());
        assert!(list(&c, "SELECT value FROM kv WHERE key='displays'").is_empty());
        assert_eq!(g.state().2, CALENDARS);
    }

    #[test]
    fn older_backup_without_new_columns_can_be_restored() {
        let g = device("jazz", 10.0);
        let old = tampered(
            &g.backup(),
            "DROP TABLE livetv_channels; ALTER TABLE tracks DROP COLUMN favorite; \
             PRAGMA user_version=6;",
        );
        check(&old, &g.places)
            .unwrap()
            .commit(&g.db, &g.places)
            .unwrap();
        g.restart();
        let c = Connection::open(&g.places.db).unwrap();
        assert_eq!(
            list(&c, "SELECT yt_id||favorite FROM tracks"),
            ["abc0"],
            "default value"
        );
        assert!(list(&c, "SELECT id FROM livetv_channels").is_empty());
    }

    /// Power failure at any point of the swap: the next start completes it.
    #[test]
    fn interrupted_swap_is_completed_at_the_next_start() {
        let a = device("jazz", 10.0);
        let file = a.backup();
        type Interrupt = fn(&Places);
        let points: [(&str, Interrupt); 3] = [
            ("after the settings", |p| {
                std::fs::copy(p.ready().join(STAGED_CONFIG), &p.config).unwrap();
            }),
            ("DB only half copied", |p| {
                std::fs::write(files::sibling(&p.db, ".restore"), "half").unwrap();
            }),
            ("everything swapped, not cleaned up", |p| {
                apply(&p.ready(), p).unwrap();
            }),
        ];
        for (name, interrupt) in points {
            let b = device("rock", 20.0);
            check(&file, &b.places)
                .unwrap()
                .commit(&b.db, &b.places)
                .unwrap();
            interrupt(&b.places);
            b.restart();
            assert_eq!(b.state(), a.state(), "{name}");
        }
        // Interrupted before the release: nothing happens.
        let b = device("rock", 20.0);
        let before = b.state();
        check(&file, &b.places).unwrap();
        b.restart();
        assert_eq!(b.state(), before);
        assert_eq!(last_outcome(&b.places), None);
    }

    #[test]
    fn failed_swap_keeps_the_old_state_and_reports_it() {
        let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
        let before = b.state();
        check(&a.backup(), &b.places)
            .unwrap()
            .commit(&b.db, &b.places)
            .unwrap();
        std::fs::write(b.places.ready().join(STAGED_DB), "broken").unwrap();
        b.restart();
        assert_eq!(b.state(), before);
        assert!(!last_outcome(&b.places).unwrap().ok);
        assert!(!b.places.ready().exists(), "no endless retries");
    }

    fn restore(from: &Device, to: &Device) {
        let checked = check(&from.backup(), &to.places).unwrap();
        checked.commit(&to.db, &to.places).unwrap();
        to.restart();
    }

    /// "No calendars" is restored like any other state.
    #[test]
    fn backup_without_calendars_removes_those_of_the_device() {
        for text in [None, Some(" \n")] {
            let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
            std::fs::remove_file(&a.places.calendars).unwrap();
            if let Some(text) = text {
                std::fs::write(&a.places.calendars, text).unwrap();
            }
            restore(&a, &b);
            assert!(last_outcome(&b.places).unwrap().ok);
            assert!(!b.places.calendars.exists(), "{text:?}");
        }
        // One from before that was recorded does not know, so the device keeps its own.
        let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
        let sql = format!("DELETE FROM {INFO_TABLE} WHERE key='calendars'");
        let old = check(&tampered(&a.backup(), &sql), &b.places).unwrap();
        old.commit(&b.db, &b.places).unwrap();
        b.restart();
        assert!(last_outcome(&b.places).unwrap().ok);
        assert_eq!(b.state().2, CALENDARS);
    }

    /// The database cannot be put in place: what was not there before is gone again.
    #[test]
    fn a_failed_swap_leaves_no_new_files() {
        let (a, b) = (device("jazz", 10.0), device("rock", 20.0));
        check(&a.backup(), &b.places)
            .unwrap()
            .commit(&b.db, &b.places)
            .unwrap();
        std::fs::remove_file(&b.places.calendars).unwrap();
        db::remove_db_files(&b.places.db).unwrap();
        std::fs::create_dir_all(b.places.db.join("in the way")).unwrap();
        b.restart();
        assert!(!last_outcome(&b.places).unwrap().ok);
        assert!(!b.places.calendars.exists());
    }
}
