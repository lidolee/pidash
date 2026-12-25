//! What is set up in this household: the single source for what the UI shows and what can be
//! "offline" at all. Anything not set up is invisible.
//!
//! The lights daemon reports the hubs (only it has access to their keys); the last known state is
//! kept here, so an outage shows as an outage. The desk counts from the first report of its
//! routine, the speaker from its first connection until it is removed, displays while their list is not empty, and
//! Sunrise TV is switched on by a person.

use serde::{Deserialize, Serialize};

use crate::db::{self, Db};
use crate::lights::{self, LightError};
use crate::AppState;

const KV: &str = "setup";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Setup {
    pub desk: bool,
    pub displays: bool,
    pub hue: bool,
    pub ikea: bool,
    pub speaker: bool,
    pub sunrise: bool,
}

impl Setup {
    pub fn lights(self) -> bool {
        self.ikea || self.hue
    }

    /// Without the devices of plugins that are `off` (ids separated by spaces). What is stored
    /// stays, so they are back when the plugin is switched on again.
    pub fn without(self, off: &str) -> Self {
        let Ok(serde_json::Value::Object(mut all)) = serde_json::to_value(self) else {
            return self;
        };
        off.split(' ').for_each(|id| drop(all.remove(id)));
        serde_json::from_value(all.into()).unwrap_or(self)
    }

    /// Can a device be added by hand while the plugins `off` are off? The desk and the speaker
    /// are not among them: they report by themselves.
    pub fn can_add(off: &str) -> bool {
        let by_hand = Setup {
            displays: true,
            hue: true,
            ikea: true,
            sunrise: true,
            ..Setup::default()
        };
        by_hand.without(off) != Setup::default()
    }
}

pub fn get(db: &Db) -> Setup {
    let read = remember_already_used(db).and_then(|()| db::try_kv_get(db, KV));
    match read {
        Ok(raw) => parse(raw),
        Err(e) => {
            tracing::error!(error = %e, "cannot read the configured devices");
            Setup::default()
        }
    }
}

/// Changes the state; only writes if it is different. If it cannot be read, nothing is written:
/// a value without the other devices would make them disappear.
pub fn update(db: &Db, f: impl FnOnce(&mut Setup)) -> Setup {
    let mut new = Setup::default();
    let done = remember_already_used(db).and_then(|()| {
        db::try_kv_update(db, KV, |old| {
            new = parse(old);
            f(&mut new);
            entry(new)
        })
    });
    if let Err(e) = done {
        tracing::error!(error = %e, "cannot change the configured devices");
        return get(db);
    }
    new
}

fn parse(raw: Option<String>) -> Setup {
    let Some(raw) = raw else {
        return Setup::default();
    };
    serde_json::from_str(&raw).unwrap_or_else(|e| {
        tracing::error!(error = %e, "the configured devices are not readable, starting over");
        Setup::default()
    })
}

fn entry(s: Setup) -> Vec<(String, String)> {
    let raw = serde_json::to_string(&s).ok();
    raw.map(|raw| (KV.to_string(), raw)).into_iter().collect()
}

/// First start with this version: whoever already uses something keeps it.
fn remember_already_used(db: &Db) -> db::DbResult<()> {
    if db::try_kv_get(db, KV)?.is_some() {
        return Ok(());
    }
    // Looked up before the write lock; somebody else may have stored a state meanwhile.
    let found = already_used(db);
    db::try_kv_update(db, KV, |old| match old {
        Some(_) => Vec::new(),
        None => entry(found),
    })
}

/// Asks the lights daemon which hubs are paired.
pub async fn refresh(state: &AppState) -> Setup {
    note_hubs(&state.db, lights::setup(state).await)
}

fn note_hubs(db: &Db, reply: Result<String, LightError>) -> Setup {
    #[derive(Deserialize)]
    struct Hubs {
        ikea: bool,
        hue: bool,
    }
    match reply {
        Ok(json) => match serde_json::from_str::<Hubs>(&json) {
            Ok(h) => update(db, |s| (s.ikea, s.hue) = (h.ikea, h.hue)),
            Err(_) => get(db),
        },
        // Daemon from before the update; it only ran with an IKEA hub.
        Err(LightError::Daemon(m)) if m.contains("unknown cmd") => update(db, |s| s.ikea = true),
        Err(_) => get(db),
    }
}

/// Traces from the time when everything was always visible.
fn already_used(db: &Db) -> Setup {
    let json = |key| {
        db::kv_get(db, key).and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
    };
    let events = |category| db::try_list_events(db, 200, Some(category), None).unwrap_or_default();
    let has = |v: &serde_json::Value, key: &str| v.get(key).is_some_and(|x| !x.is_null());
    Setup {
        desk: db::kv_get(db, "desk.pause_until").is_some()
            || events("desk").iter().any(|e| e.actor == "routine"),
        displays: false,
        hue: false,
        ikea: db::kv_get(db, "climate_rooms").is_some()
            || events("light")
                .iter()
                .any(|e| !matches!(e.result.as_deref(), Some("error" | "daemon n/a") | None)),
        // "played" used to mean: over the connected speaker.
        speaker: json("adhan_last").is_some_and(|v| v["outcome"] == "played"),
        sunrise: json("sunrise_channels")
            .is_some_and(|v| v.as_array().is_some_and(|l| !l.is_empty()))
            || json("sunrise-state").is_some_and(|v| has(&v, "open") || has(&v["shared"], "path")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_device_has_nothing() {
        let db = db::open_in_memory();
        // The service stores its state even if nobody ever opened Sunrise TV.
        db::kv_set(
            &db,
            "sunrise-state",
            r#"{"boot":"x","open":null,"shared":{"rev":0,"path":null,"paused":false,"pos":null,"at":0,"failed":false},"volume":null,"resume":null}"#,
        );
        db::log_event(
            &db,
            "manual",
            "light",
            "on",
            None,
            Some("daemon n/a"),
            "intern",
        );
        db::log_event(
            &db,
            "manual",
            "desk",
            "test_trigger",
            None,
            Some("requested"),
            "intern",
        );
        db::kv_set(&db, "adhan_last", r#"{"outcome":{"failed":"speaker"}}"#);
        assert_eq!(get(&db), Setup::default());
    }

    #[test]
    fn whatever_is_already_used_is_kept() {
        type Case = (fn(&Db), fn(&mut Setup));
        let cases: [Case; 7] = [
            (
                |d| db::kv_set(d, "climate_rooms", r#"{"192.0.2.7":"Den"}"#),
                |s| s.ikea = true,
            ),
            (
                |d| {
                    db::log_event(
                        d,
                        "manual",
                        "light",
                        "on",
                        Some("den"),
                        Some("ON"),
                        "intern",
                    )
                },
                |s| s.ikea = true,
            ),
            (
                |d| db::kv_set(d, "desk.pause_until", "0"),
                |s| s.desk = true,
            ),
            (
                |d| db::log_event(d, "routine", "desk", "up", None, Some("ok"), "ingest"),
                |s| s.desk = true,
            ),
            (
                |d| {
                    db::kv_set(
                        d,
                        "sunrise_channels",
                        r#"[{"id":"1","name":"A","number":1}]"#,
                    )
                },
                |s| s.sunrise = true,
            ),
            (
                |d| {
                    db::kv_set(
                        d,
                        "sunrise-state",
                        r#"{"open":null,"shared":{"path":"/tv/1"}}"#,
                    )
                },
                |s| s.sunrise = true,
            ),
            (
                |d| db::kv_set(d, "adhan_last", r#"{"outcome":"played"}"#),
                |s| s.speaker = true,
            ),
        ];
        for (n, (before, want)) in cases.into_iter().enumerate() {
            let db = db::open_in_memory();
            before(&db);
            let mut expected = Setup::default();
            want(&mut expected);
            assert_eq!(get(&db), expected, "{n}");
            assert_eq!(get(&db), expected, "{n}: remembered");
        }
    }

    #[test]
    fn detection_runs_only_once() {
        let db = db::open_in_memory();
        assert_eq!(get(&db), Setup::default());
        db::kv_set(&db, "desk.pause_until", "0");
        assert!(!get(&db).desk, "traces only count on the first start");
        assert!(update(&db, |s| s.sunrise = true).sunrise);
        assert!(get(&db).sunrise);
    }

    /// Whoever reports at the same moment is not forgotten.
    #[test]
    fn changes_at_the_same_time_are_all_kept() {
        let db = db::open_in_memory();
        for _ in 0..50 {
            update(&db, |s| *s = Setup::default());
            std::thread::scope(|t| {
                t.spawn(|| update(&db, |s| s.hue = true));
                t.spawn(|| update(&db, |s| s.speaker = true));
                t.spawn(|| update(&db, |s| s.displays = true));
            });
            let s = get(&db);
            assert!(s.hue && s.speaker && s.displays, "{s:?}");
        }
    }

    /// A failed read is not "nothing is set up": what is stored stays.
    #[test]
    fn an_unreadable_state_is_not_overwritten() {
        let db = db::open_in_memory();
        update(&db, |s| s.desk = true);
        let store_as = |kind: &str| {
            let sql = format!("UPDATE kv SET value=CAST(value AS {kind})");
            db.lock().execute_batch(&sql).unwrap();
        };
        store_as("BLOB");
        update(&db, |s| s.hue = true);
        store_as("TEXT");
        let s = get(&db);
        assert!(s.desk && !s.hue, "{s:?}");
        // One that is damaged is replaced by what is reported from now on.
        db::kv_set(&db, KV, "{");
        assert!(update(&db, |s| s.ikea = true).ikea);
        assert!(get(&db).ikea);
    }

    #[test]
    fn daemon_reports_hubs_and_an_outage_changes_nothing() {
        let db = db::open_in_memory();
        let down = || Err(LightError::Unreachable);
        assert!(!note_hubs(&db, down()).lights());
        let s = note_hubs(&db, Ok(r#"{"ikea":false,"hue":true}"#.into()));
        assert_eq!((s.ikea, s.hue, s.lights()), (false, true, true));
        assert!(note_hubs(&db, down()).hue);
        assert!(note_hubs(&db, Ok("[]".into())).hue);
        assert!(!note_hubs(&db, Ok(r#"{"ikea":false,"hue":false}"#.into())).lights());
        let old = LightError::Daemon("ERR: unknown cmd setup".into());
        assert!(
            note_hubs(&db, Err(old)).ikea,
            "daemon from before the update"
        );
    }
}
