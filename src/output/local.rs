//! The speaker of the device itself, through PipeWire: the output while no plugin brings another.
//!
//! The engine plays on PipeWire's default output. If this device has a Bluetooth speaker
//! ([`crate::audio::first_speaker`]), it is made the default as soon as it is there, and
//! while it is away there is no level to read or set. Without one the speaker is whatever
//! WirePlumber plays on by default; a connected Bluetooth speaker wins over the sound card there.
//!
//! The level is the one of that node (`wpctl`), in percent of its full volume. PipeWire does not
//! reliably keep it across a reconnect or a restart, so it is stored here and set again on every
//! speaker that appears. A level changed elsewhere (the buttons of the speaker) is taken over.
//!
//! The level of an announcement ([`duck`]) is not the user's: it is never stored, and only while
//! an announcement runs does a speaker that appears get it, unless the user chose another level
//! during the announcement.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, Notify};

use super::pipewire::{Node, Programs};
use super::{duck, lent, Ask, Level, Output};
use crate::audio::Opener;
use crate::db::{self, Db};
use crate::AppState;

/// kv: `<percent> <0|1>`, the level the user has chosen for the speaker.
const KV_LEVEL: &str = "local_level";
/// kv: `1` while this output is the one in use, so that a plugin taking over can continue at the
/// same loudness ([`handed_over`]).
const KV_IN_USE: &str = "local_in_use";
/// How often the speaker is looked at.
const EVERY: Duration = Duration::from_secs(2);
/// How long the start waits for the speaker to get its level. PipeWire answers within a fraction
/// of that, or it hangs, and each of the up to five calls then takes its full time limit.
pub(crate) const START_WAIT: Duration = Duration::from_secs(2);

fn stored(db: &Db) -> Option<Level> {
    let text = db::kv_get(db, KV_LEVEL)?;
    let (percent, muted) = text.split_once(' ')?;
    Some(Level {
        percent: percent.parse::<u8>().ok()?.min(100),
        muted: muted == "1",
    })
}

fn store(db: &Db, level: Level) {
    let text = format!("{} {}", level.percent, u8::from(level.muted));
    db::kv_set(db, KV_LEVEL, &text);
}

/// Another output is in use and says what the local speaker starts from, should it take over:
/// `level`, in percent of the full volume of its node. Said again whenever that changes, so that
/// it also holds when the other output goes without a word.
pub(crate) fn start_from(db: &Db, level: Level) {
    if stored(db) != Some(level) {
        store(db, level);
    }
}

/// Like [`start_from`] while the other output does not know the loudness of its speaker: only
/// if no level is known here either.
pub(crate) fn start_from_guess(db: &Db, level: Level) {
    if stored(db).is_none() {
        store(db, level);
    }
}

/// The level of the local speaker if it was the output until now. Whoever takes over calls
/// [`taken_over`] once its own speaker has that loudness.
pub(crate) fn handed_over(db: &Db) -> Option<Level> {
    let in_use = db::kv_get(db, KV_IN_USE).as_deref() == Some("1");
    stored(db).filter(|_| in_use)
}

pub(crate) fn taken_over(db: &Db) {
    db::kv_set(db, KV_IN_USE, "0");
}

type Address = Box<dyn Fn() -> Option<String> + Send + Sync>;

pub(crate) struct Local {
    programs: Programs,
    db: Db,
    /// Address of the Bluetooth speaker, in upper case. Asked at every look, because another one can
    /// be chosen in the web interface at any time.
    bluetooth: Address,
    /// The speaker that last got the stored level. Held while a level is read or set, so that the
    /// watcher never stores a level that a request has just replaced.
    seen: Mutex<Option<Seen>>,
    /// A level was set here: the watcher looks at once.
    changed: Notify,
}

/// A speaker that has its level.
struct Seen {
    serial: String,
    /// The engine plays on it: it is the default output, or nobody asked for a certain speaker.
    routed: bool,
}

impl Local {
    pub(crate) fn new(db: Db) -> Self {
        Self::with(
            Programs::default(),
            db,
            Box::new(crate::audio::first_speaker),
        )
    }

    /// For tests that are not about the speaker: no program is ever started.
    #[cfg(test)]
    pub(crate) fn nowhere(db: Db) -> Self {
        Self::with(
            Programs::fake(std::path::Path::new("/nonexistent")),
            db,
            Box::new(|| None),
        )
    }

    fn with(programs: Programs, db: Db, bluetooth: Address) -> Self {
        Self {
            programs,
            db,
            bluetooth,
            seen: Mutex::default(),
            changed: Notify::new(),
        }
    }

    /// The speaker. Outer `None` = PipeWire does not answer, inner `None` = no speaker.
    async fn speaker(&self) -> Option<Option<Node>> {
        match (self.bluetooth)() {
            Some(mac) => {
                let start = format!("bluez_output.{}", mac.replace(':', "_"));
                let mut all = self.programs.nodes().await?.into_iter();
                Some(all.find(|n| n.name.starts_with(&start)))
            }
            None => self.programs.default_sink().await,
        }
    }

    /// The speaker and its level. A new one first gets the level it should have: the one of the
    /// announcement that is running, otherwise the stored one, which it also is when the user
    /// chose it during that announcement. Everyone who asks for the level
    /// comes through here, so that nobody takes what PipeWire gave a new speaker for a choice of
    /// the user. `None` = no speaker, or it does not answer.
    async fn greeted(&self, seen: &mut Option<Seen>) -> Option<Level> {
        let Some(node) = self.speaker().await.flatten() else {
            *seen = None;
            return None;
        };
        let mut level = self.programs.level(&node).await?;
        let known = seen.take().filter(|s| s.serial == node.serial);
        let routed = known.as_ref().is_some_and(|s| s.routed) || self.make_default(&node).await;
        if known.is_none() {
            if !routed {
                tracing::warn!(speaker = %node.label, "local speaker: not the default output yet, retrying");
            }
            let own = stored(&self.db);
            let by_hand = own.is_some_and(|own| !duck::returns_to(&self.db, own));
            let wanted = match duck::playing(&self.db) && !by_hand {
                true => Some(duck::DUCKED),
                false => own,
            };
            if let Some(wanted) = wanted.filter(|w| *w != level) {
                if !self.programs.set_level(&node, wanted).await {
                    return None;
                }
                tracing::info!(speaker = %node.label, ?wanted, was = ?level, "local speaker: level set again");
                level = wanted;
            }
        }
        *seen = Some(Seen {
            serial: node.serial,
            routed,
        });
        Some(level)
    }

    /// Makes the Bluetooth speaker of this device the default output, where the engine plays. If that
    /// fails the speaker is there and silent, so whoever looks at it next tries again.
    async fn make_default(&self, node: &Node) -> bool {
        let order = ["set-default", &node.id];
        (self.bluetooth)().is_none() || self.programs.ask("wpctl", &order).await.is_some()
    }

    /// Looks at the speaker once: a new one gets its level, a known one tells its own, and that is
    /// stored as the user's. `None` = no speaker, or it does not answer.
    pub(super) async fn look(&self) -> Option<Level> {
        let mut seen = self.seen.lock().await;
        let level = self.greeted(&mut seen).await?;
        if !duck::holds(&self.db, level) && stored(&self.db) != Some(level) {
            store(&self.db, level);
        }
        Some(level)
    }

    /// Before the engine plays its first sound: the speaker has the stored level, and whoever
    /// takes over later knows that this output was in use. The start itself does not wait that
    /// long ([`Self::prepare_within`]).
    #[cfg(test)]
    pub(crate) async fn prepare(&self) {
        self.starts();
        self.first_look().await;
    }

    /// The first look of this run. Before it, an output that stood in for the speaker while a
    /// plugin had the sound gets its own level back ([`lent`]): the plugin is gone and can no
    /// longer do that, and the engine may play on that output now.
    async fn first_look(&self) {
        lent::give_back(&self.programs, &self.db).await;
        self.look().await;
    }

    /// The start of this run, before the first look at the speaker: no announcement plays yet,
    /// whatever the last run left behind, so the speaker never gets the level of one.
    fn starts(&self) {
        db::kv_set(&self.db, KV_IN_USE, "1");
        duck::none_plays(&self.db);
    }

    /// [`Self::prepare`] for the start, which waits for it no longer than `wait`: a call to
    /// prayer is not held up by a PipeWire that hangs. The speaker is looked at to the end all the
    /// same, and `then` runs after that, however long it takes.
    pub(crate) async fn prepare_within(
        self: Arc<Self>,
        wait: Duration,
        then: impl FnOnce() + Send + 'static,
    ) {
        self.starts();
        let looked = tokio::spawn(async move {
            self.first_look().await;
            then();
        });
        // Running out of time only stops the waiting, not the task.
        let _ = tokio::time::timeout(wait, looked).await;
    }
}

impl Output for Local {
    /// Always PipeWire: `PIDASH_OUTPUT` belongs to the output that has a second way.
    fn opener(&self) -> Opener {
        crate::audio::device_opener()
    }
    fn level(&self) -> Ask<'_, Option<Level>> {
        Box::pin(self.look())
    }
    fn level_now(&self) -> Ask<'_, Option<Level>> {
        self.level()
    }
    fn set_level(&self, level: Level) -> Ask<'_, bool> {
        Box::pin(async move {
            let _seen = self.seen.lock().await;
            let Some(node) = self.speaker().await.flatten() else {
                return false;
            };
            if !self.programs.set_level(&node, level).await {
                return false;
            }
            if !duck::holds(&self.db, level) {
                store(&self.db, level);
            }
            self.changed.notify_one();
            true
        })
    }
    fn connected(&self) -> Ask<'_, Option<bool>> {
        Box::pin(async { Some(self.speaker().await?.is_some()) })
    }
    fn listeners(&self) -> Ask<'_, Option<Vec<String>>> {
        Box::pin(async {
            let node = self.speaker().await?;
            Some(node.into_iter().map(|n| n.label).collect())
        })
    }
    fn delay_ms(&self) -> i64 {
        0
    }
    fn watch(self: Arc<Self>, state: Arc<AppState>) -> Ask<'static, ()> {
        Box::pin(async move {
            loop {
                match self.look().await {
                    Some(l) => state.set_bt(l.percent, l.muted, true),
                    None => {
                        let (percent, muted) = {
                            let s = state.audio_state.read();
                            (s.bt_percent, s.bt_muted)
                        };
                        state.set_bt(percent, muted, false);
                    }
                }
                let _ = tokio::time::timeout(EVERY, self.changed.notified()).await;
            }
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::test_support::write_script;

    /// A PipeWire of scripts: `nodes` is what `pw-cli ls Node` prints, `default` the number of
    /// the default output, `level.<number>` what `wpctl get-volume` prints; every change goes to
    /// `log`. A missing `nodes` file means PipeWire does not answer.
    pub(crate) struct Fake(tempfile::TempDir);

    pub(crate) const BOX: &str = "bluez_output.AA_BB_CC_DD_EE_FF.1";
    pub(crate) const MAC: &str = "AA:BB:CC:DD:EE:FF";

    impl Fake {
        pub(crate) fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let at = dir.path().display();
            write_script(&dir.path().join("pw-cli"), &format!("cat {at}/nodes\n"));
            let wpctl = format!(
                r#"at={at}
[ -e $at/nodes ] || exit 1
[ -e $at/slow ] && sleep $(cat $at/slow)
id=$2; [ "$id" = @DEFAULT_AUDIO_SINK@ ] && id=$(cat $at/default)
case $1 in
  inspect) awk -v id="$id" '$1 == "id" {{ on = ($2 == id ",") }} on' $at/nodes ;;
  get-volume) cat $at/level.$id 2>/dev/null || echo "Node '$id' not found" ;;
  set-default) [ ! -e $at/busy ] || exit 1; echo "default $id" >> $at/log; echo $id > $at/default ;;
  set-volume)
    [ -e $at/level.$id ] && [ ! -e $at/stuck ] || exit 3
    echo "volume $id $3" >> $at/log
    muted=$(grep -o ' .MUTED.' $at/level.$id); echo "Volume: $3$muted" > $at/level.$id ;;
  set-mute)
    [ -e $at/level.$id ] && [ ! -e $at/stuck ] && [ ! -e $at/deaf ] || exit 3
    echo "mute $id $3" >> $at/log
    volume=$(cut -d' ' -f2 $at/level.$id)
    if [ $3 = 1 ]; then echo "Volume: $volume [MUTED]"; else echo "Volume: $volume"; fi > $at/level.$id ;;
esac
"#
            );
            write_script(&dir.path().join("wpctl"), &wpctl);
            Self(dir)
        }

        pub(crate) fn programs(&self) -> Programs {
            Programs::fake(self.0.path())
        }

        /// The folder of the scripts, for whoever runs a program of its own against them.
        pub(crate) fn dir(&self) -> &std::path::Path {
            self.0.path()
        }

        fn file(&self, name: &str) -> std::path::PathBuf {
            self.0.path().join(name)
        }

        /// `(number, serial, name, level as wpctl prints it)`; the first is the default output.
        pub(crate) fn nodes(&self, nodes: &[(u32, u32, &str, &str)]) {
            let mut text = String::new();
            for (id, serial, name, level) in nodes {
                text += &format!(
                    "\tid {id}, type PipeWire:Interface:Node/3\n \t\tobject.serial = \"{serial}\"\n \
                     \t\tnode.description = \"Speaker {id}\"\n \t\tnode.name = \"{name}\"\n"
                );
                std::fs::write(self.file(&format!("level.{id}")), format!("{level}\n")).unwrap();
            }
            std::fs::write(self.file("nodes"), text).unwrap();
            let first = nodes.first().map_or(0, |n| n.0);
            std::fs::write(self.file("default"), first.to_string()).unwrap();
        }

        pub(crate) fn silent(&self) {
            let _ = std::fs::remove_file(self.file("nodes"));
        }

        /// The speaker takes no orders.
        pub(crate) fn stuck(&self, stuck: bool) {
            match stuck {
                true => std::fs::write(self.file("stuck"), "").unwrap(),
                false => std::fs::remove_file(self.file("stuck")).unwrap(),
            }
        }

        /// The speaker takes a volume but no mute.
        pub(crate) fn deaf(&self, deaf: bool) {
            match deaf {
                true => std::fs::write(self.file("deaf"), "").unwrap(),
                false => std::fs::remove_file(self.file("deaf")).unwrap(),
            }
        }

        /// WirePlumber does not take another default output.
        fn busy(&self, busy: bool) {
            match busy {
                true => std::fs::write(self.file("busy"), "").unwrap(),
                false => std::fs::remove_file(self.file("busy")).unwrap(),
            }
        }

        /// Every call of `wpctl` takes this many seconds.
        pub(crate) fn slow(&self, secs: &str) {
            std::fs::write(self.file("slow"), secs).unwrap();
        }

        /// What was changed since the last call, in order.
        pub(crate) fn log(&self) -> String {
            let log = std::fs::read_to_string(self.file("log")).unwrap_or_default();
            let _ = std::fs::remove_file(self.file("log"));
            log.lines().collect::<Vec<_>>().join(", ")
        }

        pub(crate) fn local(&self, db: &Db, mac: Option<&str>) -> Local {
            let mac = mac.map(String::from);
            Local::with(self.programs(), db.clone(), Box::new(move || mac.clone()))
        }
    }

    fn l(percent: u8, muted: bool) -> Option<Level> {
        Some(Level { percent, muted })
    }

    #[tokio::test]
    async fn the_level_is_the_one_of_the_default_output() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(48, 51, "alsa_output.hdmi", "Volume: 0.40")]);
        let local = fake.local(&db, None);
        assert_eq!(local.level().await, l(40, false));
        assert_eq!(local.connected().await, Some(true));
        assert_eq!(local.listeners().await, Some(vec!["Speaker 48".into()]));
        // Muting comes before the volume, unmuting after it: never louder on the way.
        assert!(local.set_level(l(90, true).unwrap()).await);
        assert_eq!(fake.log(), "mute 48 1, volume 48 0.90");
        assert_eq!(local.level().await, l(90, true));
        assert!(local.set_level(l(35, false).unwrap()).await);
        assert_eq!(fake.log(), "volume 48 0.35, mute 48 0");
        assert_eq!(local.level_now().await, l(35, false));
        assert_eq!(stored(&db), l(35, false));
        assert_eq!((local.delay_ms(), local.opener().name()), (0, "device"));
    }

    /// WirePlumber's stand-in while nothing is connected is no speaker; a PipeWire that does not
    /// answer is not a missing speaker.
    #[tokio::test]
    async fn no_output_is_no_speaker() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(37, 37, "auto_null", "Volume: 1.00")]);
        let local = fake.local(&db, None);
        assert_eq!(local.level().await, None);
        assert_eq!(local.connected().await, Some(false));
        assert_eq!(local.listeners().await, Some(Vec::new()));
        assert!(!local.set_level(l(50, false).unwrap()).await);
        assert_eq!((fake.log(), stored(&db)), (String::new(), None));
        fake.silent();
        assert_eq!(local.connected().await, None);
        assert_eq!(local.listeners().await, None);
        assert_eq!(local.level().await, None);
    }

    /// With `PIDASH_BT_MAC` only that speaker counts, wherever WirePlumber plays by default.
    #[tokio::test]
    async fn the_configured_speaker_is_the_speaker() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        let hdmi = (48, 51, "alsa_output.hdmi", "Volume: 1.00");
        let other = (40, 40, "bluez_output.11_22_33_44_55_66.1", "Volume: 0.20");
        fake.nodes(&[hdmi, other]);
        let local = fake.local(&db, Some(MAC));
        assert_eq!(local.level().await, None);
        assert_eq!(local.connected().await, Some(false));
        assert!(!local.set_level(l(50, false).unwrap()).await);
        assert_eq!(local.look().await, None);
        assert_eq!(fake.log(), "", "no other speaker is touched");

        fake.nodes(&[hdmi, other, (42, 58, BOX, "Volume: 0.60 [MUTED]")]);
        assert_eq!(local.look().await, l(60, true));
        assert_eq!(fake.log(), "default 42");
        assert_eq!(local.connected().await, Some(true));
        assert_eq!(local.listeners().await, Some(vec!["Speaker 42".into()]));
        assert_eq!(stored(&db), l(60, true));
    }

    /// The rule for the level: a speaker that appears gets the stored level, whatever PipeWire
    /// gave it; on a speaker that is known, a level changed elsewhere is taken over.
    #[tokio::test]
    async fn a_new_speaker_gets_the_stored_level_and_a_known_one_keeps_its_own() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(42, 58, BOX, "Volume: 0.80")]);
        let local = fake.local(&db, Some(MAC));
        // Nothing stored yet: the level found is the level.
        assert_eq!(local.look().await, l(80, false));
        assert_eq!(fake.log(), "default 42");
        // Changed on the speaker itself.
        fake.nodes(&[(42, 58, BOX, "Volume: 0.30")]);
        assert_eq!(local.look().await, l(30, false));
        assert_eq!((fake.log(), stored(&db)), (String::new(), l(30, false)));
        // Switched off and on again: same number, new serial, PipeWire's own idea of the level.
        fake.nodes(&[]);
        assert_eq!(local.look().await, None);
        fake.nodes(&[(42, 77, BOX, "Volume: 1.00")]);
        assert_eq!(local.look().await, l(30, false));
        assert_eq!(fake.log(), "default 42, volume 42 0.30, mute 42 0");
        // It takes no orders: nothing is known, and the next look tries again.
        fake.nodes(&[(42, 90, BOX, "Volume: 1.00")]);
        fake.stuck(true);
        assert_eq!(local.look().await, None);
        assert_eq!(stored(&db), l(30, false));
        fake.stuck(false);
        assert_eq!(local.look().await, l(30, false));
        // After a restart of PiDash the speaker is new to it as well.
        fake.nodes(&[(42, 90, BOX, "Volume: 0.55")]);
        let again = fake.local(&db, Some(MAC));
        again.prepare().await;
        assert_eq!(again.level().await, l(30, false));
    }

    /// Not the default output, the speaker would stay silent: tried again until it is. Its level
    /// does not wait for that, and a change on the speaker itself is not undone by it.
    #[tokio::test]
    async fn a_speaker_that_is_not_the_default_yet_is_made_it_later() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        store(&db, l(30, false).unwrap());
        fake.nodes(&[(42, 58, BOX, "Volume: 0.80")]);
        let local = fake.local(&db, Some(MAC));
        fake.busy(true);
        assert_eq!(local.look().await, l(30, false));
        assert_eq!(fake.log(), "volume 42 0.30, mute 42 0");
        fake.nodes(&[(42, 58, BOX, "Volume: 0.45")]);
        assert_eq!(local.look().await, l(45, false));
        assert_eq!((fake.log(), stored(&db)), (String::new(), l(45, false)));
        fake.busy(false);
        assert_eq!(local.look().await, l(45, false));
        assert_eq!(fake.log(), "default 42");
        local.look().await;
        assert_eq!(fake.log(), "", "once");
    }

    /// An output stood in for the speaker while a plugin had the sound, and the plugin is gone:
    /// at its start the local speaker gives that output its own level back, before the engine
    /// plays on it.
    #[tokio::test]
    async fn the_start_gives_a_stand_in_its_own_level_back() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(48, 51, "alsa_output.hdmi", "Volume: 0.41 [MUTED]")]);
        db::kv_set(&db, "output_lent", "90 0 alsa_output.hdmi");
        // The chosen speaker is away: nothing else is set.
        fake.local(&db, Some(MAC)).prepare().await;
        assert_eq!(fake.log(), "volume 48 0.90, mute 48 0");
        assert_eq!(db::kv_get(&db, "output_lent").as_deref(), Some(""));
        // The same through the start that does not wait.
        db::kv_set(&db, "output_lent", "80 0 alsa_output.hdmi");
        let local = Arc::new(fake.local(&db, Some(MAC)));
        local.prepare_within(Duration::from_secs(5), || {}).await;
        assert_eq!(fake.log(), "volume 48 0.80, mute 48 0");
    }

    /// The rule for a switch of the output: whoever goes says with which level the local speaker
    /// starts; whoever comes learns the level it had, until it says that it has taken over.
    #[tokio::test]
    async fn the_level_crosses_a_switch_of_the_output() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(42, 58, BOX, "Volume: 0.80")]);
        assert_eq!(handed_over(&db), None);
        start_from(&db, l(41, true).unwrap());
        assert_eq!(handed_over(&db), None, "the local speaker was not in use");
        let local = fake.local(&db, Some(MAC));
        local.prepare().await;
        assert_eq!(fake.log(), "default 42, mute 42 1, volume 42 0.41");
        assert!(local.set_level(l(25, false).unwrap()).await);
        assert_eq!(handed_over(&db), l(25, false));
        taken_over(&db);
        assert_eq!(handed_over(&db), None);
    }

    /// The start waits for the speaker to get its level, but not for a PipeWire that hangs: the
    /// engine must be able to play a call to prayer. The speaker gets its level all the same, and
    /// what has to come after that comes after that.
    #[tokio::test]
    async fn the_start_does_not_wait_for_a_slow_pipewire() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let level = |fake: &Fake| std::fs::read_to_string(fake.file("level.42")).unwrap();
        let start = |fake: &Fake, wait: Duration| {
            let db = db::open_in_memory();
            fake.nodes(&[(42, 58, BOX, "Volume: 1.00")]);
            start_from(&db, l(30, true).unwrap());
            let local = Arc::new(fake.local(&db, Some(MAC)));
            let after = Arc::new(AtomicBool::new(false));
            let done = after.clone();
            let ready = local.prepare_within(wait, move || done.store(true, SeqCst));
            (db, after, ready)
        };

        // As always: back from the start, the speaker has its level.
        let fake = Fake::new();
        let (db, after, ready) = start(&fake, START_WAIT);
        ready.await;
        assert_eq!(level(&fake), "Volume: 0.30 [MUTED]\n");
        assert!(after.load(SeqCst));
        assert_eq!(handed_over(&db), l(30, true));

        // Four calls of half a second each: the start goes on long before.
        let fake = Fake::new();
        fake.slow("0.5");
        let (db, after, ready) = start(&fake, Duration::from_millis(50));
        ready.await;
        assert_eq!(level(&fake), "Volume: 1.00\n", "it did wait");
        assert!(!after.load(SeqCst), "not before the speaker has its level");
        assert_eq!(handed_over(&db), l(30, true), "in use from the start");
        until("the level", || after.load(SeqCst)).await;
        assert_eq!(level(&fake), "Volume: 0.30 [MUTED]\n");
        assert_eq!(fake.log(), "default 42, mute 42 1, volume 42 0.30");
    }

    /// The volume routes without any plugin: the same answers, from the speaker of the device.
    #[tokio::test]
    async fn the_volume_routes_answer_from_the_local_speaker() {
        use crate::test_support::{request, TestApp};
        use axum::http::Method;
        use serde_json::json;

        let fake = Fake::new();
        fake.nodes(&[(48, 51, "alsa_output.hdmi", "Volume: 0.98")]);
        let db = db::open_in_memory();
        let app = TestApp::with_output(Arc::new(fake.local(&db, None)));
        let mut lines = Vec::new();
        for round in ["there", "silent"] {
            for (method, uri, body) in [
                (Method::GET, "/api/v1/volume", None),
                (Method::POST, "/api/v1/volume/up", None),
                (Method::POST, "/api/v1/volume/down", None),
                (Method::POST, "/api/v1/volume/mute", None),
                (Method::POST, "/api/v1/volume", Some(json!({"percent": 40}))),
                (
                    Method::POST,
                    "/api/v1/volume",
                    Some(json!({"muted": false})),
                ),
            ] {
                let (status, answer) = request(&app.router, method.clone(), uri, body).await;
                let answer = match &answer["error"]["message"] {
                    serde_json::Value::Null => &answer,
                    message => message,
                };
                let path = uri.trim_start_matches("/api/v1/");
                let did = fake.log();
                lines.push(format!(
                    "{method} {path}: {did} -> {} {answer}",
                    status.as_u16()
                ));
            }
            lines.push(round.to_string());
            fake.silent();
        }
        assert_eq!(lines.join("\n"), ROUTES.trim());
    }

    const ROUTES: &str = r#"
GET volume:  -> 200 {"muted":false,"percent":98}
POST volume/up: volume 48 1.00, mute 48 0 -> 200 {"percent":100}
POST volume/down: volume 48 0.95, mute 48 0 -> 200 {"percent":95}
POST volume/mute: mute 48 1, volume 48 0.95 -> 200 {"muted":true}
POST volume: mute 48 1, volume 48 0.40 -> 200 {"muted":true,"percent":40}
POST volume: volume 48 0.40, mute 48 0 -> 200 {"muted":false,"percent":40}
there
GET volume:  -> 503 "The speakers are offline"
POST volume/up:  -> 503 "The speakers are offline"
POST volume/down:  -> 503 "The speakers are offline"
POST volume/mute:  -> 503 "The speakers are offline"
POST volume:  -> 503 "The speakers are offline"
POST volume:  -> 503 "The speakers are offline"
silent"#;

    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened: {what}");
    }

    /// The call to prayer without any plugin for the output: the speaker of the device goes to
    /// 70 % unmuted and back to what it was, with the same notes in the database.
    #[tokio::test]
    async fn the_duck_drives_the_local_speaker() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(42, 58, BOX, "Volume: 0.35 [MUTED]")]);
        let local = Arc::new(fake.local(&db, Some(MAC)));
        local.prepare().await;
        assert_eq!(fake.log(), "default 42");
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(super::super::duck::run(db.clone(), rx, local.clone()));
        let kv = |key: &str| db::kv_get(&db, key);

        tx.send(true).unwrap();
        let level = |text: &str| std::fs::read_to_string(fake.file("level.42")).unwrap() == text;
        until("on", || level("Volume: 0.70\n")).await;
        until("on, noted", || kv("btduck_active").as_deref() == Some("1")).await;
        assert_eq!(fake.log(), "volume 42 0.70, mute 42 0");
        assert_eq!(kv("btduck_prev").as_deref(), Some("35"));
        assert_eq!(kv("btduck_prev_muted").as_deref(), Some("1"));
        assert_eq!(local.level().await, l(70, false));

        tx.send(false).unwrap();
        until("off", || level("Volume: 0.35 [MUTED]\n")).await;
        until("off, noted", || kv("btduck_active").as_deref() == Some("0")).await;
        assert_eq!(fake.log(), "mute 42 1, volume 42 0.35");
        assert_eq!(local.level().await, l(35, true));
        // What stays stored for the next speaker is the level of every day, not the 70 %.
        assert_eq!(stored(&db), l(35, true));
        task.abort();
    }

    /// The settings page learns the level the same way as from any output: `bt_*` of the audio
    /// status, also for a change made on the speaker and for a speaker that goes away.
    #[tokio::test]
    async fn the_watcher_reports_the_level_to_the_pages() {
        let (fake, db) = (Fake::new(), db::open_in_memory());
        fake.nodes(&[(42, 58, BOX, "Volume: 0.35")]);
        let local = Arc::new(fake.local(&db, Some(MAC)));
        let app = crate::test_support::TestApp::with_output(local.clone());
        let state = app.state.clone();
        let task = tokio::spawn(local.clone().watch(state.clone()));
        let seen = || {
            let s = state.audio_state.read();
            (s.bt_percent, s.bt_muted, s.bt_ok)
        };
        until("first level", || seen() == (35, false, true)).await;
        assert!(local.set_level(l(50, true).unwrap()).await);
        until("own change", || seen() == (50, true, true)).await;
        fake.nodes(&[]);
        local.changed.notify_one();
        until("speaker away", || seen() == (50, true, false)).await;
        task.abort();
        assert!(local.unreachable().is_none(), "no problem of its own");
    }
}
