//! Tracks: reads, upsert, favorites, order and atomic playlist sync.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{now, Db, DbResult};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Track {
    pub yt_id: String,
    pub title: Option<String>,
    pub file: String,
    pub bytes: i64,
    pub duration: Option<i64>,
    /// Marked as favorite by the user (no effect on playback).
    pub favorite: bool,
    /// Why the download finally failed (`None` = no error). Set after
    /// [`MAX_DOWNLOAD_ATTEMPTS`] attempts; "Retry" clears it.
    pub dl_error: Option<String>,
}

/// Attempts per video before a download is marked as failed.
pub const MAX_DOWNLOAD_ATTEMPTS: i64 = 3;

/// Column list for [`Track`], shared by all track reads.
const TRACK_COLUMNS: &str = "yt_id,title,file,bytes,duration,favorite,dl_error";

fn row_to_track(r: &rusqlite::Row) -> rusqlite::Result<Track> {
    Ok(Track {
        yt_id: r.get("yt_id")?,
        title: r.get("title")?,
        file: r.get("file")?,
        bytes: r.get("bytes")?,
        duration: r.get("duration")?,
        favorite: r.get::<_, i64>("favorite")? != 0,
        dl_error: r.get("dl_error")?,
    })
}

/// Adds a track or updates title/file/bytes/duration (an update leaves position and favorite
/// alone). In production, sync ([`sync_playlist_tracks`]) and worker
/// ([`try_set_downloaded`]) write; this one is for tests.
#[cfg(test)]
pub fn try_upsert_track(
    db: &Db,
    playlist_id: &str,
    yt_id: &str,
    title: Option<&str>,
    file: &str,
    bytes: i64,
    duration: Option<i64>,
) -> DbResult<()> {
    let conn = db.lock();
    upsert_track_on(&conn, playlist_id, yt_id, title, file, bytes, duration)
}

/// Short form of [`try_upsert_track`]; DB errors make the test panic.
#[cfg(test)]
pub fn upsert_track(
    db: &Db,
    playlist_id: &str,
    yt_id: &str,
    title: Option<&str>,
    file: &str,
    bytes: i64,
    duration: Option<i64>,
) {
    try_upsert_track(db, playlist_id, yt_id, title, file, bytes, duration).expect("upsert_track");
}

/// Inserts or updates a track row.
///
/// `last_played` is set when a new file arrives (previously empty or a different one). Without
/// a cache TTL this is mere statistics; it stays so that older binaries with a TTL do not
/// delete freshly downloaded files as "old" after a rollback. An unchanged file or an empty
/// placeholder leaves `last_played` as it is.
fn upsert_track_on(
    conn: &Connection,
    playlist_id: &str,
    yt_id: &str,
    title: Option<&str>,
    file: &str,
    bytes: i64,
    duration: Option<i64>,
) -> DbResult<()> {
    conn.execute(
        "INSERT INTO tracks(playlist_id,yt_id,title,file,bytes,duration,added_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7) \
         ON CONFLICT(playlist_id,yt_id) DO UPDATE SET \
           title=excluded.title, file=excluded.file, bytes=excluded.bytes, \
           duration=excluded.duration, \
           last_played=CASE WHEN excluded.file <> '' AND excluded.file <> tracks.file \
             THEN excluded.added_at ELSE tracks.last_played END \
         WHERE title IS NOT excluded.title OR file IS NOT excluded.file \
           OR bytes IS NOT excluded.bytes OR duration IS NOT excluded.duration",
        params![playlist_id, yt_id, title, file, bytes, duration, now()],
    )?;
    Ok(())
}

/// Tracks of a collection in display order; errors (even of single rows) are propagated
/// instead of being masked as an empty or shortened list.
pub fn try_tracks_for(db: &Db, playlist_id: &str) -> DbResult<Vec<Track>> {
    let conn = db.lock();
    tracks_for_on(&conn, playlist_id)
}

fn tracks_for_on(conn: &Connection, playlist_id: &str) -> DbResult<Vec<Track>> {
    // Explicit `position` first (drag and drop), NULLs at the end in insertion order (`id`).
    let sql = format!(
        "SELECT {TRACK_COLUMNS} FROM tracks \
         WHERE playlist_id=?1 ORDER BY position IS NULL, position, id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![playlist_id], row_to_track)?;
    rows.collect()
}

/// Exactly one track of a collection or `None`.
pub fn try_get_track(db: &Db, playlist_id: &str, yt_id: &str) -> DbResult<Option<Track>> {
    let conn = db.lock();
    let sql = format!("SELECT {TRACK_COLUMNS} FROM tracks WHERE playlist_id=?1 AND yt_id=?2");
    conn.query_row(&sql, params![playlist_id, yt_id], row_to_track)
        .optional()
}

/// Track for a played file. Matches the file or the yt_id (= file stem, in case the DB has no
/// file yet) and takes the first match in display order.
pub fn try_track_by_file(
    db: &Db,
    playlist_id: &str,
    file: &str,
    stem: &str,
) -> DbResult<Option<Track>> {
    let conn = db.lock();
    let sql = format!(
        "SELECT {TRACK_COLUMNS} FROM tracks WHERE playlist_id=?1 AND (file=?2 OR yt_id=?3) \
         ORDER BY position IS NULL, position, id LIMIT 1"
    );
    conn.query_row(&sql, params![playlist_id, file, stem], row_to_track)
        .optional()
}

/// Any track with this yt_id (title/duration for the queue, history and favorites source,
/// where the playlist is not known).
pub fn try_track_any(db: &Db, yt_id: &str) -> DbResult<Option<Track>> {
    let conn = db.lock();
    let sql = format!(
        "SELECT {TRACK_COLUMNS} FROM tracks WHERE yt_id=?1 \
         ORDER BY (title IS NULL), id LIMIT 1"
    );
    conn.query_row(&sql, params![yt_id], row_to_track)
        .optional()
}

/// yt_id -> (title, duration).
pub type TrackInfos = std::collections::HashMap<String, (Option<String>, Option<i64>)>;

/// Title/duration for many yt_ids in one query (queue, history). Unknown ids are missing from
/// the map.
pub fn try_track_infos(db: &Db, yt_ids: &[String]) -> DbResult<TrackInfos> {
    let mut out = std::collections::HashMap::new();
    if yt_ids.is_empty() {
        return Ok(out);
    }
    let conn = db.lock();
    let marks = vec!["?"; yt_ids.len()].join(",");
    let sql = format!(
        "SELECT yt_id,title,duration FROM tracks WHERE yt_id IN ({marks}) \
         ORDER BY (title IS NULL), id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(yt_ids.iter()), |r| {
        Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?)))
    })?;
    for row in rows {
        let (yt, info) = row?;
        out.entry(yt).or_insert(info); // the first match (with a title) wins
    }
    Ok(out)
}

/// All favorites with a finished file, each video once, in the order of the playlists (as in
/// the overview) and of the tracks within them. Each comes with the first playlist that
/// contains it.
pub fn try_favorite_tracks(db: &Db) -> DbResult<Vec<(String, Track)>> {
    let conn = db.lock();
    let cols: String = TRACK_COLUMNS
        .split(',')
        .map(|c| format!("t.{c}"))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT t.playlist_id AS pl, {cols} FROM tracks t JOIN playlists p ON p.id=t.playlist_id \
         WHERE t.favorite=1 AND t.file<>'' \
         ORDER BY p.position IS NULL, p.position, p.created_at, \
                  t.position IS NULL, t.position, t.id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<(String, Track)> = stmt
        .query_map([], |r| Ok((r.get::<_, String>("pl")?, row_to_track(r)?)))?
        .collect::<Result<_, _>>()?;
    let mut seen = HashSet::new();
    Ok(rows
        .into_iter()
        .filter(|(_, t)| seen.insert(t.yt_id.clone()))
        .collect())
}

/// Sets or removes the favorite mark. `Ok(false)` = unknown track.
pub fn try_set_track_favorite(
    db: &Db,
    playlist_id: &str,
    yt_id: &str,
    favorite: bool,
) -> DbResult<bool> {
    let conn = db.lock();
    let n = conn.execute(
        "UPDATE tracks SET favorite=?3 WHERE playlist_id=?1 AND yt_id=?2",
        params![playlist_id, yt_id, favorite as i64],
    )?;
    Ok(n > 0)
}

/// Orders a collection by the given yt_id list (index = new `position`). Unknown yt_ids are
/// ignored. Atomic: errors roll everything back and are propagated.
pub fn try_set_track_order(db: &Db, playlist_id: &str, order: &[String]) -> DbResult<()> {
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    set_track_order_on(&tx, playlist_id, order)?;
    tx.commit()
}

fn set_track_order_on(conn: &Connection, playlist_id: &str, order: &[String]) -> DbResult<()> {
    let mut stmt = conn.prepare(
        "UPDATE tracks SET position=?3 WHERE playlist_id=?1 AND yt_id=?2 AND position IS NOT ?3",
    )?;
    for (pos, yt_id) in order.iter().enumerate() {
        stmt.execute(params![playlist_id, yt_id, pos as i64])?;
    }
    Ok(())
}

/// Sets only the title of a track, leaving file, duration and position alone: the placeholder
/// starts with the quick flat-listing title, and oEmbed refines it after the download.
pub fn try_set_track_title(db: &Db, playlist_id: &str, yt_id: &str, title: &str) -> DbResult<()> {
    let conn = db.lock();
    conn.execute(
        "UPDATE tracks SET title=?3 WHERE playlist_id=?1 AND yt_id=?2",
        params![playlist_id, yt_id, title],
    )?;
    Ok(())
}

/// A placeholder track to add (title/duration from the quick flat listing; the file follows
/// after the download).
#[derive(Clone, Debug)]
pub struct PlaceholderTrack {
    pub yt_id: String,
    pub title: Option<String>,
    pub duration: Option<i64>,
}

/// Where the entries of [`sync_playlist_tracks`] come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    /// The user added them: they go to the end and no sync removes them.
    ByHand,
    /// They are what the playlist's own address lists. Only a `complete` listing sets the order
    /// and removes songs.
    Source { complete: bool },
}

/// Atomic sync step for playlist imports, all in one transaction: append the missing `entries` as
/// placeholders (`file=''`) and write a dense order (0..n-1). A complete listing of the source
/// first drops the tracks that came from the source and are not in `entries`, and sets the order
/// ([`merge_order`]); otherwise the existing tracks keep theirs and the new ones follow at the
/// end. If anything fails, the old state remains.
///
/// Returns the yt_ids added by this run (in input order, without duplicates); only these need
/// a download.
///
/// Tracks that stay keep their row, and with it file, favorite and history: what is playing goes
/// on. With a complete listing the failed ones among them get new attempts.
pub fn sync_playlist_tracks(
    db: &Db,
    playlist_id: &str,
    origin: Origin,
    entries: &[PlaceholderTrack],
) -> DbResult<Vec<String>> {
    let replace = origin == Origin::Source { complete: true };
    let mut seen = HashSet::new();
    let entries: Vec<&PlaceholderTrack> = entries
        .iter()
        .filter(|e| seen.insert(e.yt_id.as_str()))
        .collect();
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    if replace {
        drop_source_tracks_except(&tx, playlist_id, &seen)?;
        retry_failed_on(&tx, playlist_id)?;
    }
    let existing: Vec<String> = tracks_for_on(&tx, playlist_id)?
        .into_iter()
        .map(|t| t.yt_id)
        .collect();
    let known: HashSet<&str> = existing.iter().map(String::as_str).collect();
    let mut fresh = Vec::new();
    for e in &entries {
        if known.contains(e.yt_id.as_str()) {
            fill_gaps_on(&tx, playlist_id, e)?;
            continue;
        }
        let title = e.title.as_deref();
        upsert_track_on(&tx, playlist_id, &e.yt_id, title, "", 0, e.duration)?;
        fresh.push(e.yt_id.clone());
    }
    match origin {
        // Also those that were there: from now on the user wants them.
        Origin::ByHand => set_from_source_on(&tx, playlist_id, seen.iter().copied(), false)?,
        // Only the new ones: a song added by hand stays one when the source lists it, too.
        Origin::Source { .. } => {
            set_from_source_on(&tx, playlist_id, fresh.iter().map(String::as_str), true)?
        }
    }
    let order: Vec<String> = if replace {
        let listed: Vec<String> = entries.iter().map(|e| e.yt_id.clone()).collect();
        merge_order(&existing, listed)
    } else {
        existing.iter().chain(&fresh).cloned().collect()
    };
    set_track_order_on(&tx, playlist_id, &order)?;
    tx.commit()?;
    Ok(fresh)
}

/// The order of the source, `listed`, with the other songs of `existing` put in: each stays right
/// behind the song it followed, or at the top.
fn merge_order(existing: &[String], listed: Vec<String>) -> Vec<String> {
    let mut order = listed;
    let mut next = 0;
    for id in existing {
        let at = order.iter().position(|o| o == id).unwrap_or_else(|| {
            order.insert(next, id.clone());
            next
        });
        next = at + 1;
    }
    order
}

/// Records whether tracks came from the address of the playlist (`tracks.from_source`).
fn set_from_source_on<'a>(
    conn: &Connection,
    playlist_id: &str,
    yt_ids: impl Iterator<Item = &'a str>,
    from_source: bool,
) -> DbResult<()> {
    let mut stmt = conn.prepare(
        "UPDATE tracks SET from_source=?3 \
         WHERE playlist_id=?1 AND yt_id=?2 AND from_source IS NOT ?3",
    )?;
    for yt_id in yt_ids {
        stmt.execute(params![playlist_id, yt_id, from_source as i64])?;
    }
    Ok(())
}

/// Drops the tracks that came from the source and are not in `keep`.
fn drop_source_tracks_except(
    conn: &Connection,
    playlist_id: &str,
    keep: &HashSet<&str>,
) -> DbResult<()> {
    let mut delete =
        conn.prepare("DELETE FROM tracks WHERE playlist_id=?1 AND yt_id=?2 AND from_source=1")?;
    for t in tracks_for_on(conn, playlist_id)? {
        if !keep.contains(t.yt_id.as_str()) {
            delete.execute(params![playlist_id, t.yt_id])?;
        }
    }
    Ok(())
}

fn retry_failed_on(conn: &Connection, playlist_id: &str) -> DbResult<()> {
    conn.execute(
        "UPDATE tracks SET dl_error=NULL, dl_attempts=0 \
         WHERE playlist_id=?1 AND file='' AND (dl_error IS NOT NULL OR dl_attempts<>0)",
        params![playlist_id],
    )?;
    Ok(())
}

/// Title and duration of the listing for a track that has none yet (from a text file).
fn fill_gaps_on(conn: &Connection, playlist_id: &str, e: &PlaceholderTrack) -> DbResult<()> {
    conn.execute(
        "UPDATE tracks SET title=COALESCE(title,?3), duration=COALESCE(duration,?4) \
         WHERE playlist_id=?1 AND yt_id=?2 \
           AND (title IS NULL AND ?3 IS NOT NULL OR duration IS NULL AND ?4 IS NOT NULL)",
        params![playlist_id, e.yt_id, e.title, e.duration],
    )?;
    Ok(())
}

/// Removes a single track from a collection. `Ok(true)` only if it existed.
pub fn try_delete_track(db: &Db, playlist_id: &str, yt_id: &str) -> DbResult<bool> {
    let conn = db.lock();
    let n = conn.execute(
        "DELETE FROM tracks WHERE playlist_id=?1 AND yt_id=?2",
        params![playlist_id, yt_id],
    )?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{mem, with_failing_trigger};
    use crate::db::{insert_playlist, try_insert_playlist};

    fn set_track_order(db: &Db, p: &str, order: &[String]) {
        try_set_track_order(db, p, order).unwrap()
    }
    fn max_position(db: &Db, p: &str) -> i64 {
        db.lock()
            .query_row(
                "SELECT MAX(position) FROM tracks WHERE playlist_id=?1",
                params![p],
                |r| r.get(0),
            )
            .unwrap()
    }
    fn set_track_position(db: &Db, p: &str, yt: &str, pos: i64) {
        db.lock()
            .execute(
                "UPDATE tracks SET position=?3 WHERE playlist_id=?1 AND yt_id=?2",
                params![p, yt, pos],
            )
            .unwrap();
    }

    // ---------- Favorites and single reads ----------

    #[test]
    fn favorite_set_read_and_unknown() {
        let db = mem();
        insert_playlist(&db, "p", "P", "");
        upsert_track(&db, "p", "a", Some("A"), "a.mp3", 1, None);
        assert!(!try_get_track(&db, "p", "a").unwrap().unwrap().favorite);
        assert!(try_set_track_favorite(&db, "p", "a", true).unwrap());
        assert!(try_get_track(&db, "p", "a").unwrap().unwrap().favorite);
        assert!(try_tracks_for(&db, "p").unwrap()[0].favorite);
        // Upsert (download finished) keeps the favorite.
        upsert_track(&db, "p", "a", Some("A2"), "a.mp3", 2, Some(3));
        assert!(try_get_track(&db, "p", "a").unwrap().unwrap().favorite);
        assert!(try_set_track_favorite(&db, "p", "a", false).unwrap());
        assert!(!try_get_track(&db, "p", "a").unwrap().unwrap().favorite);
        // Unknown -> false.
        assert!(!try_set_track_favorite(&db, "p", "missing", true).unwrap());
        assert!(try_get_track(&db, "p", "missing").unwrap().is_none());
    }

    #[test]
    fn replace_sync_keeps_favorites() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        upsert_track(&db, "p", "a", None, "a.mp3", 1, None);
        upsert_track(&db, "p", "b", None, "b.mp3", 1, None);
        try_set_track_favorite(&db, "p", "a", true).unwrap();
        try_set_track_favorite(&db, "p", "b", true).unwrap();
        mark_from_source(&db, "p", &["a", "b"]);
        // b is gone from the URL, a stays, c is new.
        sync_playlist_tracks(&db, "p", COMPLETE, &[ph("c"), ph("a")]).unwrap();
        let t = try_tracks_for(&db, "p").unwrap();
        let fav: Vec<(&str, bool)> = t.iter().map(|t| (t.yt_id.as_str(), t.favorite)).collect();
        assert_eq!(fav, [("c", false), ("a", true)]);
    }

    #[test]
    fn track_by_file_matches_file_or_stem() {
        let db = mem();
        insert_playlist(&db, "p", "P", "");
        upsert_track(&db, "p", "a", Some("A"), "a.mp3", 1, Some(5));
        upsert_track(&db, "p", "b", Some("B"), "", 0, None);
        let t = try_track_by_file(&db, "p", "a.mp3", "a").unwrap().unwrap();
        assert_eq!((t.yt_id.as_str(), t.duration), ("a", Some(5)));
        // No file in the DB yet: match by the stem (yt_id).
        let t = try_track_by_file(&db, "p", "b.mp3", "b").unwrap().unwrap();
        assert_eq!(t.yt_id, "b");
        assert!(try_track_by_file(&db, "p", "x.mp3", "x").unwrap().is_none());
        assert!(try_track_by_file(&db, "q", "a.mp3", "a").unwrap().is_none());
    }

    #[test]
    fn new_track_always_ends_up_last() {
        let db = mem();
        insert_playlist(&db, "p", "N", "");
        upsert_track(&db, "p", "a", Some("A"), "a.mp3", 10, None);
        upsert_track(&db, "p", "b", Some("B"), "b.mp3", 10, None);
        // Existing tracks reordered by drag and drop: b,a.
        set_track_order(&db, "p", &["b".into(), "a".into()]);
        // Append as in downloader::add_url: write the existing order as dense positions, the
        // new track gets max_position+1.
        let order: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        set_track_order(&db, "p", &order);
        let next = max_position(&db, "p") + 1;
        upsert_track(&db, "p", "c", Some("C"), "c.mp3", 10, None);
        set_track_position(&db, "p", "c", next);
        // The new track c ends up at the bottom, the order b,a is kept.
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["b", "a", "c"]);

        // Also with existing tracks without a position (never sorted) the new track ends up at
        // the bottom, because add_url writes dense positions first.
        upsert_track(&db, "p", "d", Some("D"), "d.mp3", 10, None); // position NULL
        let order: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(order, ["b", "a", "c", "d"]); // d (NULL) sorts last
        set_track_order(&db, "p", &order); // dense positions 0..3
        let next = max_position(&db, "p") + 1;
        upsert_track(&db, "p", "e", Some("E"), "e.mp3", 10, None);
        set_track_position(&db, "p", "e", next);
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["b", "a", "c", "d", "e"]);
    }

    #[test]
    fn reorder_changes_the_order() {
        let db = mem();
        insert_playlist(&db, "p", "N", "u");
        upsert_track(&db, "p", "a", Some("A"), "a.mp3", 10, None);
        upsert_track(&db, "p", "b", Some("B"), "b.mp3", 10, None);
        upsert_track(&db, "p", "c", Some("C"), "c.mp3", 10, None);
        // Default: insertion order a,b,c (position NULL -> by id).
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
        // Drag and drop: new order c,a,b.
        set_track_order(&db, "p", &["c".into(), "a".into(), "b".into()]);
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["c", "a", "b"]);
    }

    #[test]
    fn favorites_from_all_playlists_list_each_video_once() {
        let db = mem();
        insert_playlist(&db, "p1", "P1", "");
        insert_playlist(&db, "p2", "P2", "");
        upsert_track(&db, "p1", "a", Some("A"), "a.mp3", 1, None);
        upsert_track(&db, "p1", "b", Some("B"), "b.mp3", 1, None);
        upsert_track(&db, "p2", "a", Some("A"), "a.mp3", 1, None);
        upsert_track(&db, "p2", "c", Some("C"), "", 0, None); // not downloaded
        for (p, y) in [("p1", "a"), ("p2", "a"), ("p2", "c"), ("p1", "b")] {
            try_set_track_favorite(&db, p, y, true).unwrap();
        }
        let ids: Vec<(String, String)> = try_favorite_tracks(&db)
            .unwrap()
            .into_iter()
            .map(|(p, t)| (p, t.yt_id))
            .collect();
        assert_eq!(
            ids,
            [
                ("p1".to_string(), "a".to_string()),
                ("p1".to_string(), "b".to_string())
            ]
        );
        assert_eq!(
            try_track_any(&db, "a").unwrap().unwrap().title.as_deref(),
            Some("A")
        );
        assert!(try_track_any(&db, "zz").unwrap().is_none());
    }

    #[test]
    fn titles_for_many_ids_in_one_query() {
        let db = mem();
        insert_playlist(&db, "p", "P", "");
        upsert_track(&db, "p", "a", Some("A"), "a.mp3", 1, Some(9));
        upsert_track(&db, "p", "b", None, "b.mp3", 1, None);
        let m = try_track_infos(&db, &["a".into(), "b".into(), "zz".into()]).unwrap();
        assert_eq!(m.get("a"), Some(&(Some("A".to_string()), Some(9))));
        assert_eq!(m.get("b"), Some(&(None, None)));
        assert!(!m.contains_key("zz"));
        assert!(try_track_infos(&db, &[]).unwrap().is_empty());
    }

    #[test]
    fn set_track_order_rolls_back_completely_on_error() {
        let db = with_failing_trigger("tracks", "NEW.position = 1");
        insert_playlist(&db, "p", "P", "u");
        for id in ["a", "b", "c"] {
            upsert_track(&db, "p", id, None, "f", 1, None);
        }
        assert!(try_set_track_order(&db, "p", &["c".into(), "b".into(), "a".into()]).is_err());
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["a", "b", "c"]);
    }

    // ---------- Atomic sync ----------

    const COMPLETE: Origin = Origin::Source { complete: true };

    fn mark_from_source(db: &Db, p: &str, ids: &[&str]) {
        set_from_source_on(&db.lock(), p, ids.iter().copied(), true).unwrap();
    }

    fn from_source(db: &Db, p: &str) -> Vec<(String, bool)> {
        let conn = db.lock();
        let mut stmt = conn
            .prepare("SELECT yt_id, from_source FROM tracks WHERE playlist_id=?1 ORDER BY yt_id")
            .unwrap();
        let rows = stmt.query_map([p], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    }

    fn ph(id: &str) -> PlaceholderTrack {
        PlaceholderTrack {
            yt_id: id.into(),
            title: Some(id.to_uppercase()),
            duration: Some(10),
        }
    }

    #[test]
    fn sync_playlist_tracks_appends_new_ones_last() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        upsert_track(&db, "p", "a", Some("A"), "a.mp3", 1, None);
        upsert_track(&db, "p", "b", Some("B"), "b.mp3", 1, None);
        try_set_track_order(&db, "p", &["b".into(), "a".into()]).unwrap();
        let fresh = sync_playlist_tracks(
            &db,
            "p",
            Origin::ByHand,
            &[ph("a"), ph("c"), ph("c"), ph("d")],
        )
        .unwrap();
        assert_eq!(fresh, ["c", "d"], "only new ones, no duplicates");
        let t = try_tracks_for(&db, "p").unwrap();
        let ids: Vec<&str> = t.iter().map(|t| t.yt_id.as_str()).collect();
        assert_eq!(ids, ["b", "a", "c", "d"]);
        // The existing file stays, new ones are placeholders (file='').
        assert_eq!(t[1].file, "a.mp3");
        assert_eq!(t[2].file, "");
        assert_eq!(t[2].title.as_deref(), Some("C"));
    }

    /// Songs that stay keep file, statistics and mark, so playback goes on; the order and the
    /// missing titles come from the listing, and what had failed is tried again.
    #[test]
    fn replace_sync_keeps_the_rows_of_songs_that_stay() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        upsert_track(&db, "p", "a", Some("Real A"), "a.mp3", 7, Some(9));
        upsert_track(&db, "p", "b", None, "", 0, None);
        upsert_track(&db, "p", "gone", None, "gone.mp3", 1, None);
        mark_from_source(&db, "p", &["a", "b", "gone"]);
        for _ in 0..MAX_DOWNLOAD_ATTEMPTS {
            crate::db::try_record_download_failure(&db, "b", "broken").unwrap();
        }
        db.lock()
            .execute("UPDATE tracks SET last_played=42 WHERE yt_id='a'", [])
            .unwrap();
        let fresh = sync_playlist_tracks(&db, "p", COMPLETE, &[ph("b"), ph("c"), ph("a")]).unwrap();
        assert_eq!(fresh, ["c"], "only the new one needs a download");
        let t = try_tracks_for(&db, "p").unwrap();
        let ids: Vec<&str> = t.iter().map(|t| t.yt_id.as_str()).collect();
        assert_eq!(ids, ["b", "c", "a"]);
        let a = &t[2];
        assert_eq!(
            (a.file.as_str(), a.bytes, a.duration),
            ("a.mp3", 7, Some(9))
        );
        assert_eq!(a.title.as_deref(), Some("Real A"));
        assert_eq!(
            (t[0].title.as_deref(), t[0].dl_error.as_deref()),
            (Some("B"), None)
        );
        let last: i64 = db
            .lock()
            .query_row("SELECT last_played FROM tracks WHERE yt_id='a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(last, 42);
    }

    #[test]
    fn complete_listing_replaces_everything_from_the_source() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        upsert_track(&db, "p", "old", Some("Old"), "old.mp3", 1, None);
        mark_from_source(&db, "p", &["old"]);
        let fresh = sync_playlist_tracks(&db, "p", COMPLETE, &[ph("x"), ph("y")]).unwrap();
        assert_eq!(fresh, ["x", "y"]);
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["x", "y"]);
    }

    #[test]
    fn sync_playlist_tracks_is_atomic() {
        // The trigger makes the position UPDATE of track "y" fail.
        let db = with_failing_trigger("tracks", "NEW.yt_id = 'y' AND NEW.position IS NOT NULL");
        insert_playlist(&db, "p", "P", "u");
        upsert_track(&db, "p", "old", Some("Old"), "old.mp3", 1, None);
        mark_from_source(&db, "p", &["old"]);
        let r = sync_playlist_tracks(&db, "p", COMPLETE, &[ph("x"), ph("y")]);
        assert!(r.is_err());
        // Old state fully kept: neither deleted nor half replaced.
        let ids: Vec<String> = try_tracks_for(&db, "p")
            .unwrap()
            .into_iter()
            .map(|t| t.yt_id)
            .collect();
        assert_eq!(ids, ["old"]);
    }

    /// Who added a song last by hand or first from the source decides whether a sync may drop it.
    #[test]
    fn sync_records_where_a_song_came_from() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        insert_playlist(&db, "q", "Q", "u");
        let partial = Origin::Source { complete: false };
        sync_playlist_tracks(&db, "p", Origin::ByHand, &[ph("hand")]).unwrap();
        sync_playlist_tracks(&db, "p", partial, &[ph("a"), ph("b"), ph("hand")]).unwrap();
        sync_playlist_tracks(&db, "q", COMPLETE, &[ph("b")]).unwrap();
        let marks = |p| from_source(&db, p);
        let of = |list: &[(&str, bool)]| -> Vec<(String, bool)> {
            list.iter().map(|(id, m)| (id.to_string(), *m)).collect()
        };
        assert_eq!(marks("p"), of(&[("a", true), ("b", true), ("hand", false)]));
        // Added by hand although the source had brought it: only in this playlist.
        sync_playlist_tracks(&db, "p", Origin::ByHand, &[ph("b")]).unwrap();
        assert_eq!(
            marks("p"),
            of(&[("a", true), ("b", false), ("hand", false)])
        );
        assert_eq!(marks("q"), of(&[("b", true)]));
        sync_playlist_tracks(&db, "p", COMPLETE, &[ph("c")]).unwrap();
        assert_eq!(
            marks("p"),
            of(&[("b", false), ("c", true), ("hand", false)])
        );
    }

    #[test]
    fn merge_order_keeps_other_songs_behind_the_one_they_followed() {
        let merged = |existing: &str, listed: &str| {
            let ids = |s: &str| s.chars().map(String::from).collect::<Vec<_>>();
            merge_order(&ids(existing), ids(listed)).concat()
        };
        assert_eq!(merged("aXYb", "ba"), "baXY");
        assert_eq!(merged("Xab", "nab"), "Xnab", "at the top");
        assert_eq!(merged("abX", "abn"), "abXn");
        assert_eq!(merged("XY", "ab"), "XYab", "nothing in common");
        assert_eq!(merged("ab", "ba"), "ba");
        assert_eq!(merged("", "ab"), "ab");
    }

    // ---------- last_played on upsert ----------

    /// A newly downloaded file updates `last_played`; the same file or a placeholder leaves
    /// it as it is.
    #[test]
    fn upsert_with_new_file_sets_last_played() {
        let db = mem();
        try_insert_playlist(&db, "p", "P", "u").unwrap();
        try_upsert_track(&db, "p", "a", Some("A"), "", 0, None).unwrap();
        let lp = |db: &Db| -> Option<i64> {
            db.lock()
                .query_row("SELECT last_played FROM tracks WHERE yt_id='a'", [], |r| {
                    r.get(0)
                })
                .unwrap()
        };
        db.lock()
            .execute("UPDATE tracks SET last_played=1780444811", [])
            .unwrap();

        // Placeholder again: the timestamp stays.
        try_upsert_track(&db, "p", "a", Some("A"), "", 0, None).unwrap();
        assert_eq!(lp(&db), Some(1780444811));

        // The file arrives: timestamp = now.
        let before = now();
        try_upsert_track(&db, "p", "a", Some("A"), "a.mp3", 5, Some(9)).unwrap();
        let stamped = lp(&db).unwrap();
        assert!(stamped >= before, "{stamped} < {before}");

        // Same file again (re-sync without download): the timestamp stays.
        db.lock()
            .execute("UPDATE tracks SET last_played=42", [])
            .unwrap();
        try_upsert_track(&db, "p", "a", Some("A2"), "a.mp3", 5, Some(9)).unwrap();
        assert_eq!(lp(&db), Some(42));
    }
}
