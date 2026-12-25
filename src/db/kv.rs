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
mod tests {
    use super::*;
    use crate::db::tests::mem;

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
