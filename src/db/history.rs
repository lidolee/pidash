//! Play history and measured loudness per library file.

use rusqlite::params;

use super::{Db, DbResult};

/// Removes the reading of a file (it was deleted from the library).
pub fn try_loudness_delete(db: &Db, yt_id: &str) -> DbResult<()> {
    let conn = db.lock();
    conn.execute(
        "DELETE FROM library_loudness WHERE yt_id=?1",
        params![yt_id],
    )?;
    Ok(())
}

/// Maximum number of rows in the history (the oldest are dropped).
pub const HISTORY_KEEP: i64 = 500;

/// One entry of the play history.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub yt_id: String,
    pub source: String,
    pub played_at: i64,
}

/// Records a started track and keeps the history at [`HISTORY_KEEP`] (one commit).
/// [`super::tidy`] limits its age.
pub fn try_history_add(db: &Db, yt_id: &str, source: &str, played_at: i64) -> DbResult<()> {
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO play_history(yt_id,source,played_at) VALUES(?1,?2,?3)",
        params![yt_id, source, played_at],
    )?;
    tx.execute(
        "DELETE FROM play_history WHERE id <= (SELECT MAX(id) FROM play_history) - ?1",
        params![HISTORY_KEEP],
    )?;
    tx.commit()
}

/// Newest first.
pub fn try_history_recent(db: &Db, limit: i64) -> DbResult<Vec<HistoryEntry>> {
    let conn = db.lock();
    let mut stmt =
        conn.prepare("SELECT yt_id,source,played_at FROM play_history ORDER BY id DESC LIMIT ?1")?;
    let rows = stmt.query_map(params![limit], |r| {
        Ok(HistoryEntry {
            yt_id: r.get(0)?,
            source: r.get(1)?,
            played_at: r.get(2)?,
        })
    })?;
    rows.collect()
}

/// Stores the measured loudness of a library file.
pub fn try_loudness_set(db: &Db, yt_id: &str, lufs: f64, peak_db: f64, at: i64) -> DbResult<()> {
    let conn = db.lock();
    conn.execute(
        "INSERT INTO library_loudness(yt_id,lufs,peak_db,measured_at) VALUES(?1,?2,?3,?4) \
         ON CONFLICT(yt_id) DO UPDATE SET lufs=excluded.lufs, peak_db=excluded.peak_db, \
         measured_at=excluded.measured_at",
        params![yt_id, lufs, peak_db, at],
    )?;
    Ok(())
}

/// All readings: yt_id -> (LUFS, peak dBFS).
pub fn try_loudness_all(db: &Db) -> DbResult<std::collections::HashMap<String, (f64, f64)>> {
    let conn = db.lock();
    let mut stmt = conn.prepare("SELECT yt_id,lufs,peak_db FROM library_loudness")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?))))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::mem;

    #[test]
    fn history_keeps_only_the_newest() {
        let db = mem();
        for i in 0..(HISTORY_KEEP + 5) {
            try_history_add(&db, &format!("y{i}"), "p", i).unwrap();
        }
        let all = try_history_recent(&db, 10_000).unwrap();
        assert_eq!(all.len() as i64, HISTORY_KEEP);
        assert_eq!(all[0].yt_id, format!("y{}", HISTORY_KEEP + 4));
    }

    /// Adding and trimming are one transaction (one commit per track).
    #[test]
    fn history_entry_and_trimming_are_atomic() {
        let db = mem();
        for i in 0..HISTORY_KEEP {
            try_history_add(&db, "y", "p", i).unwrap();
        }
        let trigger = "CREATE TRIGGER reject_delete BEFORE DELETE ON play_history \
                       BEGIN SELECT RAISE(ABORT,'reject_delete'); END;";
        db.lock().execute_batch(trigger).unwrap();
        assert!(try_history_add(&db, "z", "p", 1).is_err());
        assert_eq!(try_history_recent(&db, 1).unwrap()[0].yt_id, "y");
    }

    #[test]
    fn loudness_is_stored_and_overwritten() {
        let db = mem();
        try_loudness_set(&db, "a", -10.0, -1.0, 1).unwrap();
        try_loudness_set(&db, "a", -12.0, -2.0, 2).unwrap();
        assert_eq!(
            try_loudness_all(&db).unwrap().get("a"),
            Some(&(-12.0, -2.0))
        );
    }
}
