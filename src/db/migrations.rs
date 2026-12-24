//! Schema migrations driven by `PRAGMA user_version`.

use rusqlite::Connection;

use super::DbResult;

/// One schema version: its statements run one by one in a single transaction together with
/// setting `user_version`.
struct Migration {
    version: i64,
    statements: &'static [&'static str],
}

/// All versions in ascending order. Rule: **additive only** (new tables, columns, indexes), so
/// that an older binary can still read and write a newer DB after a rollback. The CREATEs use
/// `IF NOT EXISTS` so that a DB left half-created by the earlier non-transactional migration
/// continues cleanly.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        statements: &[
            "CREATE TABLE IF NOT EXISTS playlists(
                id          TEXT PRIMARY KEY,
                name        TEXT NOT NULL,
                url         TEXT NOT NULL,
                created_at  INTEGER NOT NULL,
                last_sync   INTEGER,
                status      TEXT NOT NULL DEFAULT 'new',   -- new|syncing|ready|error
                message     TEXT,
                track_count INTEGER NOT NULL DEFAULT 0,
                bytes       INTEGER NOT NULL DEFAULT 0
            )",
            "CREATE TABLE IF NOT EXISTS tracks(
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                yt_id       TEXT NOT NULL,
                title       TEXT,
                file        TEXT NOT NULL,
                bytes       INTEGER NOT NULL DEFAULT 0,
                duration    INTEGER,
                added_at    INTEGER NOT NULL,
                UNIQUE(playlist_id, yt_id)
            )",
            "CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        ],
    },
    // Event log (audit): purely factual actions with a timestamp. Deliberately generic
    // (actor/category/action/detail/result/source) so that every source, PiDash itself or an
    // external reporter via the ingest, uses the same schema.
    Migration {
        version: 2,
        statements: &[
            "CREATE TABLE IF NOT EXISTS events(
                id       INTEGER PRIMARY KEY AUTOINCREMENT,
                ts       INTEGER NOT NULL,     -- epoch seconds (UTC)
                actor    TEXT NOT NULL,        -- manual|automatic|routine|voice|external|system
                category TEXT NOT NULL,        -- light|desk|sensor|audio|ambient|settings|presence|voice|system
                action   TEXT NOT NULL,        -- short identifier (on|off|blink|test_trigger …)
                detail   TEXT,                 -- free text (group, target, percent …); may be NULL
                result   TEXT,                 -- ok|fehler|state; NULL = n/a
                source   TEXT NOT NULL         -- origin: intern|snapserver|ingest
            )",
            "CREATE INDEX IF NOT EXISTS idx_events_ts ON events(ts)",
        ],
    },
    // Track order (drag and drop) and time of last playback. ALTER ADD COLUMN leaves
    // existing rows at NULL (order falls back to `id`; last_played NULL = never played).
    Migration {
        version: 3,
        statements: &[
            "ALTER TABLE tracks ADD COLUMN position INTEGER",
            "ALTER TABLE tracks ADD COLUMN last_played INTEGER",
        ],
    },
    // Playlist order (drag and drop in the overview). NULL falls back to created_at.
    Migration {
        version: 4,
        statements: &["ALTER TABLE playlists ADD COLUMN position INTEGER"],
    },
    // Shuffle/repeat per playlist. NULL = never set, default on.
    Migration {
        version: 5,
        statements: &[
            "ALTER TABLE playlists ADD COLUMN shuffle INTEGER",
            "ALTER TABLE playlists ADD COLUMN loop_on INTEGER",
        ],
    },
    // History filters: `WHERE category=? ORDER BY id DESC LIMIT n`, likewise actor. Without
    // these indexes SQLite scans the whole table (up to 20k rows).
    Migration {
        version: 6,
        statements: &[
            "CREATE INDEX IF NOT EXISTS idx_events_category_id ON events(category, id)",
            "CREATE INDEX IF NOT EXISTS idx_events_actor_id ON events(actor, id)",
        ],
    },
    // Track favorites: a mere mark with no effect on playback. NOT NULL DEFAULT 0 is
    // additive: older binaries insert with an explicit column list and get "no favorite".
    Migration {
        version: 7,
        statements: &["ALTER TABLE tracks ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0"],
    },
    // Download queue and library: error reason and attempt counter per track (failed
    // downloads stay visible), index for "who still uses this yt_id" (reference counting of
    // the shared library) and for the queue query.
    Migration {
        version: 8,
        statements: &[
            "ALTER TABLE tracks ADD COLUMN dl_error TEXT",
            "ALTER TABLE tracks ADD COLUMN dl_attempts INTEGER NOT NULL DEFAULT 0",
            "CREATE INDEX IF NOT EXISTS idx_tracks_yt ON tracks(yt_id)",
        ],
    },
    // "Recently played" and the measured loudness per library file (volume leveling without
    // re-encoding).
    Migration {
        version: 9,
        statements: &[
            "CREATE TABLE IF NOT EXISTS play_history(
                id        INTEGER PRIMARY KEY AUTOINCREMENT,
                yt_id     TEXT NOT NULL,
                source    TEXT NOT NULL,
                played_at INTEGER NOT NULL      -- epoch seconds (UTC)
            )",
            "CREATE TABLE IF NOT EXISTS library_loudness(
                yt_id       TEXT PRIMARY KEY,
                lufs        REAL NOT NULL,      -- integrated loudness (EBU R128)
                peak_db     REAL NOT NULL,      -- peak level dBFS
                measured_at INTEGER NOT NULL
            )",
        ],
    },
    // Live TV: stored YouTube sources (live or regular video) that the dashboard shows as
    // video instead of the prayer times. id = the YouTube video id (validated like `YtId`).
    Migration {
        version: 10,
        statements: &["CREATE TABLE IF NOT EXISTS livetv_channels(
                id         TEXT PRIMARY KEY,   -- YouTube video id
                url        TEXT NOT NULL,      -- canonical watch URL
                title      TEXT NOT NULL,      -- fetched with yt-dlp
                is_live    INTEGER NOT NULL DEFAULT 0,
                position   INTEGER,
                created_at INTEGER NOT NULL
            )"],
    },
];

/// "duplicate column name": the column already exists (e.g. because an earlier version added
/// it without raising the schema version). The only tolerated migration error.
fn is_duplicate_column(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(_, Some(msg)) if msg.contains("duplicate column name"))
}

/// Applies one version atomically: any other error rolls back (the transaction does so on
/// drop) and aborts; `user_version` stays unchanged.
fn apply_migration(conn: &Connection, m: &Migration) -> DbResult<()> {
    let tx = conn.unchecked_transaction()?;
    for sql in m.statements {
        match tx.execute(sql, []) {
            Ok(_) => {}
            Err(e) if is_duplicate_column(&e) => {
                tracing::debug!(
                    version = m.version,
                    "migration: column already exists, skipped"
                );
            }
            Err(e) => {
                tracing::error!(version = m.version, error = %e, "migration failed");
                return Err(e);
            }
        }
    }
    tx.pragma_update(None, "user_version", m.version)?;
    tx.commit()?;
    tracing::info!(version = m.version, "database migration applied");
    Ok(())
}

/// Schema version of this program.
pub fn schema_version() -> i64 {
    MIGRATIONS.last().map_or(0, |m| m.version)
}

/// Brings the schema up to date. An error while reading the version is propagated; treating it
/// as v0 would recreate the tables of an existing DB. A DB with a higher version (newer
/// binary) is left untouched.
pub(super) fn migrate(conn: &Connection) -> DbResult<()> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for m in MIGRATIONS.iter().filter(|m| m.version > v) {
        apply_migration(conn, m)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use parking_lot::Mutex;

    use crate::db::tests::user_version;
    use crate::db::{try_get_playlist, try_kv_get, try_list_events, try_tracks_for, Db};

    #[test]
    fn migrate_sets_user_version() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 10);
    }

    #[test]
    fn migration_v10_adds_the_livetv_table_to_an_existing_db() {
        let conn = legacy_conn(5);
        migrate(&conn).unwrap();
        assert_eq!(user_version(&conn), 10);
        let cols = columns(&conn, "livetv_channels");
        for c in ["id", "url", "title", "is_live", "position", "created_at"] {
            assert!(cols.contains(&c.to_string()), "livetv_channels.{c}");
        }
    }

    #[test]
    fn events_table_in_migration_v2() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 10);
    }

    /// Historical schemas, verbatim as old releases created them (deliberately not derived
    /// from `MIGRATIONS`, otherwise the test would check itself).
    const LEGACY: &[&str] = &[
        // v1
        "CREATE TABLE playlists(id TEXT PRIMARY KEY, name TEXT NOT NULL, url TEXT NOT NULL,
            created_at INTEGER NOT NULL, last_sync INTEGER, status TEXT NOT NULL DEFAULT 'new',
            message TEXT, track_count INTEGER NOT NULL DEFAULT 0, bytes INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE tracks(id INTEGER PRIMARY KEY AUTOINCREMENT,
            playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
            yt_id TEXT NOT NULL, title TEXT, file TEXT NOT NULL, bytes INTEGER NOT NULL DEFAULT 0,
            duration INTEGER, added_at INTEGER NOT NULL, UNIQUE(playlist_id, yt_id));
         CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        // v2
        "CREATE TABLE events(id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL,
            actor TEXT NOT NULL, category TEXT NOT NULL, action TEXT NOT NULL, detail TEXT,
            result TEXT, source TEXT NOT NULL);
         CREATE INDEX idx_events_ts ON events(ts);",
        // v3
        "ALTER TABLE tracks ADD COLUMN position INTEGER;
         ALTER TABLE tracks ADD COLUMN last_played INTEGER;",
        // v4
        "ALTER TABLE playlists ADD COLUMN position INTEGER;",
        // v5
        "ALTER TABLE playlists ADD COLUMN shuffle INTEGER;
         ALTER TABLE playlists ADD COLUMN loop_on INTEGER;",
    ];

    /// DB in the state of release schema `version` (1..=5) with sample data.
    fn legacy_conn(version: usize) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        for sql in &LEGACY[..version] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", version as i64)
            .unwrap();
        conn.execute(
            "INSERT INTO playlists(id,name,url,created_at) VALUES('p','Old','u',1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tracks(playlist_id,yt_id,file,added_at) VALUES('p','t1','t1.mp3',1)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO kv VALUES('k','v')", []).unwrap();
        if version >= 2 {
            conn.execute(
                "INSERT INTO events(ts,actor,category,action,source) \
                 VALUES(5,'manual','light','on','intern')",
                [],
            )
            .unwrap();
        }
        conn
    }

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn upgrade_from_every_old_version_keeps_data() {
        for from in 1..=5usize {
            let conn = legacy_conn(from);
            migrate(&conn).unwrap();
            assert_eq!(user_version(&conn), 10, "from v{from}");
            for (table, col) in [
                ("tracks", "position"),
                ("tracks", "last_played"),
                ("playlists", "position"),
                ("playlists", "shuffle"),
                ("playlists", "loop_on"),
                ("tracks", "favorite"),
            ] {
                assert!(
                    columns(&conn, table).contains(&col.to_string()),
                    "v{from}: {table}.{col}"
                );
            }
            let idx: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='index' \
                     AND name IN ('idx_events_category_id','idx_events_actor_id','idx_events_ts')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(idx, 3, "v{from}: indexes");
            // Idempotent: a second run changes nothing and does not fail.
            migrate(&conn).unwrap();
            assert_eq!(user_version(&conn), 10);

            // Existing data is readable through the API (defaults for new columns).
            let db: Db = Arc::new(Mutex::new(conn));
            let p = try_get_playlist(&db, "p").unwrap().unwrap();
            assert_eq!(p.name, "Old");
            assert!(p.shuffle && p.loop_on, "v{from}: NULL -> default on");
            assert_eq!(p.track_count, 1);
            assert_eq!(try_tracks_for(&db, "p").unwrap().len(), 1);
            assert_eq!(try_kv_get(&db, "k").unwrap().as_deref(), Some("v"));
            if from >= 2 {
                assert_eq!(try_list_events(&db, 10, None, None).unwrap().len(), 1);
            }
        }
    }

    #[test]
    fn migration_tolerates_an_existing_column() {
        // Columns already there (v5 schema), but user_version is still 3.
        let conn = legacy_conn(5);
        conn.pragma_update(None, "user_version", 3).unwrap();
        migrate(&conn).unwrap();
        assert_eq!(user_version(&conn), 10);
    }

    #[test]
    fn migration_aborts_on_other_errors_and_rolls_back() {
        let conn = Connection::open_in_memory().unwrap();
        let bad = Migration {
            version: 99,
            statements: &["CREATE TABLE t1(x)", "THIS IS NOT SQL"],
        };
        assert!(apply_migration(&conn, &bad).is_err());
        assert_eq!(user_version(&conn), 0, "version unchanged");
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='t1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(exists, 0, "first statement was rolled back");
    }

    #[test]
    fn migration_leaves_a_newer_db_untouched() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        migrate(&conn).unwrap();
        assert_eq!(user_version(&conn), 99);
        assert!(columns(&conn, "playlists").is_empty());
    }
}
