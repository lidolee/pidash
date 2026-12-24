//! Event log (audit) with a cap on the number of rows; age is limited by [`super::tidy`].

use std::sync::atomic::{AtomicI64, Ordering};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use super::{now, Db, DbResult};

// ---------- Event log (audit) ----------

/// A logged event. All fields are facts: `actor` is the originator *declared* by the trigger
/// (never guessed; unknown is `external`), `source` the technical origin of the entry
/// (`intern` = PiDash itself, `snapserver` = observed volume change, `ingest` = reported from
/// outside).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Event {
    pub id: i64,
    pub ts: i64,
    pub actor: String,
    pub category: String,
    pub action: String,
    pub detail: Option<String>,
    pub result: Option<String>,
    pub source: String,
}

fn row_to_event(r: &rusqlite::Row) -> rusqlite::Result<Event> {
    Ok(Event {
        id: r.get("id")?,
        ts: r.get("ts")?,
        actor: r.get("actor")?,
        category: r.get("category")?,
        action: r.get("action")?,
        detail: r.get("detail")?,
        result: r.get("result")?,
        source: r.get("source")?,
    })
}

/// Hard limit of stored events (about 0.5 KB each). Keeps the DB on the SD card bounded even
/// if a LAN client floods the ingest: it can push out history but not fill the storage.
pub(super) const MAX_EVENTS: i64 = 20_000;

/// Check the row count after this many new events (limits how far a flood can exceed
/// [`MAX_EVENTS`]). [`super::tidy`] limits the age, even without new entries.
const PRUNE_EVERY_INSERTS: i64 = 1_000;

/// Highest event id at the last cleanup (process-wide; there is exactly one production DB).
static LAST_PRUNE_ID: AtomicI64 = AtomicI64::new(0);

/// Is a cleanup due? An id smaller than at the last run (another or new DB) also counts as due.
fn prune_due(last_id: i64, id: i64) -> bool {
    id.saturating_sub(last_id) >= PRUNE_EVERY_INSERTS || id < last_id
}

/// Deletes all but the newest `max_rows` events; returns the number of deleted rows.
pub(super) fn prune_count(conn: &Connection, max_rows: i64) -> DbResult<usize> {
    // Everything up to and including the id of the (max_rows+1)-newest entry. If there are
    // not that many, the subquery yields NULL and nothing is deleted.
    conn.execute(
        "DELETE FROM events WHERE id <= \
         (SELECT id FROM events ORDER BY id DESC LIMIT 1 OFFSET ?1)",
        params![max_rows],
    )
}

/// Cleans up if [`prune_due`]; errors are logged, never propagated.
fn maybe_prune_events(conn: &Connection, id: i64) {
    if !prune_due(LAST_PRUNE_ID.load(Ordering::Relaxed), id) {
        return;
    }
    LAST_PRUNE_ID.store(id, Ordering::Relaxed);
    match prune_count(conn, MAX_EVENTS) {
        Ok(0) => {}
        Ok(n) => tracing::info!(deleted = n, "event log pruned"),
        Err(e) => tracing::warn!(error = %e, "pruning the event log failed"),
    }
}

/// Writes an event with an explicit timestamp and reports an insert error to the caller. For
/// paths where the sender must know whether the event was stored (ingest
/// `POST /api/v1/events`).
///
/// The row count is checked every [`PRUNE_EVERY_INSERTS`] events, not on every insert: that
/// would amplify writes, and the shared DB lock holds up all controls.
#[allow(clippy::too_many_arguments)]
pub fn try_log_event_at(
    db: &Db,
    ts: i64,
    actor: &str,
    category: &str,
    action: &str,
    detail: Option<&str>,
    result: Option<&str>,
    source: &str,
) -> DbResult<()> {
    let conn = db.lock();
    conn.execute(
        "INSERT INTO events(ts,actor,category,action,detail,result,source) \
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![ts, actor, category, action, detail, result, source],
    )?;
    maybe_prune_events(&conn, conn.last_insert_rowid());
    Ok(())
}

/// Like [`try_log_event_at`], but errors are only logged: PiDash's own audit entries run
/// alongside the controls and must not disturb them when they fail.
#[allow(clippy::too_many_arguments)]
pub fn log_event_at(
    db: &Db,
    ts: i64,
    actor: &str,
    category: &str,
    action: &str,
    detail: Option<&str>,
    result: Option<&str>,
    source: &str,
) {
    if let Err(e) = try_log_event_at(db, ts, actor, category, action, detail, result, source) {
        tracing::error!(error = %e, category, action, "DB log_event");
    }
}

/// Volume change on the speaker. If it follows one by the same actor within 5 s, it replaces
/// that one: dragging the slider is one action, not twenty.
pub fn log_volume(db: &Db, actor: &str, detail: &str) {
    const ACTION: &str = "bt_volume";
    let ts = now();
    // Update the same row instead of deleting and inserting: one commit.
    let changed = db.lock().execute(
        "UPDATE events SET ts=?3, detail=?4 WHERE id=(SELECT MAX(id) FROM events) \
         AND actor=?1 AND action=?2 AND ts>=?3-5",
        params![actor, ACTION, ts, detail],
    );
    match changed {
        Ok(1) => {}
        Ok(_) => log_event(db, actor, "audio", ACTION, Some(detail), None, "snapserver"),
        Err(e) => tracing::error!(error = %e, "DB log_volume"),
    }
}

/// Like [`log_event_at`], but with the current time (PiDash's own events).
pub fn log_event(
    db: &Db,
    actor: &str,
    category: &str,
    action: &str,
    detail: Option<&str>,
    result: Option<&str>,
    source: &str,
) {
    log_event_at(db, now(), actor, category, action, detail, result, source);
}

/// SQL and bind values of the history query. Separate so that the test checks the query plan
/// (index use) of exactly this statement.
fn events_query(
    limit: i64,
    category: Option<&str>,
    actor: Option<&str>,
) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let mut conds: Vec<&str> = Vec::new();
    let mut binds: Vec<Value> = Vec::new();
    if let Some(c) = category {
        conds.push("category=?");
        binds.push(Value::Text(c.to_string()));
    }
    if let Some(a) = actor {
        conds.push("actor=?");
        binds.push(Value::Text(a.to_string()));
    }
    let where_clause = if conds.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", conds.join(" AND "))
    };
    binds.push(Value::Integer(limit.max(1)));
    let sql = format!(
        "SELECT id,ts,actor,category,action,detail,result,source \
         FROM events{where_clause} ORDER BY id DESC LIMIT ?"
    );
    (sql, binds)
}

/// Newest events first, optionally filtered by `category`/`actor` (callers validate the values
/// against their allowlist). DB errors are propagated.
pub fn try_list_events(
    db: &Db,
    limit: i64,
    category: Option<&str>,
    actor: Option<&str>,
) -> DbResult<Vec<Event>> {
    let conn = db.lock();
    let (sql, binds) = events_query(limit, category, actor);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(binds.iter()), row_to_event)?;
    rows.collect()
}

/// Short form of [`try_list_events`] for tests.
#[cfg(test)]
pub fn list_events(db: &Db, limit: i64, category: Option<&str>, actor: Option<&str>) -> Vec<Event> {
    try_list_events(db, limit, category, actor).expect("list_events")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::mem;

    #[test]
    fn events_are_logged_and_filtered() {
        let db = mem();
        assert!(list_events(&db, 50, None, None).is_empty());
        log_event(
            &db,
            "manual",
            "light",
            "on",
            Some("Office"),
            Some("ON"),
            "intern",
        );
        log_event(
            &db,
            "routine",
            "desk",
            "move",
            Some("stand 1200"),
            Some("ok"),
            "ingest",
        );
        log_event(
            &db,
            "external",
            "audio",
            "bt",
            Some("40%"),
            None,
            "snapserver",
        );

        // Newest first.
        let all = list_events(&db, 50, None, None);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].category, "audio");
        assert_eq!(all[2].category, "light");

        // Filter by category and actor.
        let desk = list_events(&db, 50, Some("desk"), None);
        assert_eq!(desk.len(), 1);
        assert_eq!(desk[0].actor, "routine");
        assert_eq!(desk[0].detail.as_deref(), Some("stand 1200"));
        assert_eq!(list_events(&db, 50, None, Some("manual")).len(), 1);
        assert!(list_events(&db, 50, Some("sensor"), None).is_empty());

        // The limit applies.
        assert_eq!(list_events(&db, 2, None, None).len(), 2);
    }

    #[test]
    fn dragging_the_volume_is_one_entry_under_the_current_name() {
        let db = mem();
        log_volume(&db, "manual", "40%");
        log_volume(&db, "manual", "45%");
        log_volume(&db, "external", "50%");
        let rows: Vec<_> = list_events(&db, 50, None, None)
            .into_iter()
            .map(|e| (e.action, e.actor, e.detail.unwrap()))
            .collect();
        let row = |actor: &str, detail: &str| ("bt_volume".into(), actor.into(), detail.into());
        assert_eq!(rows, [row("external", "50%"), row("manual", "45%")]);
    }

    // ---------- Retention and index ----------

    fn ev_at(db: &Db, ts: i64, cat: &str, actor: &str) {
        log_event_at(db, ts, actor, cat, "x", None, None, "intern");
    }

    /// Direct insert without `log_event_at` (and its process-wide automatic pruning).
    fn raw_event(db: &Db, ts: i64) {
        db.lock()
            .execute(
                "INSERT INTO events(ts,actor,category,action,source) \
                 VALUES(?1,'manual','light','x','intern')",
                params![ts],
            )
            .unwrap();
    }

    #[test]
    fn prune_count_keeps_the_newest() {
        let db = mem();
        for i in 0..5 {
            raw_event(&db, i);
        }
        let conn = db.lock();
        assert_eq!(prune_count(&conn, 5).unwrap(), 0);
        assert_eq!(prune_count(&conn, 3).unwrap(), 2);
        let min_id: i64 = conn
            .query_row("SELECT MIN(id) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(min_id, 3, "the newest remain");
    }

    #[test]
    fn prune_is_due_by_count() {
        assert!(!prune_due(100, 100 + PRUNE_EVERY_INSERTS - 1));
        assert!(prune_due(100, 100 + PRUNE_EVERY_INSERTS));
        assert!(prune_due(100, 5), "other or new DB (smaller id)");
    }

    fn plan(db: &Db, category: Option<&str>, actor: Option<&str>) -> String {
        let (sql, binds) = events_query(10, category, actor);
        let conn = db.lock();
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let rows: Vec<String> = stmt
            .query_map(rusqlite::params_from_iter(binds.iter()), |r| {
                r.get::<_, String>("detail")
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        rows.join(" | ")
    }

    #[test]
    fn history_filters_use_an_index_without_sorting() {
        let db = mem();
        for i in 0..50 {
            ev_at(&db, i, if i % 2 == 0 { "light" } else { "desk" }, "manual");
        }
        let p = plan(&db, Some("light"), None);
        assert!(p.contains("idx_events_category_id"), "plan: {p}");
        assert!(!p.contains("TEMP B-TREE"), "plan: {p}");
        let p = plan(&db, None, Some("manual"));
        assert!(p.contains("idx_events_actor_id"), "plan: {p}");
        assert!(!p.contains("TEMP B-TREE"), "plan: {p}");
        // Both filters: one of the two indexes, no sorting.
        let p = plan(&db, Some("light"), Some("manual"));
        assert!(p.contains("idx_events_"), "plan: {p}");
        assert!(!p.contains("TEMP B-TREE"), "plan: {p}");
        assert!(!p.contains("SCAN events"), "plan: {p}");
    }
}
