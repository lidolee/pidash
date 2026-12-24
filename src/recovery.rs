//! Self-repair: what had to be repaired at startup (settings from the last good copy, database
//! from a backup, …), as notices for the user.
//!
//! **Interface for other modules:** [`notices`] returns the open notices (cheap: memory only).
//! They are also stored in the database (`kv`), so another restart does not lose them, and
//! expire after [`KEEP_SECS`].

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::db::{self, Db};

/// kv key of the stored notices (never part of a backup file).
pub const KV_KEY: &str = "recovery_notes";
/// How long a notice stays visible.
const KEEP_SECS: i64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Something does not work or works wrongly; the user has to act.
    Error,
    /// Repaired; the user should know about it.
    Warn,
}

/// A notice. There is at most one per `id` (the newest counts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub id: String,
    pub level: Level,
    pub text: String,
    pub hint: Option<String>,
    /// Epoch seconds.
    pub at: i64,
}

impl Notice {
    pub fn new(id: &str, level: Level, text: impl Into<String>, hint: Option<&str>) -> Self {
        Self {
            id: id.into(),
            level,
            text: text.into(),
            hint: hint.map(Into::into),
            at: db::now(),
        }
    }
}

/// A notice is written at start-up, before it is known what this device announces, and it stays
/// stored. These sentences name the prayer times; the second one is for a device without them.
/// The notice of the temporary database is not here: on it, every feature is on.
const PLAIN: [(&str, &str); 5] = [
    (
        "The settings were damaged and could not be repaired. \
         PiDash is using its built-in settings, so prayer times may be for the wrong place.",
        "The settings were damaged and could not be repaired. \
         PiDash is using its built-in settings, so the location may be wrong.",
    ),
    (
        "Open Settings > Prayer Times, check location and prayer times, and save.",
        "Open Settings > Location, check the location, and save.",
    ),
    (
        "Please check once that location and prayer times are right.",
        "Please check once that the location is right.",
    ),
    (
        "The database cannot be opened right now. Prayer times work, but playlists are missing, \
         changes are not saved, and nobody can sign in.",
        "The database cannot be opened right now. Playlists are missing, changes are not saved, \
         and nobody can sign in.",
    ),
    (
        "The database was damaged or missing and there was no usable backup. \
         PiDash started with an empty one: prayer times work, but playlists and paired \
         devices are gone, and so is your account.",
        "The database was damaged or missing and there was no usable backup. \
         PiDash started with an empty one: playlists and paired devices are gone, and so is \
         your account.",
    ),
];

impl Notice {
    /// The same notice for a device without prayer times.
    pub(crate) fn plain(mut self) -> Self {
        let plain = |text: &mut String| {
            if let Some((_, without)) = PLAIN.iter().find(|(with, _)| with == text) {
                *text = without.to_string();
            }
        };
        plain(&mut self.text);
        if let Some(hint) = &mut self.hint {
            plain(hint);
        }
        self
    }
}

#[derive(Default)]
struct Notices {
    list: Vec<Notice>,
    db: Option<Db>,
}

impl Notices {
    fn report(&mut self, n: Notice) {
        self.list.retain(|x| x.id != n.id);
        self.list.push(n);
        self.store();
    }

    fn clear(&mut self, id: &str) {
        let before = self.list.len();
        self.list.retain(|x| x.id != id);
        if self.list.len() != before {
            self.store();
        }
    }

    /// Stores notices in the database from now on. Notices stored earlier are added; those of
    /// this start take precedence.
    fn attach(&mut self, db: &Db, now: i64) {
        let old: Vec<Notice> = db::kv_get(db, KV_KEY)
            .and_then(|js| serde_json::from_str(&js).ok())
            .unwrap_or_default();
        for n in old {
            if now - n.at < KEEP_SECS && !self.list.iter().any(|x| x.id == n.id) {
                self.list.push(n);
            }
        }
        self.db = Some(db.clone());
        self.store();
    }

    fn store(&self) {
        let Some(db) = &self.db else { return };
        match serde_json::to_string(&self.list) {
            Ok(js) if self.list.is_empty() && db::kv_get(db, KV_KEY).is_none() => drop(js),
            Ok(js) => db::kv_set(db, KV_KEY, &js),
            Err(e) => tracing::warn!(error = %e, "repair notices not stored"),
        }
    }

    fn current(&self, now: i64) -> Vec<Notice> {
        self.list
            .iter()
            .filter(|n| now - n.at < KEEP_SECS)
            .cloned()
            .collect()
    }
}

static NOTICES: Mutex<Notices> = Mutex::new(Notices {
    list: Vec::new(),
    db: None,
});

/// Open notices (for `GET /api/v1/problems`). Only reads memory.
pub fn notices() -> Vec<Notice> {
    NOTICES.lock().current(db::now())
}

pub fn report(n: Notice) {
    NOTICES.lock().report(n);
}

/// Notice resolved (e.g. settings saved again).
pub fn clear(id: &str) {
    NOTICES.lock().clear(id);
}

/// Call after opening the database (see [`Notices::attach`]).
pub fn attach(db: &Db) {
    NOTICES.lock().attach(db, db::now());
}

/// The notice for a device without prayer times says nothing about them and has a translation.
#[cfg(test)]
pub(crate) fn assert_plain(n: Notice) {
    let plain = n.clone().plain();
    let texts = |n: &Notice| [Some(n.text.clone()), n.hint.clone()];
    for (with, without) in texts(&n).into_iter().zip(texts(&plain)) {
        let (Some(with), Some(without)) = (with, without) else {
            continue;
        };
        let names = |t: &str| t.to_lowercase().contains("prayer");
        assert!(!names(&without), "{without}");
        assert_eq!(with != without, names(&with), "{with}");
        assert!(crate::i18n::find(&with).is_some(), "{with}");
        assert!(crate::i18n::find(&without).is_some(), "{without}");
    }
    assert_eq!((&plain.id, &plain.level, plain.at), (&n.id, &n.level, n.at));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::open_in_memory;

    #[test]
    fn a_notice_that_names_no_prayer_times_stays_as_it_is() {
        let n = Notice::new("x", Level::Warn, "Repaired.", Some("Check it."));
        assert_eq!(n.clone().plain(), n);
    }

    fn n(id: &str, text: &str, at: i64) -> Notice {
        Notice {
            at,
            ..Notice::new(id, Level::Warn, text, None)
        }
    }

    #[test]
    fn notices_survive_the_next_start_and_expire() {
        let db = open_in_memory();
        let mut a = Notices::default();
        a.report(n("db", "old", 100));
        a.attach(&db, 100);
        a.report(n("db", "new", 200));

        let mut b = Notices::default();
        b.report(n("settings", "x", 300));
        b.attach(&db, 300);
        let texts: Vec<_> = b.current(300).into_iter().map(|n| n.text).collect();
        assert_eq!(texts, ["x", "new"]);
        assert_eq!(b.current(200 + KEEP_SECS).len(), 1, "old notice gone");

        b.clear("settings");
        b.clear("db");
        let mut c = Notices::default();
        c.attach(&db, 300);
        assert!(c.current(300).is_empty());
    }
}
