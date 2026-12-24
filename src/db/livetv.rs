//! Stored live TV sources (table `livetv_channels`).

use rusqlite::{params, OptionalExtension};

use super::{is_unique_violation, now, Db, DbResult};

/// A stored live TV source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTvChannel {
    /// YouTube video id (validated like [`YtId`]); source `livetv:<id>`.
    pub id: String,
    pub url: String,
    pub title: String,
    pub is_live: bool,
    pub created_at: i64,
}

fn row_to_livetv(r: &rusqlite::Row) -> rusqlite::Result<LiveTvChannel> {
    Ok(LiveTvChannel {
        id: r.get("id")?,
        url: r.get("url")?,
        title: r.get("title")?,
        is_live: r.get::<_, i64>("is_live")? != 0,
        created_at: r.get("created_at")?,
    })
}

const LIVETV_SELECT: &str = "SELECT id,url,title,is_live,created_at FROM livetv_channels";

/// All live TV sources in display order.
pub fn try_livetv_list(db: &Db) -> DbResult<Vec<LiveTvChannel>> {
    let conn = db.lock();
    let sql = format!("{LIVETV_SELECT} ORDER BY position IS NULL, position, created_at, rowid");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_livetv)?;
    rows.collect()
}

/// One live TV source or `None`.
pub fn try_livetv_get(db: &Db, id: &str) -> DbResult<Option<LiveTvChannel>> {
    let conn = db.lock();
    let sql = format!("{LIVETV_SELECT} WHERE id=?1");
    conn.query_row(&sql, params![id], row_to_livetv).optional()
}

/// Adds a live TV source at the end of the list. `Ok(false)` if the video id already exists;
/// every other error is propagated.
pub fn try_livetv_insert(
    db: &Db,
    id: &str,
    url: &str,
    title: &str,
    is_live: bool,
) -> DbResult<bool> {
    let conn = db.lock();
    match conn.execute(
        "INSERT INTO livetv_channels(id,url,title,is_live,created_at,position) \
         VALUES(?1,?2,?3,?4,?5,(SELECT COALESCE(MAX(position),0)+1 FROM livetv_channels))",
        params![id, url, title, is_live as i64, now()],
    ) {
        Ok(_) => Ok(true),
        Err(e) if is_unique_violation(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Removes a live TV source; `Ok(false)` if it did not exist.
pub fn try_livetv_delete(db: &Db, id: &str) -> DbResult<bool> {
    let conn = db.lock();
    Ok(conn.execute("DELETE FROM livetv_channels WHERE id=?1", params![id])? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::mem;

    #[test]
    fn livetv_add_read_duplicate_remove() {
        let db = mem();
        assert!(try_livetv_list(&db).unwrap().is_empty());
        let added = try_livetv_insert(
            &db,
            "gCNeDWCI0vo",
            "https://www.youtube.com/watch?v=gCNeDWCI0vo",
            "Al Jazeera English | Live",
            true,
        )
        .unwrap();
        assert!(added);
        // The same video id again: no error, but not added.
        assert!(!try_livetv_insert(
            &db,
            "gCNeDWCI0vo",
            "https://youtu.be/gCNeDWCI0vo",
            "X",
            false
        )
        .unwrap());
        try_livetv_insert(
            &db,
            "aaaaaaaaaaa",
            "https://www.youtube.com/watch?v=aaaaaaaaaaa",
            "Clip",
            false,
        )
        .unwrap();

        let list = try_livetv_list(&db).unwrap();
        assert_eq!(
            list.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["gCNeDWCI0vo", "aaaaaaaaaaa"],
            "order of creation"
        );
        let c = try_livetv_get(&db, "gCNeDWCI0vo").unwrap().unwrap();
        assert_eq!(c.title, "Al Jazeera English | Live");
        assert!(c.is_live);
        assert_eq!(c.url, "https://www.youtube.com/watch?v=gCNeDWCI0vo");
        assert!(!try_livetv_get(&db, "aaaaaaaaaaa").unwrap().unwrap().is_live);

        assert!(try_livetv_delete(&db, "gCNeDWCI0vo").unwrap());
        assert!(
            !try_livetv_delete(&db, "gCNeDWCI0vo").unwrap(),
            "already gone"
        );
        assert!(try_livetv_get(&db, "gCNeDWCI0vo").unwrap().is_none());
        assert_eq!(try_livetv_list(&db).unwrap().len(), 1);
    }
}
