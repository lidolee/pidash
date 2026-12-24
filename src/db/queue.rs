//! Download queue and reference counting of the library (a view of `tracks`).

use rusqlite::params;

use super::{now, Db, DbResult, MAX_DOWNLOAD_ATTEMPTS};

// ------------------------- Download queue ---------------------------

/// A pending download. The database is the persistent queue: `file=''` and no final error.
/// A yt_id appears only once, even if it is in several playlists (one file in the library).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingDownload {
    pub yt_id: String,
    pub title: Option<String>,
    pub duration: Option<i64>,
    pub attempts: i64,
}

/// Pending downloads in playback order (playlist position, then track position).
pub fn try_pending_downloads(db: &Db) -> DbResult<Vec<PendingDownload>> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT t.yt_id, t.title, t.duration, t.dl_attempts FROM tracks t \
         JOIN playlists p ON p.id = t.playlist_id \
         WHERE t.file = '' AND t.dl_error IS NULL \
         ORDER BY COALESCE(p.position, 1e18), p.created_at, COALESCE(t.position, 1e18), t.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(PendingDownload {
            yt_id: r.get(0)?,
            title: r.get(1)?,
            duration: r.get(2)?,
            attempts: r.get(3)?,
        })
    })?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let p = row?;
        if seen.insert(p.yt_id.clone()) {
            out.push(p);
        }
    }
    Ok(out)
}

/// Enters a finished file in all rows of this yt_id that have none yet, and returns the
/// affected playlists (to rebuild plans and statistics). Sets `last_played` to now and
/// resets errors and attempts.
pub fn try_set_downloaded(
    db: &Db,
    yt_id: &str,
    file: &str,
    bytes: i64,
    duration: Option<i64>,
) -> DbResult<Vec<String>> {
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    let playlists: Vec<String> = {
        let mut stmt =
            tx.prepare("SELECT DISTINCT playlist_id FROM tracks WHERE yt_id=?1 AND file=''")?;
        let rows = stmt.query_map(params![yt_id], |r| r.get(0))?;
        rows.collect::<DbResult<_>>()?
    };
    tx.execute(
        "UPDATE tracks SET file=?2, bytes=?3, duration=COALESCE(?4, duration), \
         last_played=?5, dl_error=NULL, dl_attempts=0 WHERE yt_id=?1 AND file=''",
        params![yt_id, file, bytes, duration, now()],
    )?;
    tx.commit()?;
    Ok(playlists)
}

/// Counts a failed attempt and returns the new number of attempts. From
/// [`MAX_DOWNLOAD_ATTEMPTS`] on, `error` is stored as the final reason and the row leaves
/// the queue. Rows that have already failed for good (e.g. the same video in another
/// playlist) do not count: a new entry gets its own attempts.
pub fn try_record_download_failure(db: &Db, yt_id: &str, error: &str) -> DbResult<i64> {
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE tracks SET dl_attempts = dl_attempts + 1 \
         WHERE yt_id=?1 AND file='' AND dl_error IS NULL",
        params![yt_id],
    )?;
    let attempts: i64 = tx.query_row(
        "SELECT COALESCE(MAX(dl_attempts), 0) FROM tracks \
         WHERE yt_id=?1 AND file='' AND dl_error IS NULL",
        params![yt_id],
        |r| r.get(0),
    )?;
    if attempts >= MAX_DOWNLOAD_ATTEMPTS {
        tx.execute(
            "UPDATE tracks SET dl_error=?2 WHERE yt_id=?1 AND file='' AND dl_error IS NULL",
            params![yt_id, error],
        )?;
    }
    tx.commit()?;
    Ok(attempts)
}

/// "Try again": resets errors and attempts of all rows of this yt_id without a file.
/// Returns the number of affected rows (0 = nothing to do).
pub fn try_reset_download(db: &Db, yt_id: &str) -> DbResult<usize> {
    db.lock().execute(
        "UPDATE tracks SET dl_error=NULL, dl_attempts=0 WHERE yt_id=?1 AND file=''",
        params![yt_id],
    )
}

/// Marks all rows of this yt_id as missing (the library file is gone): they return to the
/// queue. Deletes nothing.
pub fn try_mark_missing(db: &Db, yt_id: &str) -> DbResult<usize> {
    db.lock().execute(
        "UPDATE tracks SET file='', bytes=0 WHERE yt_id=?1 AND file<>''",
        params![yt_id],
    )
}

/// Does any track row still use this yt_id? (Reference counting of the library: a file is
/// only deleted without references.)
pub fn try_yt_referenced(db: &Db, yt_id: &str) -> DbResult<bool> {
    db.lock().query_row(
        "SELECT EXISTS(SELECT 1 FROM tracks WHERE yt_id=?1)",
        params![yt_id],
        |r| r.get(0),
    )
}

/// All yt_ids of a playlist (e.g. before deleting it, to release the files).
pub fn try_playlist_yt_ids(db: &Db, playlist_id: &str) -> DbResult<Vec<String>> {
    let conn = db.lock();
    let mut stmt = conn.prepare("SELECT yt_id FROM tracks WHERE playlist_id=?1")?;
    let rows = stmt.query_map(params![playlist_id], |r| r.get(0))?;
    rows.collect()
}

/// Playlists containing this yt_id (to rebuild plans and statistics after a download).
pub fn try_playlists_with_yt(db: &Db, yt_id: &str) -> DbResult<Vec<String>> {
    let conn = db.lock();
    let mut stmt = conn.prepare("SELECT DISTINCT playlist_id FROM tracks WHERE yt_id=?1")?;
    let rows = stmt.query_map(params![yt_id], |r| r.get(0))?;
    rows.collect()
}

/// Number of tracks in a playlist still waiting for their download.
pub fn try_pending_count(db: &Db, playlist_id: &str) -> DbResult<i64> {
    db.lock().query_row(
        "SELECT COUNT(*) FROM tracks WHERE playlist_id=?1 AND file='' AND dl_error IS NULL",
        params![playlist_id],
        |r| r.get(0),
    )
}

/// All distinct (yt_id, file) pairs with a file entered (startup check against the library).
pub fn try_cached_files(db: &Db) -> DbResult<Vec<(String, String)>> {
    let conn = db.lock();
    let mut stmt = conn.prepare("SELECT DISTINCT yt_id, file FROM tracks WHERE file<>''")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::mem;
    use crate::db::{try_get_track, try_insert_playlist, try_upsert_track};

    /// An entry that failed for good (playlist A) must not use up the attempts of a new entry
    /// for the same video (playlist B).
    #[test]
    fn attempts_count_per_open_entry() {
        let db = mem();
        for pl in ["a", "b"] {
            try_insert_playlist(&db, pl, pl, "u").unwrap();
        }
        try_upsert_track(&db, "a", "x", None, "", 0, None).unwrap();
        for _ in 0..MAX_DOWNLOAD_ATTEMPTS {
            try_record_download_failure(&db, "x", "broken").unwrap();
        }
        assert!(
            try_pending_downloads(&db).unwrap().is_empty(),
            "a has failed"
        );
        try_upsert_track(&db, "b", "x", None, "", 0, None).unwrap();
        assert_eq!(try_record_download_failure(&db, "x", "broken").unwrap(), 1);
        assert_eq!(
            try_pending_downloads(&db).unwrap().len(),
            1,
            "b still has attempts"
        );
        let a = try_get_track(&db, "a", "x").unwrap().unwrap();
        assert_eq!(a.dl_error.as_deref(), Some("broken"));
    }
}
