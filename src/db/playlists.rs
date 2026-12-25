//! Playlists: reading, creating, renaming, modes, order, status.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{is_unique_violation, now, slug, Db, DbResult, FAVORITES_SOURCE, LOCAL_SOURCE};

// ----------------------------- Playlists -----------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub url: String,
    pub status: String,
    pub message: Option<String>,
    /// All songs of the playlist, counted live from the track rows, including placeholders
    /// that are still downloading (empty file). Unlike the stored statistics, which lag
    /// behind, this is right as soon as a song is added.
    pub track_count: i64,
    /// Songs of these that are cached and playable (file exists). The difference to
    /// `track_count` is still downloading.
    pub ready_count: i64,
    pub bytes: i64,
    pub last_sync: Option<i64>,
    /// Shuffle for this playlist (never set = on).
    pub shuffle: bool,
    /// Repeat for this playlist (never set = on). JSON field `loop`, as in the global ambient
    /// state.
    #[serde(rename = "loop")]
    pub loop_on: bool,
}

fn row_to_playlist(r: &rusqlite::Row) -> rusqlite::Result<Playlist> {
    Ok(Playlist {
        id: r.get("id")?,
        name: r.get("name")?,
        url: r.get("url")?,
        status: r.get("status")?,
        message: r.get("message")?,
        track_count: r.get("track_count")?,
        ready_count: r.get("ready_count")?,
        bytes: r.get("bytes")?,
        last_sync: r.get("last_sync")?,
        shuffle: r.get::<_, i64>("shuffle")? != 0,
        loop_on: r.get::<_, i64>("loop_on")? != 0,
    })
}

/// Live counts for reading playlists: all rows, and those that are playable (file exists).
/// Correlated subqueries on `tracks`, so the count reflects a new placeholder immediately,
/// independent of [`try_refresh_stats`].
const PLAYLIST_SELECT: &str = "SELECT p.id,p.name,p.url,p.status,p.message,\
     (SELECT COUNT(*) FROM tracks t WHERE t.playlist_id=p.id) AS track_count,\
     (SELECT COUNT(*) FROM tracks t WHERE t.playlist_id=p.id AND t.file<>'') AS ready_count,\
     p.bytes,p.last_sync,\
     COALESCE(p.shuffle,1) AS shuffle,COALESCE(p.loop_on,1) AS loop_on FROM playlists p";

/// All playlists in display order.
pub fn try_list_playlists(db: &Db) -> DbResult<Vec<Playlist>> {
    let conn = db.lock();
    // Custom order first (drag and drop). Playlists never sorted (NULL `position`) go last, in
    // the order they were created.
    let sql = format!("{PLAYLIST_SELECT} ORDER BY p.position IS NULL, p.position, p.created_at");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_playlist)?;
    rows.collect()
}

/// One playlist, or `None` if the id is unknown.
pub fn try_get_playlist(db: &Db, id: &str) -> DbResult<Option<Playlist>> {
    let conn = db.lock();
    let sql = format!("{PLAYLIST_SELECT} WHERE p.id=?1");
    conn.query_row(&sql, params![id], row_to_playlist)
        .optional()
}

/// Creates a playlist (status "new"). `Ok(false)` only if the id already exists; any other
/// error is propagated. New playlists go to the end: `position` = current maximum + 1
/// (NULL counts as 0).
pub fn try_insert_playlist(db: &Db, id: &str, name: &str, url: &str) -> DbResult<bool> {
    let conn = db.lock();
    match conn.execute(
        "INSERT INTO playlists(id,name,url,created_at,status,position) \
         VALUES(?1,?2,?3,?4,'new',(SELECT COALESCE(MAX(position),0)+1 FROM playlists))",
        params![id, name, url, now()],
    ) {
        Ok(_) => Ok(true),
        Err(e) if is_unique_violation(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Creates a playlist under an id made from its name and returns the id. One that is taken gets
/// a number, and so do the names of the built-in sources: a playlist with such an id could never
/// be chosen as the music source.
pub fn try_create_playlist(db: &Db, name: &str, url: &str) -> DbResult<String> {
    let base = slug(name);
    for id in id_candidates(&base) {
        if try_insert_playlist(db, &id, name, url)? {
            return Ok(id);
        }
    }
    unreachable!("the candidates never end")
}

/// `base`, `base-2`, `base-3` … without the names of the built-in sources.
fn id_candidates(base: &str) -> impl Iterator<Item = String> + '_ {
    let numbered = (2..).map(move |n| format!("{base}-{n}"));
    std::iter::once(base.to_string())
        .chain(numbered)
        .filter(|id| !RESERVED_IDS.contains(&id.as_str()))
}

const RESERVED_IDS: [&str; 2] = [LOCAL_SOURCE, FAVORITES_SOURCE];

/// Gives playlists from before the ids were reserved a free one. Repeatable: afterwards there is
/// nothing left to rename.
pub(super) fn free_reserved_ids(conn: &Connection) -> DbResult<()> {
    let tx = conn.unchecked_transaction()?;
    // The tracks follow their playlist within the transaction.
    tx.pragma_update(None, "defer_foreign_keys", "ON")?;
    for old in RESERVED_IDS {
        let taken = |id: &str| {
            tx.prepare_cached("SELECT 1 FROM playlists WHERE id=?1")?
                .exists([id])
        };
        if !taken(old)? {
            continue;
        }
        for new in id_candidates(old) {
            if taken(&new)? {
                continue;
            }
            tx.execute("UPDATE playlists SET id=?2 WHERE id=?1", [old, &new])?;
            tx.execute(
                "UPDATE tracks SET playlist_id=?2 WHERE playlist_id=?1",
                [old, &new],
            )?;
            break;
        }
    }
    tx.commit()
}

/// Short form of [`try_insert_playlist`] for tests: `false` for "already exists", panics on
/// a database error.
#[cfg(test)]
pub fn insert_playlist(db: &Db, id: &str, name: &str, url: &str) -> bool {
    try_insert_playlist(db, id, name, url).expect("insert_playlist")
}

/// Renames a playlist. Trims the name and rejects an empty one (`Ok(false)`). `Ok(true)`
/// only if the id existed.
pub fn try_rename_playlist(db: &Db, id: &str, name: &str) -> DbResult<bool> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(false);
    }
    let conn = db.lock();
    let n = conn.execute(
        "UPDATE playlists SET name=?2 WHERE id=?1",
        params![id, name],
    )?;
    Ok(n > 0)
}

/// Sets shuffle and/or repeat of a playlist (`None` = unchanged) in one transaction.
/// `Ok(true)` only if the playlist exists.
pub fn try_set_playlist_modes(
    db: &Db,
    id: &str,
    shuffle: Option<bool>,
    loop_on: Option<bool>,
) -> DbResult<bool> {
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    let exists = tx
        .query_row("SELECT 1 FROM playlists WHERE id=?1", params![id], |_| {
            Ok(())
        })
        .optional()?
        .is_some();
    if !exists {
        return Ok(false);
    }
    if let Some(s) = shuffle {
        tx.execute(
            "UPDATE playlists SET shuffle=?2 WHERE id=?1 AND shuffle IS NOT ?2",
            params![id, s as i64],
        )?;
    }
    if let Some(l) = loop_on {
        tx.execute(
            "UPDATE playlists SET loop_on=?2 WHERE id=?1 AND loop_on IS NOT ?2",
            params![id, l as i64],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

/// Sets the order of the playlists from the given list of ids (index = new `position`).
/// Unknown ids are ignored. Atomic: an error in any UPDATE rolls everything back.
pub fn try_reorder_playlists(db: &Db, order: &[String]) -> DbResult<()> {
    let mut conn = db.lock();
    let tx = conn.transaction()?;
    {
        let mut stmt =
            tx.prepare("UPDATE playlists SET position=?2 WHERE id=?1 AND position IS NOT ?2")?;
        for (pos, id) in order.iter().enumerate() {
            stmt.execute(params![id, pos as i64])?;
        }
    }
    tx.commit()
}

/// Deletes a playlist (its tracks go by foreign key cascade). `Ok(true)` only if it existed.
pub fn try_delete_playlist(db: &Db, id: &str) -> DbResult<bool> {
    let conn = db.lock();
    Ok(conn.execute("DELETE FROM playlists WHERE id=?1", params![id])? > 0)
}

/// Sets the sync status (`new|syncing|ready|error`) and message of a playlist.
pub fn try_set_status(db: &Db, id: &str, status: &str, message: Option<&str>) -> DbResult<()> {
    let conn = db.lock();
    conn.execute(
        "UPDATE playlists SET status=?2, message=?3 \
         WHERE id=?1 AND (status IS NOT ?2 OR message IS NOT ?3)",
        params![id, status, message],
    )?;
    Ok(())
}

/// Brings the stored size, status and message in line with the track rows: `syncing` while
/// downloads are waiting, otherwise `ready`, or `error` if none of the songs has a file.
/// `synced_at` is the time of a download or sync; `None` leaves the stored one.
pub fn try_refresh_stats(db: &Db, id: &str, synced_at: Option<i64>) -> DbResult<()> {
    let conn = db.lock();
    let (count, ready, pending, bytes): (i64, i64, i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(file<>''),0), \
           COALESCE(SUM(file='' AND dl_error IS NULL),0), COALESCE(SUM(bytes),0) \
         FROM tracks WHERE playlist_id=?1",
        params![id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let (status, message) = summary(count, ready, pending);
    conn.execute(
        "UPDATE playlists SET track_count=?2, bytes=?3, last_sync=COALESCE(?4,last_sync), \
           status=?5, message=?6 \
         WHERE id=?1 AND (track_count IS NOT ?2 OR bytes IS NOT ?3 \
           OR last_sync IS NOT COALESCE(?4,last_sync) OR status IS NOT ?5 OR message IS NOT ?6)",
        params![id, count, bytes, synced_at, status, message],
    )?;
    Ok(())
}

/// Status and message for `count` songs, of which `ready` have a file and `pending` wait for it.
fn summary(count: i64, ready: i64, pending: i64) -> (&'static str, String) {
    if pending > 0 {
        ("syncing", format!("downloading {ready}/{count} …"))
    } else if ready == count {
        ("ready", format!("{count} songs"))
    } else if ready > 0 {
        ("ready", format!("{ready} of {count} songs"))
    } else {
        ("error", "no songs downloaded".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::{mem, with_failing_trigger};
    use crate::db::{try_delete_track, try_tracks_for, upsert_track};

    // Short forms of the `try_` functions: an error here is a test failure.
    fn list_playlists(db: &Db) -> Vec<Playlist> {
        try_list_playlists(db).unwrap()
    }
    fn get_playlist(db: &Db, id: &str) -> Option<Playlist> {
        try_get_playlist(db, id).unwrap()
    }
    fn rename_playlist(db: &Db, id: &str, name: &str) -> bool {
        try_rename_playlist(db, id, name).unwrap()
    }
    fn set_playlist_modes(db: &Db, id: &str, s: Option<bool>, l: Option<bool>) -> bool {
        try_set_playlist_modes(db, id, s, l).unwrap()
    }
    fn reorder_playlists(db: &Db, order: &[String]) {
        try_reorder_playlists(db, order).unwrap()
    }
    fn delete_playlist(db: &Db, id: &str) {
        try_delete_playlist(db, id).unwrap();
    }

    #[test]
    fn delete_reports_whether_it_existed() {
        let db = mem();
        insert_playlist(&db, "p", "P", "");
        upsert_track(&db, "p", "a", None, "a.mp3", 1, None);
        assert!(try_delete_track(&db, "p", "a").unwrap());
        assert!(!try_delete_track(&db, "p", "a").unwrap());
        assert!(try_delete_playlist(&db, "p").unwrap());
        assert!(!try_delete_playlist(&db, "p").unwrap());
    }

    #[test]
    fn new_playlists_get_an_id_of_their_own() {
        let db = mem();
        let create = |name| try_create_playlist(&db, name, "").unwrap();
        assert_eq!(create("Jazz"), "jazz");
        assert_eq!(
            (create("Jazz"), create("jazz!")),
            ("jazz-2".into(), "jazz-3".into())
        );
        assert_eq!(
            (create("Favorites"), create("Local")),
            ("favorites-2".into(), "local-2".into())
        );
    }

    #[test]
    fn a_playlist_under_a_reserved_id_moves_with_its_songs() {
        let db = mem();
        for id in ["favorites", "favorites-2", "p"] {
            insert_playlist(&db, id, id, "u");
            upsert_track(&db, id, "a", None, "a.mp3", 1, None);
        }
        // The second round finds nothing to do.
        for _ in 0..2 {
            free_reserved_ids(&db.lock()).unwrap();
            let ids: Vec<_> = list_playlists(&db)
                .into_iter()
                .map(|p| (p.id, p.name))
                .collect();
            let own = |id: &str, name: &str| (id.to_string(), name.to_string());
            assert_eq!(
                ids,
                [
                    own("favorites-3", "favorites"),
                    own("favorites-2", "favorites-2"),
                    own("p", "p")
                ]
            );
            assert_eq!(try_tracks_for(&db, "favorites-3").unwrap().len(), 1);
        }
    }

    #[test]
    fn stats_follow_the_songs() {
        let db = mem();
        insert_playlist(&db, "p", "P", "");
        let now_is = |db: &Db| {
            let p = get_playlist(db, "p").unwrap();
            (
                p.status,
                p.message.unwrap_or_default(),
                p.bytes,
                p.last_sync,
            )
        };
        let is = |status: &str, message: &str, bytes| {
            (status.to_string(), message.to_string(), bytes, Some(5))
        };
        upsert_track(&db, "p", "a", None, "a.mp3", 3, None);
        upsert_track(&db, "p", "b", None, "b.mp3", 4, None);
        upsert_track(&db, "p", "c", None, "", 0, None);
        try_refresh_stats(&db, "p", Some(5)).unwrap();
        assert_eq!(now_is(&db), is("syncing", "downloading 2/3 …", 7));
        for _ in 0..crate::db::MAX_DOWNLOAD_ATTEMPTS {
            crate::db::try_record_download_failure(&db, "c", "broken").unwrap();
        }
        for (gone, want) in [
            (None, is("ready", "2 of 3 songs", 7)),
            (Some("a"), is("ready", "1 of 2 songs", 4)),
            (Some("b"), is("error", "no songs downloaded", 0)),
            (Some("c"), is("ready", "0 songs", 0)),
        ] {
            if let Some(yt) = gone {
                assert!(try_delete_track(&db, "p", yt).unwrap());
            }
            try_refresh_stats(&db, "p", None).unwrap();
            assert_eq!(now_is(&db), want, "without {gone:?}");
        }
    }

    #[test]
    fn playlist_crud() {
        let db = mem();
        assert!(insert_playlist(&db, "id1", "Name", "https://youtube.com/x"));
        assert!(!insert_playlist(&db, "id1", "Dup", "u")); // same id -> false
        let p = get_playlist(&db, "id1").unwrap();
        assert_eq!(p.name, "Name");
        assert_eq!(p.status, "new");
        assert_eq!(list_playlists(&db).len(), 1);
        delete_playlist(&db, "id1");
        assert!(get_playlist(&db, "id1").is_none());
    }

    #[test]
    fn rename_playlist_renames_and_rejects_empty() {
        let db = mem();
        insert_playlist(&db, "p", "Old", "u");
        // Renaming: true, name changed.
        assert!(rename_playlist(&db, "p", "New"));
        assert_eq!(get_playlist(&db, "p").unwrap().name, "New");
        // Gets trimmed.
        assert!(rename_playlist(&db, "p", "  Trimmed  "));
        assert_eq!(get_playlist(&db, "p").unwrap().name, "Trimmed");
        // Empty or whitespace -> false, the name stays.
        assert!(!rename_playlist(&db, "p", ""));
        assert!(!rename_playlist(&db, "p", "   "));
        assert_eq!(get_playlist(&db, "p").unwrap().name, "Trimmed");
        // Unknown id -> false (no row updated).
        assert!(!rename_playlist(&db, "missing", "X"));
    }

    #[test]
    fn reorder_playlists_sets_positions_and_ignores_unknown_ids() {
        let db = mem();
        // Created in the order a,b,c (the insert assigns the position).
        insert_playlist(&db, "a", "A", "u");
        insert_playlist(&db, "b", "B", "u");
        insert_playlist(&db, "c", "C", "u");
        let ids: Vec<String> = list_playlists(&db).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["a", "b", "c"]);
        // Drag and drop: new order c,a,b. The unknown id is ignored.
        reorder_playlists(&db, &["c".into(), "a".into(), "b".into(), "missing".into()]);
        let ids: Vec<String> = list_playlists(&db).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["c", "a", "b"]);
    }

    #[test]
    fn list_playlists_sorts_by_position() {
        let db = mem();
        insert_playlist(&db, "x", "X", "u");
        insert_playlist(&db, "y", "Y", "u");
        // Explicitly y before x.
        reorder_playlists(&db, &["y".into(), "x".into()]);
        let ids: Vec<String> = list_playlists(&db).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["y", "x"]);
    }

    #[test]
    fn playlist_modes_default_on_and_settable_one_by_one() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        // Never set -> both on (like the global defaults).
        let p = get_playlist(&db, "p").unwrap();
        assert!(p.shuffle && p.loop_on);
        // Only shuffle off; repeat stays on.
        assert!(set_playlist_modes(&db, "p", Some(false), None));
        let p = get_playlist(&db, "p").unwrap();
        assert!(!p.shuffle && p.loop_on);
        // Only repeat off.
        assert!(set_playlist_modes(&db, "p", None, Some(false)));
        let p = get_playlist(&db, "p").unwrap();
        assert!(!p.shuffle && !p.loop_on);
        // Unknown playlist -> false, nothing created.
        assert!(!set_playlist_modes(&db, "nope", Some(true), None));
        assert!(!set_playlist_modes(&db, "nope", None, None));
        assert!(set_playlist_modes(&db, "p", None, None));
    }

    #[test]
    fn playlist_json_contains_shuffle_and_loop() {
        let db = mem();
        insert_playlist(&db, "p", "P", "u");
        set_playlist_modes(&db, "p", Some(false), Some(true));
        let j = serde_json::to_value(get_playlist(&db, "p").unwrap()).unwrap();
        assert_eq!(j["shuffle"], serde_json::json!(false));
        assert_eq!(j["loop"], serde_json::json!(true));
    }

    #[test]
    fn tracks_cascade_on_playlist_delete() {
        let db = mem();
        insert_playlist(&db, "p", "N", "u");
        upsert_track(&db, "p", "yt1", Some("Title"), "yt1.mp3", 100, Some(60));
        upsert_track(&db, "p", "yt1", Some("New"), "yt1.mp3", 120, Some(61)); // Upsert
        assert_eq!(try_tracks_for(&db, "p").unwrap().len(), 1);
        assert_eq!(
            try_tracks_for(&db, "p").unwrap()[0].title.as_deref(),
            Some("New")
        );
        delete_playlist(&db, "p"); // FK ON DELETE CASCADE
        assert_eq!(try_tracks_for(&db, "p").unwrap().len(), 0);
    }

    #[test]
    fn try_insert_playlist_distinguishes_existing_from_error() {
        let db = mem();
        assert!(try_insert_playlist(&db, "a", "A", "u").unwrap());
        assert!(!try_insert_playlist(&db, "a", "Dup", "u").unwrap());
        // Any other error is not "already exists": the table is gone.
        db.lock()
            .execute_batch("DROP TABLE tracks; DROP TABLE playlists;")
            .unwrap();
        assert!(try_insert_playlist(&db, "b", "B", "u").is_err());
    }

    #[test]
    fn reorder_playlists_rolls_back_completely_on_error() {
        let db = with_failing_trigger("playlists", "NEW.position = 2");
        for id in ["a", "b", "c"] {
            insert_playlist(&db, id, id, "u");
        }
        let r = try_reorder_playlists(&db, &["c".into(), "b".into(), "a".into()]);
        assert!(r.is_err(), "error is propagated");
        // Order still a,b,c (nothing half applied).
        let ids: Vec<String> = list_playlists(&db).into_iter().map(|p| p.id).collect();
        assert_eq!(ids, ["a", "b", "c"]);
    }
}
