//! Self-repair: what had to be repaired at startup (settings from the last good copy, database
//! from a backup, …), as notices for the user.
//!
//! **Interface for other modules:** [`notices`] returns the open notices (cheap: from memory; it
//! writes once when a notice gets its time or expires). They are also stored in the database
//! (`kv`), so another restart does not lose them, and expire after [`KEEP_SECS`], counted by a
//! clock that is right.

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::clock_trust;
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
    /// The clock was not known to be right at `at`: a device without a battery starts in the
    /// past. The time counts from the moment the clock is right ([`Notices::settle`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unsure: bool,
}

impl Notice {
    pub fn new(id: &str, level: Level, text: impl Into<String>, hint: Option<&str>) -> Self {
        Self {
            id: id.into(),
            level,
            text: text.into(),
            hint: hint.map(Into::into),
            at: db::now(),
            unsure: !clock_trust::clock_state().plays(),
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
    fn attach(&mut self, db: &Db) {
        let old: Vec<Notice> = db::kv_get(db, KV_KEY)
            .and_then(|js| serde_json::from_str(&js).ok())
            .unwrap_or_default();
        for n in old {
            if !self.list.iter().any(|x| x.id == n.id) {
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

    /// Once the clock is right: gives the notices without a certain time the current one and
    /// removes the expired ones.
    fn settle(&mut self, now: i64) {
        let before = self.list.clone();
        for n in &mut self.list {
            if n.unsure || n.at > now {
                (n.at, n.unsure) = (now, false);
            }
        }
        self.list.retain(|n| now - n.at < KEEP_SECS);
        if self.list != before {
            self.store();
        }
    }
}

static NOTICES: Mutex<Notices> = Mutex::new(Notices {
    list: Vec::new(),
    db: None,
});

/// Open notices (for `GET /api/v1/problems`). Reads from memory; writes to the database once when a
/// notice gets its time or expires ([`Notices::settle`]).
pub fn notices() -> Vec<Notice> {
    let mut open = NOTICES.lock();
    if clock_trust::clock_state().plays() {
        open.settle(db::now());
    }
    let shown = |n: &Notice| Notice {
        unsure: false, // only for the storage
        ..n.clone()
    };
    open.list.iter().map(shown).collect()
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
    NOTICES.lock().attach(db);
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
            unsure: false,
            ..Notice::new(id, Level::Warn, text, None)
        }
    }

    #[test]
    fn notices_survive_the_next_start_and_expire() {
        let db = open_in_memory();
        let mut a = Notices::default();
        a.report(n("db", "old", 100));
        a.attach(&db);
        a.report(n("db", "new", 200));

        let mut b = Notices::default();
        b.report(n("settings", "x", 300));
        b.attach(&db);
        b.settle(300);
        let texts = |n: &Notices| n.list.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&b), ["x", "new"]);
        b.settle(200 + KEEP_SECS);
        assert_eq!(texts(&b), ["x"], "old notice gone");
        let mut c = Notices::default();
        c.attach(&db);
        assert_eq!(texts(&c), ["x"], "for good");

        b.clear("settings");
        let mut d = Notices::default();
        d.attach(&db);
        assert!(d.list.is_empty());
    }

    /// The repair happened right after the start, with the clock in 1970 or in the far future. The
    /// week begins when the clock is right, also after another start.
    #[test]
    fn a_wrong_clock_does_not_hide_a_notice() {
        const TODAY: i64 = 1_800_000_000;
        for wrong in [0, 2 * TODAY] {
            let db = open_in_memory();
            let mut a = Notices::default();
            a.report(Notice {
                unsure: true,
                ..n("db", "repaired", wrong)
            });
            a.attach(&db);
            let mut b = Notices::default();
            b.attach(&db);
            assert_eq!(b.list.len(), 1);
            b.settle(TODAY);
            assert_eq!(b.list[0].at, TODAY);
            b.settle(TODAY + KEEP_SECS - 1);
            assert_eq!(b.list.len(), 1);
            b.settle(TODAY + KEEP_SECS);
            assert!(b.list.is_empty());
        }
    }
}
