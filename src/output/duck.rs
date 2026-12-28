//! Speaker volume for announcements (adhan/salawat/Friday): while one plays, the speaker of the
//! device is at [`DUCK_PERCENT`] and **not muted**; afterwards exactly what the user had set before
//! applies again. Further speakers of the output ([`Output::more`]) follow after the first, each
//! on its own.
//!
//! The audio engine sends `true` while a real event is running (repeated every 60 s as a
//! **heartbeat**) and `false` at the end of the sequence.
//!
//! Robustness:
//! - The remembered level is stored in kv BEFORE anything is changed and deleted only after it has
//!   been restored. After a crash or restart in the middle, it is restored as soon as the speaker
//!   is reachable.
//! - Every failed step (speaker or its service gone) is repeated every [`RETRY`], in both
//!   directions.
//! - **Dead man's switch:** if the heartbeat stays away for [`DEADMAN`], the level is restored.
//! - If the user changes the volume by hand meanwhile, that choice wins ([`after_duck`]).
//! - An output that stores the level of its speaker never takes ours for the user's ([`holds`]),
//!   and a speaker that appears during an announcement is heard ([`playing`]), unless the user
//!   chose another level during it ([`returns_to`]).
//! - Whether an announcement plays, only the engine of this run knows: the mark of the last run
//!   is cleared before anyone looks at the speaker ([`none_plays`]).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, MissedTickBehavior};

use super::{Level, Output};
use crate::db::{self, Db};

/// Speaker volume (%) during a prayer sound.
pub const DUCK_PERCENT: u8 = 70;
/// Without a heartbeat the level is restored after this time.
const DEADMAN: Duration = Duration::from_secs(300);
/// Interval between retries. Short, so that a muted speaker does not swallow half of the adhan.
const RETRY: Duration = Duration::from_secs(5);

const KV_ACTIVE: &str = "btduck_active";
const KV_PREV: &str = "btduck_prev";
const KV_PREV_MUTED: &str = "btduck_prev_muted";
/// `1` while the engine says that an announcement is running. Only for the first speaker.
const KV_PLAYING: &str = "btduck_playing";

/// Our level during the event.
pub(crate) const DUCKED: Level = Level {
    percent: DUCK_PERCENT,
    muted: false,
};

fn on(db: &Db, key: &str) -> bool {
    db::kv_get(db, key).as_deref() == Some("1")
}

/// Does a running announcement have the first speaker at its level? One that appears now must
/// get [`DUCKED`], whatever level is its own. Not before the level to return to is stored: until
/// then a speaker that appears gets its own level, and that is the one remembered here.
pub(crate) fn playing(db: &Db) -> bool {
    on(db, KV_PLAYING) && on(db, KV_ACTIVE)
}

/// No announcement plays: the engine of this run has not started yet. Whoever gives the first
/// speaker a level at start says so before, because the mark may be left from a run that ended
/// in the middle of an announcement. What that run still owes the user ([`KV_ACTIVE`]) stays.
pub(crate) fn none_plays(db: &Db) {
    if on(db, KV_PLAYING) {
        db::kv_set_durable(db, KV_PLAYING, "0");
    }
}

/// The level that is restored after the announcement, for the speaker `id`.
fn remembered(db: &Db, id: &str) -> Option<Level> {
    let get = |k| db::kv_get(db, &key(k, id));
    if get(KV_ACTIVE).as_deref() != Some("1") {
        return None;
    }
    Some(Level {
        percent: get(KV_PREV)?.parse().ok()?,
        muted: get(KV_PREV_MUTED).as_deref() == Some("1"),
    })
}

/// Is `level` the one the first speaker returns to after the announcement? An output that stores
/// the user's level asks with it: a different one was chosen during the announcement, and that
/// choice also holds on a speaker that appears now.
pub(crate) fn returns_to(db: &Db, level: Level) -> bool {
    remembered(db, "") == Some(level)
}

/// Does an announcement have the first speaker? While it runs, and afterwards until the level
/// from before is back, nobody else gives that speaker a level that the user did not ask for.
pub(crate) fn busy(db: &Db) -> bool {
    on(db, KV_PLAYING) || on(db, KV_ACTIVE)
}

/// Is `level` on the first speaker ours? Then it is not the user's and must not be remembered as
/// such: the level to return to is the one stored here.
pub(crate) fn holds(db: &Db, level: Level) -> bool {
    level == DUCKED && on(db, KV_ACTIVE)
}

/// Target level after the event. `None` = change nothing: the user changed the volume meanwhile. If
/// they only muted, it stays muted but the volume returns to the old value.
fn after_duck(current: Level, before: Level) -> Option<Level> {
    if current == DUCKED {
        Some(before)
    } else if current.percent == DUCK_PERCENT {
        Some(Level {
            muted: true,
            ..before
        })
    } else {
        None
    }
}

/// The speaker (seam for tests).
trait Speaker {
    fn get(&self) -> impl Future<Output = Option<Level>> + Send;
    /// See [`Output::owed`].
    fn owed(&self) -> Option<Level> {
        None
    }
    fn set(&self, level: Level) -> impl Future<Output = bool> + Send;
    /// The engine is this far ahead of what is heard.
    fn delay(&self) -> Duration {
        Duration::ZERO
    }
}

/// A speaker of the output; `first` = the one the volume control of the interface moves.
struct Out {
    output: Arc<dyn Output>,
    first: bool,
}

/// The level last set from here.
static OWN: parking_lot::Mutex<Option<(Level, Instant)>> = parking_lot::Mutex::new(None);

pub(crate) fn note(percent: u8, muted: bool) {
    *OWN.lock() = Some((Level { percent, muted }, Instant::now()));
}

/// Did the announcement just set this level? Then it does not belong in the history: the
/// announcement is already listed there, and "external" would be wrong.
pub fn caused(percent: u8, muted: bool) -> bool {
    OWN.lock()
        .is_some_and(|(l, at)| l == Level { percent, muted } && at.elapsed() < RETRY)
}

impl Speaker for Out {
    async fn get(&self) -> Option<Level> {
        self.output.level_now().await
    }
    fn owed(&self) -> Option<Level> {
        self.output.owed()
    }
    async fn set(&self, l: Level) -> bool {
        if self.first {
            // Beforehand: the output may report the change before it replies.
            note(l.percent, l.muted);
        }
        self.output.set_level(l).await
    }
    fn delay(&self) -> Duration {
        Duration::from_millis(self.output.delay_ms().try_into().unwrap_or_default())
    }
}

struct Duck<S> {
    db: Db,
    /// Id of a further speaker, empty for the first one.
    id: String,
    speaker: S,
    /// Is a prayer sound running?
    active: bool,
    /// Has the level already been changed for it?
    applied: bool,
    /// Level before the change; `Some` = still has to be restored.
    before: Option<Level>,
    /// Has the speaker not done as asked, and was that logged? One that is switched off would
    /// otherwise fill the log all day.
    failing: bool,
}

impl<S: Speaker> Duck<S> {
    /// Takes over a level that the last run did not restore.
    fn new(db: Db, id: &str, speaker: S) -> Self {
        let before = remembered(&db, id);
        // Whether one is running, only the engine of this run knows.
        if id.is_empty() {
            none_plays(&db);
        }
        Self {
            id: id.into(),
            speaker,
            active: false,
            applied: false,
            before,
            failing: false,
            db,
        }
    }

    /// Is a step still outstanding?
    fn pending(&self) -> bool {
        if self.active {
            !self.applied
        } else {
            self.before.is_some()
        }
    }

    async fn signal(&mut self, on: bool) {
        if self.id.is_empty() && self.active != on {
            // Not synced by itself: the durable write that follows covers it ([`Self::remember`],
            // or the end of what is owed), and after a power cut the mark is cleared before anyone
            // reads it ([`none_plays`]).
            db::kv_set(&self.db, KV_PLAYING, if on { "1" } else { "0" });
        }
        self.active = on;
        if !on {
            self.applied = false;
        }
        self.step().await;
    }

    /// Brings the speaker into the wanted state; whatever fails stays [`pending`](Self::pending).
    async fn step(&mut self) {
        if !self.pending() {
            return;
        }
        let Some(current) = self.speaker.get().await else {
            return self.failed("not reachable");
        };
        if self.active {
            // If a restore is still outstanding, the level remembered there is the real original,
            // not our own. And a level that the speaker is still owed is the one to return to,
            // not the one it happens to have.
            let before = self
                .before
                .and_then(|b| after_duck(current, b))
                .or_else(|| self.speaker.owed())
                .unwrap_or(current);
            self.remember(before);
            self.applied = self.speaker.set(DUCKED).await;
            match self.applied {
                true => self.failing = false,
                false => self.failed("could not set the prayer volume"),
            }
        } else if let Some(before) = self.before {
            let done = match after_duck(current, before) {
                Some(target) => self.speaker.set(target).await,
                None => true,
            };
            if done {
                self.before = None;
                self.failing = false;
                self.save(KV_ACTIVE, "0");
                tracing::info!(?before, ?current, "btduck: prayer over, volume restored");
            } else {
                self.failed("could not restore the volume");
            }
        }
    }

    /// Logs that the speaker did not do as asked, once until it does. A further speaker may be off.
    fn failed(&mut self, what: &str) {
        if self.fails_now() && self.id.is_empty() {
            tracing::warn!(active = self.active, "btduck: {what}, retrying");
        }
    }

    /// Notes a failure; `true` if everything worked before it.
    fn fails_now(&mut self) -> bool {
        !std::mem::replace(&mut self.failing, true)
    }

    /// Stores the level to return to before the speaker gets ours. Durable, since a power cut
    /// during a call must not lose it, and all of it in one transaction: one sync, and nobody
    /// reads half of it.
    fn remember(&mut self, l: Level) {
        self.before = Some(l);
        let [prev, muted, active] = [KV_PREV, KV_PREV_MUTED, KV_ACTIVE].map(|k| key(k, &self.id));
        let percent = l.percent.to_string();
        let writes = [
            (prev.as_str(), percent.as_str()),
            (muted.as_str(), if l.muted { "1" } else { "0" }),
            (active.as_str(), "1"),
        ];
        if let Err(e) = db::try_kv_set_all_durable(&self.db, &writes) {
            tracing::error!(error = %e, "btduck: could not store the level to return to");
        }
    }

    /// Durable: a power cut during a call must not lose the level to return to.
    fn save(&self, k: &str, value: &str) {
        db::kv_set_durable(&self.db, &key(k, &self.id), value);
    }
}

fn key(k: &str, id: &str) -> String {
    match id {
        "" => k.into(),
        id => format!("{k}:{id}"),
    }
}

/// All speakers of the device, the first one always first.
struct All<S> {
    first: Duck<S>,
    more: Vec<Duck<S>>,
}

impl<S: Speaker> All<S> {
    /// Syncs `more` with the list; new ones join a running prayer right away.
    fn follow(&mut self, ids: Vec<String>, make: impl Fn(&str) -> S) {
        self.more.retain(|d| ids.contains(&d.id));
        for id in ids {
            if !self.more.iter().any(|d| d.id == id) {
                let mut new = Duck::new(self.first.db.clone(), &id, make(&id));
                new.active = self.first.active;
                self.more.push(new);
            }
        }
    }

    fn pending(&self) -> bool {
        self.first.pending() || self.more.iter().any(Duck::pending)
    }

    async fn signal(&mut self, on: bool) {
        self.first.signal(on).await;
        for d in &mut self.more {
            d.signal(on).await;
        }
    }

    async fn step(&mut self) {
        self.first.step().await;
        for d in &mut self.more {
            d.step().await;
        }
    }
}

/// Runs forever: engine signals, retries and the dead man's switch.
pub async fn run(db: Db, rx: UnboundedReceiver<bool>, output: Arc<dyn Output>) {
    let first = Out {
        output: output.clone(),
        first: true,
    };
    let more = parking_lot::Mutex::new(Vec::new());
    let ids = |db: &Db| {
        *more.lock() = output.more(db);
        more.lock().iter().map(|(id, _)| id.clone()).collect()
    };
    let make = |id: &str| {
        let found = more.lock().iter().find(|(known, _)| known == id).cloned();
        let (_, output) = found.expect("asked for a speaker that was just listed");
        let first = false;
        Out { output, first }
    };
    run_with(db, rx, first, ids, make).await;
}

/// `ids`: the additional speakers right now; `make` reaches one of them.
async fn run_with<S: Speaker>(
    db: Db,
    mut rx: UnboundedReceiver<bool>,
    first: S,
    ids: impl Fn(&Db) -> Vec<String>,
    make: impl Fn(&str) -> S,
) {
    let follow = |duck: &mut All<S>| {
        let ids = ids(&duck.first.db);
        duck.follow(ids, &make);
    };
    let mut duck = All {
        first: Duck::new(db, "", first),
        more: Vec::new(),
    };
    follow(&mut duck);
    let mut retry = tokio::time::interval(RETRY);
    retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let deadman = tokio::time::sleep(DEADMAN);
    tokio::pin!(deadman);
    // The announcement is over for the engine, but its last second is still to be heard.
    let mut heard_until = None;
    loop {
        tokio::select! {
            sig = rx.recv() => match sig {
                Some(on) => {
                    deadman.as_mut().reset(Instant::now() + DEADMAN);
                    follow(&mut duck);
                    let delay = duck.first.speaker.delay();
                    let rest = !on && duck.first.active && !delay.is_zero();
                    heard_until = rest.then(|| Instant::now() + delay);
                    if heard_until.is_none() {
                        duck.signal(on).await;
                    }
                }
                // Engine gone: restore once; otherwise the next start repairs it.
                None => return duck.signal(false).await,
            },
            _ = tokio::time::sleep_until(heard_until.unwrap_or_else(Instant::now)),
                if heard_until.is_some() =>
            {
                heard_until = None;
                duck.signal(false).await;
            }
            _ = retry.tick(), if duck.pending() => duck.step().await,
            _ = &mut deadman, if duck.first.active => {
                tracing::warn!("btduck: no heartbeat from the engine, restoring the volume");
                duck.signal(false).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::Arc;

    fn l(percent: u8, muted: bool) -> Level {
        Level { percent, muted }
    }

    /// In-memory speaker: `get` and `set` can be disabled separately.
    #[derive(Clone)]
    struct Fake(Arc<Mutex<(Level, bool, bool)>>);

    impl Fake {
        fn new(level: Level) -> Self {
            Self(Arc::new(Mutex::new((level, true, true))))
        }
        fn level(&self) -> Level {
            self.0.lock().0
        }
        fn user_sets(&self, level: Level) {
            self.0.lock().0 = level;
        }
        fn works(&self, get: bool, set: bool) {
            let mut s = self.0.lock();
            (s.1, s.2) = (get, set);
        }
    }

    impl Speaker for Fake {
        async fn get(&self) -> Option<Level> {
            let s = self.0.lock();
            s.1.then_some(s.0)
        }
        async fn set(&self, level: Level) -> bool {
            let mut s = self.0.lock();
            if s.2 {
                s.0 = level;
            }
            s.2
        }
    }

    fn duck(level: Level) -> (Duck<Fake>, Fake, Db) {
        let (db, spk) = (db::open_in_memory(), Fake::new(level));
        (Duck::new(db.clone(), "", spk.clone()), spk, db)
    }

    #[tokio::test]
    async fn muted_becomes_audible_and_is_restored_exactly() {
        for before in [l(35, true), l(35, false), l(90, false), l(70, true)] {
            let (mut d, spk, _) = duck(before);
            d.signal(true).await;
            assert_eq!(spk.level(), DUCKED);
            d.signal(true).await; // Heartbeat
            d.signal(false).await;
            assert_eq!(spk.level(), before);
            assert!(!d.pending());
        }
    }

    /// Before the speaker gets the level of the call, the one to return to is on the disk: all
    /// its values in one transaction, which is one sync. The mark that a call plays is written
    /// before, the plain way, and that sync covers it.
    #[tokio::test]
    async fn the_level_to_return_to_costs_one_sync() {
        use crate::db::tests::{commits, levels, on_disk, watch_writes};
        const NORMAL: i64 = 1;
        const FULL: i64 = 2;
        let (dir, db) = on_disk();
        let spk = Fake::new(l(35, true));
        let mut d = Duck::new(db.clone(), "", spk.clone());
        watch_writes(&db);
        let before = commits(&dir);
        d.signal(true).await;
        assert_eq!(spk.level(), DUCKED);
        assert_eq!(remembered(&db, ""), Some(l(35, true)));
        assert_eq!(levels(&db), [NORMAL, FULL, FULL, FULL]);
        assert_eq!(
            commits(&dir),
            before + 2,
            "the mark, then one for the level"
        );
        d.signal(true).await; // Heartbeat
        assert_eq!(commits(&dir), before + 2, "nothing new to store");
        d.signal(false).await;
        assert_eq!(spk.level(), l(35, true));
        assert_eq!(
            levels(&db),
            [NORMAL, FULL],
            "the mark, then nothing is owed"
        );
    }

    #[tokio::test]
    async fn manual_change_during_the_prayer_stays() {
        for (hand, want) in [
            (l(40, false), l(40, false)),
            (l(0, false), l(0, false)),
            // Only muted: stays muted, volume as before.
            (l(70, true), l(35, true)),
        ] {
            let (mut d, spk, _) = duck(l(35, true));
            d.signal(true).await;
            spk.user_sets(hand);
            d.signal(true).await; // the heartbeat overwrites nothing
            assert_eq!(spk.level(), hand);
            d.signal(false).await;
            assert_eq!(spk.level(), want);
        }
    }

    #[tokio::test]
    async fn restart_during_the_prayer_restores_the_old_level() {
        let (mut d, spk, db) = duck(l(35, true));
        d.signal(true).await;
        drop(d);
        // The prayer continues after the restart: the original level stays 35/muted.
        let mut d = Duck::new(db.clone(), "", spk.clone());
        d.signal(true).await;
        assert_eq!(spk.level(), DUCKED);
        drop(d);
        // Second crash, the prayer is over by now, the speaker appears only later.
        let mut d = Duck::new(db.clone(), "", spk.clone());
        spk.works(false, false);
        d.step().await;
        assert!(d.pending());
        spk.works(true, true);
        d.step().await;
        assert_eq!(spk.level(), l(35, true));
        assert!(Duck::new(db, "", spk).before.is_none(), "cleaned up");
    }

    #[tokio::test]
    async fn manual_change_before_the_restart_is_not_overwritten() {
        let (mut d, spk, db) = duck(l(35, false));
        d.signal(true).await;
        drop(d);
        spk.user_sets(l(20, false));
        let mut d = Duck::new(db, "", spk.clone());
        d.step().await;
        assert_eq!(spk.level(), l(20, false));
        assert!(!d.pending());
    }

    #[tokio::test]
    async fn failed_steps_are_retried() {
        let (mut d, spk, _) = duck(l(35, true));
        for (get, set) in [(false, false), (true, false)] {
            spk.works(get, set);
            d.signal(true).await;
            assert!(d.pending(), "not audible yet");
        }
        spk.works(true, true);
        d.step().await;
        assert_eq!(spk.level(), DUCKED);
        for (get, set) in [(false, false), (true, false)] {
            spk.works(get, set);
            d.signal(false).await;
            assert!(d.pending(), "not restored yet");
        }
        spk.works(true, true);
        d.step().await;
        assert_eq!(spk.level(), l(35, true));
    }

    /// State stored by older versions has no "muted".
    #[tokio::test]
    async fn old_state_without_muted_is_read() {
        let (_, spk, db) = duck(DUCKED);
        db::kv_set(&db, KV_ACTIVE, "1");
        db::kv_set(&db, KV_PREV, "50");
        let mut d = Duck::new(db, "", spk.clone());
        d.step().await;
        assert_eq!(spk.level(), l(50, false));
    }

    /// A speaker that is still owed a level from the output in use before.
    struct Owing(Fake, Level);

    impl Speaker for Owing {
        fn get(&self) -> impl Future<Output = Option<Level>> + Send {
            self.0.get()
        }
        fn owed(&self) -> Option<Level> {
            Some(self.1)
        }
        fn set(&self, level: Level) -> impl Future<Output = bool> + Send {
            self.0.set(level)
        }
    }

    /// The call begins before the speaker got the level it is owed: afterwards that one, not
    /// the level the speaker happened to have. A change by hand during the call still wins.
    #[tokio::test]
    async fn a_call_returns_to_the_level_that_is_owed() {
        for (hand, want) in [(None, l(30, true)), (Some(l(40, false)), l(40, false))] {
            let (db, spk) = (db::open_in_memory(), Fake::new(l(100, false)));
            let mut d = Duck::new(db.clone(), "", Owing(spk.clone(), l(30, true)));
            d.signal(true).await;
            assert_eq!(spk.level(), DUCKED);
            assert_eq!(remembered(&db, ""), Some(l(30, true)));
            if let Some(hand) = hand {
                spk.user_sets(hand);
            }
            d.signal(false).await;
            assert_eq!(spk.level(), want);
            assert!(!d.pending());
        }
    }

    /// The first speaker gets exactly its level, no matter what the others do.
    #[tokio::test]
    async fn additional_speakers_follow_without_disturbing_the_first() {
        let (first, spk, db) = duck(l(35, true));
        let (kitchen, bath) = (Fake::new(l(20, false)), Fake::new(l(100, false)));
        let make = |id: &str| match id {
            "k" => kitchen.clone(),
            _ => bath.clone(),
        };
        let mut all = All {
            first,
            more: Vec::new(),
        };
        all.follow(vec!["k".into()], make);
        kitchen.works(false, false);
        all.signal(true).await;
        assert_eq!(spk.level(), DUCKED);
        assert!(!all.first.pending() && all.pending());
        // The kitchen is switched on, the bathroom joins in the middle of the prayer.
        kitchen.works(true, true);
        all.follow(vec!["k".into(), "b".into()], make);
        all.step().await;
        assert_eq!((kitchen.level(), bath.level()), (DUCKED, DUCKED));
        drop(all);

        // Restart: each gets its own old level back.
        let mut all = All {
            first: Duck::new(db, "", spk.clone()),
            more: Vec::new(),
        };
        all.follow(vec!["k".into(), "b".into()], make);
        all.step().await;
        assert_eq!(spk.level(), l(35, true));
        assert_eq!(kitchen.level(), l(20, false));
        assert_eq!(bath.level(), l(100, false));
        assert!(!all.pending());
    }

    use crate::output::local::tests::{Fake as PipeWire, BOX, MAC};
    use crate::output::Local;

    /// The local speaker of a household that had it at 30 %, muted.
    struct Home {
        pipewire: PipeWire,
        db: Db,
        local: Arc<Local>,
        duck: Duck<Out>,
    }

    const USER: &str = "Volume: 0.30 [MUTED]";

    impl Home {
        async fn new() -> Self {
            let (pipewire, db) = (PipeWire::new(), db::open_in_memory());
            pipewire.nodes(&[(42, 58, BOX, USER)]);
            let (local, duck) = Self::started(&pipewire, &db);
            local.look().await;
            Self {
                pipewire,
                db,
                local,
                duck,
            }
        }

        /// What a start of PiDash creates; who looks at the speaker first is up to the test.
        fn started(pipewire: &PipeWire, db: &Db) -> (Arc<Local>, Duck<Out>) {
            let local = Arc::new(pipewire.local(db, Some(MAC)));
            let out = Out {
                output: local.clone(),
                first: true,
            };
            (local, Duck::new(db.clone(), "", out))
        }

        fn restart(&mut self) {
            (self.local, self.duck) = Self::started(&self.pipewire, &self.db);
        }

        /// The speaker is there again, as a new node with PipeWire's own idea of the level.
        fn returns(&self, serial: u32, level: &str) {
            self.pipewire.nodes(&[(42, serial, BOX, level)]);
        }

        /// The watcher (`watcher_first`) or the retry of the duck gets to the speaker first.
        async fn both_look(&mut self, watcher_first: bool) {
            if watcher_first {
                self.local.look().await;
                self.duck.step().await;
            } else {
                self.duck.step().await;
                self.local.look().await;
            }
        }

        /// Level of the node, the level stored for the next speaker, and whether a restore is
        /// still owed.
        fn now(&self) -> (String, Option<String>, Option<String>) {
            let level = std::fs::read_to_string(self.pipewire.dir().join("level.42")).unwrap();
            let kv = |key| db::kv_get(&self.db, key);
            (level.trim().into(), kv("local_level"), kv(KV_ACTIVE))
        }
    }

    fn at_the_users_level() -> (String, Option<String>, Option<String>) {
        (USER.into(), Some("30 1".into()), Some("0".into()))
    }

    /// The level of the call is never the one stored for the next speaker.
    #[tokio::test]
    async fn the_level_of_a_call_is_not_stored_as_the_users() {
        let mut home = Home::new().await;
        home.duck.signal(true).await;
        let during = ("Volume: 0.70".into(), Some("30 1".into()), Some("1".into()));
        assert_eq!(home.now(), during);
        // Not by the watcher either, which takes over what it finds on a speaker it knows.
        home.local.look().await;
        assert_eq!(home.now(), during);
        home.duck.signal(false).await;
        assert_eq!(home.now(), at_the_users_level());
    }

    /// The speaker drops during the call and is back only after it: whoever gets to it first,
    /// it ends at the level of the user and nothing stays owed.
    #[tokio::test]
    async fn a_speaker_that_returns_after_the_call_gets_the_users_level() {
        for watcher_first in [true, false] {
            let mut home = Home::new().await;
            home.duck.signal(true).await;
            home.pipewire.nodes(&[]);
            assert_eq!(home.local.look().await, None);
            home.duck.signal(false).await;
            assert!(home.duck.pending());
            home.returns(77, "Volume: 1.00");
            home.both_look(watcher_first).await;
            assert_eq!(home.now(), at_the_users_level(), "{watcher_first}");
            assert!(!home.duck.pending());
            // And it stays there.
            home.both_look(!watcher_first).await;
            assert_eq!(home.now(), at_the_users_level(), "{watcher_first}");
        }
    }

    /// The speaker drops during the call and is back while it still plays: it is heard at the
    /// level of the call, and afterwards the user has their own again.
    #[tokio::test]
    async fn a_speaker_that_returns_during_the_call_is_heard() {
        for watcher_first in [true, false] {
            let mut home = Home::new().await;
            home.duck.signal(true).await;
            home.pipewire.nodes(&[]);
            assert_eq!(home.local.look().await, None);
            home.returns(77, "Volume: 0.20 [MUTED]");
            home.both_look(watcher_first).await;
            let during = ("Volume: 0.70".into(), Some("30 1".into()), Some("1".into()));
            assert_eq!(home.now(), during, "{watcher_first}");
            home.duck.signal(true).await; // Heartbeat
            assert_eq!(home.now(), during, "{watcher_first}");
            home.duck.signal(false).await;
            assert_eq!(home.now(), at_the_users_level(), "{watcher_first}");
        }
    }

    /// No speaker when the call begins, and one appears while it plays: the level it would have
    /// had is the one to return to, not the 70 % of the call.
    #[tokio::test]
    async fn a_speaker_that_appears_only_during_the_call_is_heard_and_restored() {
        for watcher_first in [true, false] {
            let mut home = Home::new().await;
            home.pipewire.nodes(&[]);
            assert_eq!(home.local.look().await, None);
            home.duck.signal(true).await;
            assert!(home.duck.pending());
            home.returns(77, "Volume: 1.00");
            home.both_look(watcher_first).await;
            let during = ("Volume: 0.70".into(), Some("30 1".into()), Some("1".into()));
            assert_eq!(home.now(), during, "{watcher_first}");
            home.local.look().await;
            assert_eq!(home.now(), during, "{watcher_first}");
            home.duck.signal(false).await;
            assert_eq!(home.now(), at_the_users_level(), "{watcher_first}");
        }
    }

    /// The device restarts in the middle of a call, and PipeWire comes back with a level of its
    /// own. The call is over by then: in both orders the user's level returns.
    #[tokio::test]
    async fn a_restart_during_the_call_ends_at_the_users_level() {
        for watcher_first in [true, false] {
            let mut home = Home::new().await;
            home.duck.signal(true).await;
            home.restart();
            home.returns(90, "Volume: 0.55");
            home.both_look(watcher_first).await;
            assert_eq!(home.now(), at_the_users_level(), "{watcher_first}");
            assert!(!home.duck.pending());
        }
    }

    /// The same restart, but the call goes on: heard again, and the user's level afterwards.
    #[tokio::test]
    async fn a_restart_during_a_call_that_goes_on_is_heard_and_restored() {
        for watcher_first in [true, false] {
            let mut home = Home::new().await;
            home.duck.signal(true).await;
            home.restart();
            home.returns(90, "Volume: 0.55");
            if watcher_first {
                home.local.look().await;
                home.duck.signal(true).await;
            } else {
                home.duck.signal(true).await;
                home.local.look().await;
            }
            let during = ("Volume: 0.70".into(), Some("30 1".into()), Some("1".into()));
            assert_eq!(home.now(), during, "{watcher_first}");
            home.duck.signal(false).await;
            assert_eq!(home.now(), at_the_users_level(), "{watcher_first}");
        }
    }

    /// A change by hand during the call is the user's and stays, also for the next speaker.
    #[tokio::test]
    async fn a_change_by_hand_during_the_call_is_stored() {
        let mut home = Home::new().await;
        home.duck.signal(true).await;
        assert!(home.local.set_level(l(50, false)).await);
        home.duck.signal(false).await;
        let chosen = ("Volume: 0.50".into(), Some("50 0".into()), Some("0".into()));
        assert_eq!(home.now(), chosen);
        // On the speaker itself.
        home.duck.signal(true).await;
        home.returns(58, "Volume: 0.45");
        home.local.look().await;
        home.duck.signal(false).await;
        let chosen = ("Volume: 0.45".into(), Some("45 0".into()), Some("0".into()));
        assert_eq!(home.now(), chosen);
    }

    /// A power cut in the middle of a call leaves its marks stored. The next start, in the order
    /// of `main`: the speaker gets its level before the duck exists, and that is never the level
    /// of a call that nobody plays in this run.
    #[tokio::test]
    async fn a_start_after_a_power_cut_during_a_call_never_applies_its_level() {
        let home = Home::new().await;
        let Home {
            pipewire, db, duck, ..
        } = home;
        let mut duck = duck;
        duck.signal(true).await;
        drop(duck);
        pipewire.nodes(&[(42, 90, BOX, "Volume: 0.55")]);
        let local = Arc::new(pipewire.local(&db, Some(MAC)));
        let wait = crate::output::local::START_WAIT;
        local.clone().prepare_within(wait, || {}).await;
        let level = || std::fs::read_to_string(pipewire.dir().join("level.42")).unwrap();
        assert_eq!(level().trim(), USER, "before the duck exists");
        let output = local.clone();
        let mut duck = Duck::new(
            db.clone(),
            "",
            Out {
                output,
                first: true,
            },
        );
        duck.step().await;
        assert_eq!(level().trim(), USER);
        assert!(!duck.pending());
        let kv = |key| db::kv_get(&db, key);
        assert_eq!(kv("local_level").as_deref(), Some("30 1"));
        assert_eq!(kv(KV_ACTIVE).as_deref(), Some("0"));
    }

    /// The user chooses a level during the call, and then the speaker drops and returns while
    /// the call still plays: their level, also on the speaker that returns and after the call.
    #[tokio::test]
    async fn a_change_by_hand_stays_on_a_speaker_that_returns_during_the_call() {
        for watcher_first in [true, false] {
            let mut home = Home::new().await;
            home.duck.signal(true).await;
            assert!(home.local.set_level(l(50, false)).await);
            home.pipewire.nodes(&[]);
            assert_eq!(home.local.look().await, None);
            home.returns(77, "Volume: 1.00");
            home.both_look(watcher_first).await;
            let chosen = |owed: &str| {
                let (level, stored) = ("Volume: 0.50".into(), Some("50 0".into()));
                (level, stored, Some(owed.to_string()))
            };
            assert_eq!(home.now(), chosen("1"), "{watcher_first}");
            home.duck.signal(true).await; // Heartbeat
            assert_eq!(home.now(), chosen("1"), "{watcher_first}");
            home.duck.signal(false).await;
            home.both_look(watcher_first).await;
            assert_eq!(home.now(), chosen("0"), "{watcher_first}");
        }
    }

    /// Notes every question and every order in sequence.
    #[derive(Clone)]
    struct Noted(Fake, Arc<Mutex<Vec<String>>>);

    impl Speaker for Noted {
        async fn get(&self) -> Option<Level> {
            let l = self.0.get().await;
            let text = match l {
                Some(l) => format!("get {}{}", l.percent, if l.muted { "m" } else { "" }),
                None => "get -".to_string(),
            };
            self.1.lock().push(text);
            l
        }
        async fn set(&self, l: Level) -> bool {
            let ok = self.0.set(l).await;
            let muted = if l.muted { "m" } else { "" };
            let failed = if ok { "" } else { " failed" };
            self.1
                .lock()
                .push(format!("set {}{muted}{failed}", l.percent));
            ok
        }
    }

    /// What is asked of the speaker and what is stored, step by step, through a whole call to
    /// prayer with every disturbance.
    #[tokio::test]
    async fn transcript_of_a_call_with_every_disturbance() {
        let (db, spk) = (db::open_in_memory(), Fake::new(l(35, true)));
        let log = Arc::new(Mutex::new(Vec::new()));
        let noted = Noted(spk.clone(), log.clone());
        let mut lines = Vec::new();
        let mut note = |what: &str| {
            let kv = [KV_ACTIVE, KV_PREV, KV_PREV_MUTED].map(|k| db::kv_get(&db, k));
            let kv = kv.map(|v| v.unwrap_or_else(|| "-".into())).join(" ");
            let asked = std::mem::take(&mut *log.lock()).join(", ");
            lines.push(format!("{what}: {asked} | {kv}"));
        };
        let mut d = Duck::new(db.clone(), "", noted.clone());
        d.step().await;
        note("idle");
        spk.works(false, true);
        d.signal(true).await;
        note("on, speaker silent");
        spk.works(true, false);
        d.step().await;
        note("retry, order fails");
        spk.works(true, true);
        d.step().await;
        note("retry");
        d.signal(true).await;
        note("heartbeat");
        spk.user_sets(l(50, false));
        d.signal(true).await;
        note("heartbeat after a change by hand");
        // Restart in the middle of the call.
        let mut d = Duck::new(db.clone(), "", noted.clone());
        d.step().await;
        note("restart, no call known");
        let mut d = Duck::new(db.clone(), "", noted.clone());
        d.signal(true).await;
        note("restart, call goes on");
        spk.works(true, false);
        d.signal(false).await;
        note("off, order fails");
        spk.works(true, true);
        d.step().await;
        note("retry");
        d.signal(false).await;
        note("off again");
        assert_eq!(lines.join("\n"), EXPECTED.trim());
    }

    const EXPECTED: &str = "
idle:  | - - -
on, speaker silent: get - | - - -
retry, order fails: get 35m, set 70 failed | 1 35 1
retry: get 35m, set 70 | 1 35 1
heartbeat:  | 1 35 1
heartbeat after a change by hand:  | 1 35 1
restart, no call known: get 50 | 0 35 1
restart, call goes on: get 50, set 70 | 1 50 0
off, order fails: get 70, set 50 failed | 1 50 0
retry: get 70, set 50 | 0 50 0
off again:  | 0 50 0
";

    /// The task around it: heartbeat, retries every five seconds, and the dead man's switch that
    /// restores the level when the engine falls silent in the middle of a call.
    #[tokio::test(start_paused = true)]
    async fn transcript_of_the_task_with_heartbeat_and_dead_man() {
        let (db, spk) = (db::open_in_memory(), Fake::new(l(35, true)));
        let log = Arc::new(Mutex::new(Vec::new()));
        let noted = Noted(spk.clone(), log.clone());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let none = |_: &Db| Vec::new();
        let never = |_: &str| -> Noted { unreachable!("no further speaker") };
        let task = tokio::spawn(run_with(db.clone(), rx, noted, none, never));
        let start = Instant::now();
        let mut lines = Vec::new();
        let mut note = |what: &str| {
            let kv = [KV_ACTIVE, KV_PREV, KV_PREV_MUTED].map(|k| db::kv_get(&db, k));
            let kv = kv.map(|v| v.unwrap_or_else(|| "-".into())).join(" ");
            let asked = std::mem::take(&mut *log.lock()).join(", ");
            let at = start.elapsed().as_secs();
            lines.push(format!("{at:>3} s {what}: {asked} | {kv}"));
        };
        let wait = |secs| tokio::time::sleep(Duration::from_secs(secs));
        wait(1).await;
        note("idle");
        tx.send(true).unwrap();
        wait(1).await;
        note("on");
        wait(59).await;
        tx.send(true).unwrap();
        wait(1).await;
        note("heartbeat");
        wait(298).await;
        note("silent engine, not yet");
        wait(2).await;
        note("dead man");
        tx.send(true).unwrap();
        wait(1).await;
        note("the engine is back");
        spk.works(true, false);
        tx.send(false).unwrap();
        wait(1).await;
        note("off, order fails");
        wait(5).await;
        note("retry fails");
        spk.works(true, true);
        wait(5).await;
        note("retry");
        tx.send(true).unwrap();
        wait(1).await;
        drop(tx);
        wait(1).await;
        note("on, then the engine ends");
        assert!(task.is_finished());
        assert_eq!(lines.join("\n"), TASK.trim_matches('\n'));
    }

    const TASK: &str = "
  1 s idle:  | - - -
  2 s on: get 35m, set 70 | 1 35 1
 62 s heartbeat:  | 1 35 1
360 s silent engine, not yet:  | 1 35 1
362 s dead man: get 70, set 35m | 0 35 1
363 s the engine is back: get 35m, set 70 | 1 35 1
364 s off, order fails: get 70, set 35m failed, get 70, set 35m failed | 1 35 1
369 s retry fails: get 70, set 35m failed | 1 35 1
374 s retry: get 70, set 35m | 0 35 1
376 s on, then the engine ends: get 35m, set 70, get 70, set 35m | 0 35 1
";

    /// A speaker behind a buffer of one second.
    #[derive(Clone)]
    struct Behind(Fake);

    impl Speaker for Behind {
        fn get(&self) -> impl Future<Output = Option<Level>> + Send {
            self.0.get()
        }
        fn set(&self, level: Level) -> impl Future<Output = bool> + Send {
            self.0.set(level)
        }
        fn delay(&self) -> Duration {
            Duration::from_secs(1)
        }
    }

    /// When the engine is done, the last second is still on its way: the level goes back after
    /// it. Not if the next announcement begins meanwhile.
    #[tokio::test(start_paused = true)]
    async fn the_last_second_is_heard_too() {
        let (db, spk) = (db::open_in_memory(), Fake::new(l(35, true)));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let never = |_: &str| -> Behind { unreachable!("no further speaker") };
        let task = tokio::spawn(run_with(db, rx, Behind(spk.clone()), |_| Vec::new(), never));
        let wait = |ms| tokio::time::sleep(Duration::from_millis(ms));
        tx.send(true).unwrap();
        wait(100).await;
        assert_eq!(spk.level(), DUCKED);
        tx.send(false).unwrap();
        wait(900).await;
        assert_eq!(spk.level(), DUCKED, "still to be heard");
        tx.send(true).unwrap();
        wait(3000).await;
        assert_eq!(spk.level(), DUCKED, "the next one");
        tx.send(false).unwrap();
        wait(1100).await;
        assert_eq!(spk.level(), l(35, true));
        task.abort();
    }

    /// A speaker that is off is tried every few seconds, but said once.
    #[tokio::test]
    async fn an_unreachable_speaker_does_not_fill_the_log() {
        let (mut d, spk, _) = duck(l(35, false));
        spk.works(false, false);
        d.signal(true).await;
        d.step().await;
        assert!(!d.fails_now(), "said already");
        spk.works(true, true);
        d.step().await;
        assert!(d.fails_now(), "it had worked in between");
    }
}
