//! Key/value settings (table `kv`).

use rusqlite::{params, OptionalExtension};

use super::{Db, DbResult};

/// Value of a key; `Ok(None)` = not set.
pub fn try_kv_get(db: &Db, key: &str) -> DbResult<Option<String>> {
    let conn = db.lock();
    conn.query_row("SELECT value FROM kv WHERE key=?1", params![key], |r| {
        r.get(0)
    })
    .optional()
}

/// Like [`try_kv_get`]; an error is logged and yields `None`.
pub fn kv_get(db: &Db, key: &str) -> Option<String> {
    try_kv_get(db, key).unwrap_or_else(|e| {
        tracing::error!(error = %e, "DB kv_get");
        None
    })
}

/// Writes nothing if the value is already there.
const KV_UPSERT: &str = "INSERT INTO kv(key,value) VALUES(?1,?2) \
     ON CONFLICT(key) DO UPDATE SET value=excluded.value \
     WHERE value IS NOT excluded.value";

/// Sets a key (upsert).
pub fn try_kv_set(db: &Db, key: &str, value: &str) -> DbResult<()> {
    let conn = db.lock();
    conn.execute(KV_UPSERT, params![key, value])?;
    Ok(())
}

/// Like [`try_kv_set`]; an error is only logged.
pub fn kv_set(db: &Db, key: &str, value: &str) {
    if let Err(e) = try_kv_set(db, key, value) {
        tracing::error!(error = %e, "DB kv_set");
    }
}

/// Runs `write` so that what it commits is on the disk when this returns. The database runs with
/// `synchronous=NORMAL` ([`super::open`]), where a power cut may take the last writes back; for
/// this one commit the connection is `FULL`, which makes SQLite sync the WAL file at the commit
/// (and with it every write before). Costs one `fdatasync` per commit that changes something. The
/// level cannot be changed inside a transaction, so `write` begins and ends its own.
fn durably<T>(
    conn: &mut rusqlite::Connection,
    write: impl FnOnce(&mut rusqlite::Connection) -> DbResult<T>,
) -> DbResult<T> {
    conn.pragma_update(None, "synchronous", "FULL")?;
    let written = write(conn);
    let restored = conn.pragma_update(None, "synchronous", "NORMAL");
    written.and_then(|done| restored.map(|()| done))
}

/// Like [`try_kv_set`], and the value is on the disk when this returns ([`durably`]). Only for the
/// few values that say what plays after a power cut. A value that is already there writes and
/// syncs nothing.
pub fn try_kv_set_durable(db: &Db, key: &str, value: &str) -> DbResult<()> {
    try_kv_set_all_durable(db, &[(key, value)])
}

/// Sets all `pairs` or none of them, in one transaction with one sync ([`durably`]): several
/// values that belong together cost what one costs, and a write that fails leaves none behind.
pub fn try_kv_set_all_durable(db: &Db, pairs: &[(&str, &str)]) -> DbResult<()> {
    try_kv_set_all_durable_if(db, None, pairs).map(|_| ())
}

/// Like [`try_kv_set_all_durable`], but with `only_if`, a key and a value, only while that key
/// still holds that value. Looked up in the transaction that writes, so nobody can change it in
/// between. `false`: it holds something else, and nothing was written.
pub fn try_kv_set_all_durable_if(
    db: &Db,
    only_if: Option<(&str, &str)>,
    pairs: &[(&str, &str)],
) -> DbResult<bool> {
    durably(&mut db.lock(), |conn| {
        let tx = conn.transaction()?;
        if let Some((key, expected)) = only_if {
            let held: Option<String> = tx
                .query_row("SELECT value FROM kv WHERE key=?1", params![key], |r| {
                    r.get(0)
                })
                .optional()?;
            if held.as_deref() != Some(expected) {
                return Ok(false);
            }
        }
        for (key, value) in pairs {
            tx.execute(KV_UPSERT, params![key, value])?;
        }
        tx.commit()?;
        Ok(true)
    })
}

/// Like [`try_kv_set_durable`]; an error is only logged.
pub fn kv_set_durable(db: &Db, key: &str, value: &str) {
    if let Err(e) = try_kv_set_durable(db, key, value) {
        tracing::error!(error = %e, "DB kv_set_durable");
    }
}

/// On/off value: never set = on, "0" = off.
pub fn try_kv_flag(db: &Db, key: &str) -> DbResult<bool> {
    Ok(try_kv_get(db, key)?.is_none_or(|v| v != "0"))
}

pub fn try_kv_set_flag(db: &Db, key: &str, on: bool) -> DbResult<()> {
    try_kv_set(db, key, if on { "1" } else { "0" })
}

/// Source of the user's own music file.
pub const LOCAL_SOURCE: &str = "local";

/// Source of all songs marked as favorites, from all playlists.
pub const FAVORITES_SOURCE: &str = "favorites";

/// Key of the active music source: [`LOCAL_SOURCE`], [`FAVORITES_SOURCE`], a playlist, `radio:…` or
/// `livetv:…`.
pub const AMBIENT_SOURCE: &str = "ambient_source";

/// Active music source (default [`LOCAL_SOURCE`]).
pub fn ambient_source(db: &Db) -> DbResult<String> {
    Ok(try_kv_get(db, AMBIENT_SOURCE)?.unwrap_or_else(|| LOCAL_SOURCE.into()))
}

/// Reads, modifies and writes a key atomically: the read, `f` and all writes run under one
/// lock in one transaction, so concurrent callers cannot overwrite each other's change (lost
/// update). `f` gets the old value and returns the `(key, value)` pairs to write (e.g. the
/// new value plus a backup copy).
pub fn try_kv_update<F>(db: &Db, key: &str, f: F) -> DbResult<()>
where
    F: FnOnce(Option<String>) -> Vec<(String, String)>,
{
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    let old: Option<String> = tx
        .query_row("SELECT value FROM kv WHERE key=?1", params![key], |r| {
            r.get(0)
        })
        .optional()?;
    for (k, v) in f(old) {
        tx.execute(KV_UPSERT, params![k, v])?;
    }
    tx.commit()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::db::tests::mem;

    /// A guarded write stores all of it while the key holds what is expected, else nothing.
    #[test]
    fn a_guarded_write_is_all_or_nothing() {
        let db = mem();
        let get = |key| try_kv_get(&db, key).unwrap();
        let write = |only_if| {
            try_kv_set_all_durable_if(&db, only_if, &[("a", "new"), ("b", "too")]).unwrap()
        };
        assert!(!write(Some(("a", "old"))), "the key is not there at all");
        assert_eq!((get("a"), get("b")), (None, None));
        try_kv_set(&db, "a", "other").unwrap();
        assert!(!write(Some(("a", "old"))), "it holds something else");
        assert_eq!((get("a").as_deref(), get("b")), (Some("other"), None));
        try_kv_set(&db, "a", "old").unwrap();
        assert!(write(Some(("a", "old"))));
        assert_eq!(
            (get("a").as_deref(), get("b").as_deref()),
            (Some("new"), Some("too"))
        );
        try_kv_set(&db, "a", "anything").unwrap();
        assert!(write(None), "without a guard it always writes");
        assert_eq!(get("a").as_deref(), Some("new"));
    }

    /// A database in a file, as on the device (WAL, `synchronous=NORMAL`).
    pub(crate) fn on_disk() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broker.db");
        drop(crate::db::open::open_fresh(&path).unwrap());
        let conn = crate::db::open::open_checked(&path).unwrap();
        (dir, std::sync::Arc::new(parking_lot::Mutex::new(conn)))
    }

    fn synchronous(db: &Db) -> i64 {
        let conn = db.lock();
        conn.query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap()
    }

    const NORMAL: i64 = 1;
    const FULL: i64 = 2;

    /// From now on every write to `kv` notes the level of `synchronous` it runs under: a trigger
    /// asks while the write is under way. The level cannot change before the commit of that write,
    /// so it is the one SQLite commits it with.
    pub(crate) fn watch_writes(db: &Db) {
        let note = "BEGIN INSERT INTO seen SELECT synchronous FROM pragma_synchronous; END";
        let sql = format!(
            "CREATE TEMP TABLE seen(level INTEGER);
             CREATE TEMP TRIGGER seen_new AFTER INSERT ON main.kv {note};
             CREATE TEMP TRIGGER seen_changed AFTER UPDATE ON main.kv {note};"
        );
        db.lock().execute_batch(&sql).unwrap();
    }

    /// The levels noted since the last look ([`watch_writes`]), one per row written.
    pub(crate) fn levels(db: &Db) -> Vec<i64> {
        let conn = db.lock();
        let mut rows = conn
            .prepare("SELECT level FROM seen ORDER BY rowid")
            .unwrap();
        let seen = rows.query_map([], |r| r.get(0)).unwrap();
        let seen = seen.collect::<Result<_, _>>().unwrap();
        conn.execute("DELETE FROM seen", []).unwrap();
        seen
    }

    /// Number of transactions in the WAL file next to the database in `dir`: a frame that ends
    /// one carries the size of the database in bytes 4..8 of its header (SQLite file format,
    /// "WAL File Format"). With `FULL` each of them is one sync.
    pub(crate) fn commits(dir: &tempfile::TempDir) -> usize {
        let wal = std::fs::read(dir.path().join("broker.db-wal")).unwrap_or_default();
        let Some(page) = wal.get(8..12) else { return 0 };
        let page = u32::from_be_bytes(page.try_into().unwrap()) as usize;
        let frames = wal[32..].chunks_exact(24 + page);
        frames.filter(|f| f[4..8] != [0; 4]).count()
    }

    #[test]
    fn a_durable_write_is_committed_under_full_and_a_plain_one_is_not() {
        let (dir, db) = on_disk();
        watch_writes(&db);
        try_kv_set_durable(&db, "ambient_source", "jazz").unwrap();
        try_kv_set_durable(&db, "ambient_source", "blues").unwrap();
        assert_eq!(levels(&db), [FULL, FULL], "inserted, then changed");
        let before = commits(&dir);
        try_kv_set_durable(&db, "ambient_source", "blues").unwrap();
        assert_eq!(levels(&db), [] as [i64; 0], "already there: nothing");
        assert_eq!(commits(&dir), before, "and nothing to sync");
        try_kv_set(&db, "ambient_source", "soul").unwrap();
        kv_set(&db, "other", "1");
        assert_eq!(levels(&db), [NORMAL, NORMAL]);
    }

    #[test]
    fn several_durable_values_are_one_transaction_or_none() {
        let (dir, db) = on_disk();
        watch_writes(&db);
        kv_set(&db, "a", "old");
        let before = commits(&dir);
        try_kv_set_all_durable(&db, &[("a", "1"), ("b", "2"), ("c", "3")]).unwrap();
        assert_eq!(levels(&db)[1..], [FULL, FULL, FULL]);
        assert_eq!(commits(&dir), before + 1, "one commit, so one sync");
        // One of them cannot be written: none is.
        let refuse = "CREATE TEMP TRIGGER no_c BEFORE UPDATE ON main.kv WHEN NEW.key = 'c'
                      BEGIN SELECT RAISE(ABORT, 'refused'); END";
        db.lock().execute_batch(refuse).unwrap();
        assert!(try_kv_set_all_durable(&db, &[("a", "x"), ("c", "x")]).is_err());
        let now = |key| kv_get(&db, key);
        assert_eq!(
            (now("a").as_deref(), now("c").as_deref()),
            (Some("1"), Some("3"))
        );
        assert_eq!(commits(&dir), before + 1);
        assert_eq!(synchronous(&db), NORMAL);
    }

    #[test]
    fn a_durable_write_leaves_the_connection_as_it_was() {
        let (_dir, db) = on_disk();
        assert_eq!(synchronous(&db), NORMAL);
        for n in 0..20 {
            try_kv_set_durable(&db, "ambient_source", &format!("list-{n}")).unwrap();
            assert_eq!(synchronous(&db), NORMAL);
        }
        assert_eq!(kv_get(&db, "ambient_source").as_deref(), Some("list-19"));
        // Also after a write that fails (the table is gone).
        db.lock().execute("DROP TABLE kv", []).unwrap();
        assert!(try_kv_set_durable(&db, "ambient_source", "x").is_err());
        kv_set_durable(&db, "ambient_source", "x");
        assert_eq!(synchronous(&db), NORMAL);
    }

    #[test]
    fn kv_update_reads_and_writes_atomically() {
        let db = mem();
        try_kv_update(&db, "k", |old| {
            assert_eq!(old, None);
            vec![("k".into(), "1".into())]
        })
        .unwrap();
        try_kv_update(&db, "k", |old| {
            let n: i64 = old.unwrap().parse().unwrap();
            vec![
                ("k".into(), (n + 1).to_string()),
                ("k.bak".into(), "x".into()),
            ]
        })
        .unwrap();
        assert_eq!(try_kv_get(&db, "k").unwrap().as_deref(), Some("2"));
        assert_eq!(try_kv_get(&db, "k.bak").unwrap().as_deref(), Some("x"));
        // In parallel: no lost increments.
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let db = db.clone();
                std::thread::spawn(move || {
                    for _ in 0..25 {
                        try_kv_update(&db, "k", |old| {
                            let n: i64 = old.unwrap().parse().unwrap();
                            vec![("k".into(), (n + 1).to_string())]
                        })
                        .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(try_kv_get(&db, "k").unwrap().as_deref(), Some("202"));
    }

    #[test]
    fn equal_value_is_not_written() {
        let db = mem();
        let changes = || db.lock().total_changes();
        kv_set(&db, "x", "1");
        let before = changes();
        kv_set(&db, "x", "1");
        try_kv_update(&db, "x", |old| vec![("x".into(), old.unwrap())]).unwrap();
        assert_eq!(changes(), before);
        kv_set(&db, "x", "2");
        assert_eq!(changes(), before + 1);
    }

    #[test]
    fn kv_roundtrip_and_upsert() {
        let db = mem();
        assert_eq!(kv_get(&db, "x"), None);
        kv_set(&db, "x", "1");
        assert_eq!(kv_get(&db, "x").as_deref(), Some("1"));
        kv_set(&db, "x", "2");
        assert_eq!(kv_get(&db, "x").as_deref(), Some("2"));
    }
}
