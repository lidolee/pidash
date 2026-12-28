//! Broker data store (SQLite via rusqlite `bundled`).
//!
//! Holds the state that grows: YouTube playlists as ambient sources, their locally cached
//! tracks, and small key/value settings (active ambient source, shuffle). The stable
//! appliance configuration (prayer times, location, basic audio values) stays in TOML on
//! purpose, see `config.rs`.
//!
//! Access goes through a shared `Arc<Mutex<Connection>>`: traffic is low (dashboard,
//! downloader, engine).
//!
//! **One way to access it:** free functions with [`Db`] as the first argument. They return
//! [`DbResult`]; several steps run under one lock in one transaction, and an error rolls
//! everything back. Only [`kv_get`] and [`kv_set`] log errors and carry on, for places
//! where a setting may be missing.
//!
//! **IDs are newtypes:** [`PlaylistId`] and [`YtId`] are the only types used to build paths
//! in the media cache. They only allow characters that are harmless in a file system (no
//! `/`, no `.`), so `..`, absolute paths and Unicode tricks already fail at parsing.
//! File names from the table (`tracks.file`) are the second way to a path; they only get there
//! through `library::file_path` or `library::safe_file_name`.

mod events;
mod history;
mod ids;
mod kv;
mod livetv;
mod migrations;
mod open;
mod playlists;
mod queue;
mod tidy;
mod tracks;

pub use events::*;
pub use history::*;
pub use ids::*;
pub use kv::*;
pub use livetv::*;
pub use migrations::schema_version;
pub use open::*;
pub use playlists::*;
pub use queue::*;
pub use tidy::run_tidy;
pub use tracks::*;

use std::sync::Arc;

use parking_lot::Mutex;

use rusqlite::Connection;

pub type Db = Arc<Mutex<Connection>>;

/// Result of the database functions. `AppError` has `From<rusqlite::Error>`, so `?` is
/// enough in handlers.
pub type DbResult<T> = rusqlite::Result<T>;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `true` if the error violates a primary key or UNIQUE constraint, i.e. "already exists"
/// and not a defect.
fn is_unique_violation(e: &rusqlite::Error) -> bool {
    use rusqlite::ffi::{SQLITE_CONSTRAINT_PRIMARYKEY, SQLITE_CONSTRAINT_UNIQUE};
    matches!(
        e,
        rusqlite::Error::SqliteFailure(f, _)
            if f.extended_code.get() == SQLITE_CONSTRAINT_PRIMARYKEY
                || f.extended_code.get() == SQLITE_CONSTRAINT_UNIQUE
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::migrations::migrate;
    use super::*;

    /// A database in a file, and what its writes cost: for whoever promises a sync.
    pub(crate) use super::kv::tests::{commits, levels, on_disk, watch_writes};

    /// Fresh in-memory database (migrated, foreign keys on) for tests.
    pub(super) fn mem() -> Db {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate(&conn).unwrap();
        Arc::new(Mutex::new(conn))
    }

    pub(super) fn user_version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    // ----------------- Error propagation -----------------

    /// Database without tables -> every query fails.
    fn broken() -> Db {
        let conn = Connection::open_in_memory().unwrap();
        Arc::new(Mutex::new(conn))
    }

    #[test]
    fn try_functions_propagate_db_errors() {
        let db = broken();
        assert!(try_list_playlists(&db).is_err());
        assert!(try_get_playlist(&db, "x").is_err());
        assert!(try_tracks_for(&db, "x").is_err());
        assert!(try_kv_get(&db, "x").is_err());
        assert!(try_list_events(&db, 5, None, None).is_err());
        assert!(try_insert_playlist(&db, "x", "n", "u").is_err());
        assert!(try_rename_playlist(&db, "x", "n").is_err());
        assert!(try_set_playlist_modes(&db, "x", Some(true), None).is_err());
        assert!(try_delete_playlist(&db, "x").is_err());
    }

    /// Syncing, sorting and saving without a change write nothing.
    #[test]
    fn unchanged_values_are_not_written() {
        let db = mem();
        insert_playlist(&db, "p", "P", "");
        let all = || {
            let order = ["a".to_string(), "b".to_string()];
            upsert_track(&db, "p", "a", None, "a.mp3", 1, Some(9));
            upsert_track(&db, "p", "b", Some("B"), "", 0, None);
            try_set_track_order(&db, "p", &order).unwrap();
            try_reorder_playlists(&db, &["p".to_string()]).unwrap();
            try_set_playlist_modes(&db, "p", Some(false), Some(true)).unwrap();
            try_refresh_stats(&db, "p", Some(5)).unwrap();
            try_set_status(&db, "p", "syncing", Some("downloading 1/2 …")).unwrap();
            let changes = db.lock().total_changes();
            changes
        };
        let first = all();
        assert_eq!(all(), first);
    }

    /// Database with a trigger that aborts updates on `table` matching `cond`.
    pub(super) fn with_failing_trigger(table: &str, cond: &str) -> Db {
        let db = mem();
        db.lock()
            .execute_batch(&format!(
                "CREATE TRIGGER reject_update BEFORE UPDATE ON {table} WHEN {cond} \
                 BEGIN SELECT RAISE(ABORT,'reject_update'); END;"
            ))
            .unwrap();
        db
    }
}
