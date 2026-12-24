//! Regular cleanup of the broker database, whether or not anything new is being written:
//! age of the histories, free space, size of the WAL.

use std::time::Duration;

use rusqlite::{params, Connection};

use super::events::{prune_count, MAX_EVENTS};
use super::{now, Db, DbResult};

/// How long events and the play history are kept.
const MAX_AGE_SECS: i64 = 90 * 86_400;
/// By then the clock is usually right after a start.
const FIRST_DELAY: Duration = Duration::from_secs(120);
const INTERVAL: Duration = Duration::from_secs(6 * 3600);

/// Rewriting the file only pays off from this many free pages (1 MB) ...
const FREE_PAGES: i64 = 256;
/// ... and only if they make up at least a quarter of the file.
const FREE_SHARE: i64 = 4;

/// Deletes what is too old or too much; returns the number of deleted rows.
fn prune(conn: &mut Connection, now: i64) -> DbResult<usize> {
    let oldest = now - MAX_AGE_SECS;
    let tx = conn.transaction()?;
    let n = tx.execute("DELETE FROM events WHERE ts < ?1", params![oldest])?
        + tx.execute(
            "DELETE FROM play_history WHERE played_at < ?1",
            params![oldest],
        )?
        + prune_count(&tx, MAX_EVENTS)?;
    tx.commit()?;
    Ok(n)
}

/// Gives back free space if it is worth it. `VACUUM` is a transaction: after a power loss
/// or on a full disk, the old file remains.
fn shrink(conn: &Connection) -> DbResult<bool> {
    let get = |p: &str| conn.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0));
    let (free, all) = (get("freelist_count")?, get("page_count")?);
    if free < FREE_PAGES || free * FREE_SHARE < all {
        return Ok(false);
    }
    conn.execute_batch("VACUUM")?;
    Ok(true)
}

/// One run. `clock_ok`: without a reliable clock nothing is deleted by age; a date in the
/// future after power-on would otherwise cost the whole history.
fn tidy(db: &Db, now: i64, clock_ok: bool) -> DbResult<()> {
    let mut conn = db.lock();
    if clock_ok {
        let deleted = prune(&mut conn, now)?;
        if deleted > 0 {
            tracing::info!(deleted, "deleted old history entries");
        }
    }
    if shrink(&conn)? {
        tracing::info!("database shrunk");
    }
    // Move the WAL into the database and empty it. If someone is reading, next time will do.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
}

/// Endless task: shortly after startup, then every [`INTERVAL`]. `clock_ok`: see [`tidy`].
pub async fn run_tidy(db: Db, clock_ok: fn() -> bool) {
    tokio::time::sleep(FIRST_DELAY).await;
    loop {
        let db = db.clone();
        let res = tokio::task::spawn_blocking(move || tidy(&db, now(), clock_ok())).await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "database cleanup failed"),
            Err(e) => tracing::error!(error = %e, "database cleanup aborted"),
        }
        tokio::time::sleep(INTERVAL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{try_history_add, try_history_recent, try_list_events};

    const NOW: i64 = 1_797_768_000;
    const DAY: i64 = 86_400;

    fn event(db: &Db, ts: i64) {
        let sql = "INSERT INTO events(ts,actor,category,action,detail,source) \
                   VALUES(?1,'manual','light','on',?2,'intern')";
        let detail = "x".repeat(400);
        db.lock().execute(sql, params![ts, detail]).unwrap();
    }

    /// Without new entries: only the cleanup run decides.
    #[test]
    fn older_than_90_days_goes_if_the_clock_is_right() {
        let db = crate::db::open_in_memory();
        for days in [200, 91, 89, 0] {
            event(&db, NOW - days * DAY);
            try_history_add(&db, &format!("t{days}"), "jazz", NOW - days * DAY).unwrap();
        }
        let count = || {
            let events = try_list_events(&db, 10, None, None).unwrap().len();
            (events, try_history_recent(&db, 10).unwrap().len())
        };
        tidy(&db, NOW + 1000 * DAY, false).unwrap();
        assert_eq!(count(), (4, 4), "unreliable clock deletes nothing");
        tidy(&db, NOW, true).unwrap();
        assert_eq!(count(), (2, 2));
        let before = db.lock().total_changes();
        tidy(&db, NOW, true).unwrap();
        assert_eq!(db.lock().total_changes(), before, "nothing to do");
    }

    #[test]
    fn free_space_and_wal_are_given_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broker.db");
        let (db, _) = crate::repair::open_for_start(&path, dir.path());
        let size = |suffix: &str| {
            std::fs::metadata(crate::files::sibling(&path, suffix))
                .unwrap()
                .len()
        };
        db.lock().execute_batch("BEGIN").unwrap();
        (0..8000).for_each(|i| event(&db, NOW - if i < 6000 { 100 } else { 1 } * DAY));
        db.lock().execute_batch("COMMIT").unwrap();
        assert!(size("-wal") > 2 << 20);
        tidy(&db, NOW - 50 * DAY, true).unwrap();
        let full = size("");
        assert_eq!(size("-wal"), 0);

        tidy(&db, NOW, true).unwrap();
        assert!(size("") * 2 < full, "{} of {full}", size(""));
        assert_eq!(size("-wal"), 0);
        let conn = db.lock();
        assert!(crate::db::quick_check(&conn).unwrap().is_empty());
        let left: i64 = conn
            .query_row("SELECT count(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 2000);
    }

    #[test]
    fn little_free_space_triggers_no_rewrite() {
        let db = crate::db::open_in_memory();
        (0..100).for_each(|_| event(&db, NOW));
        db.lock().execute("DELETE FROM events", []).unwrap();
        assert!(!shrink(&db.lock()).unwrap());
    }
}
