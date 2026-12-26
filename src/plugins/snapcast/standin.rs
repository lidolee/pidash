//! The output that stands in while the Bluetooth speaker of this device is away.
//!
//! `geb-route` then links the engine to PipeWire's default output as well, such as the TV. That
//! sound does not pass through snapserver, so the level of `geb-bt` does not act on it. This task
//! gives that output the loudness and the mute of `geb-bt`, which snapserver keeps and changes
//! for a client that is not connected too: the volume of PiDash and the level of a call to prayer
//! are then heard there as well.
//!
//! Nobody else sets the level of that output, so it gets its own back ([`lent`]) once the engine
//! no longer plays on it. Not earlier: `geb-route` removes the link a moment after the speaker
//! has returned, and until then the level from before could be a jump in loudness.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::Receiver;
use tokio::time::Instant;

use super::loudness;
use crate::db::Db;
use crate::output::pipewire::{Node, Programs};
use crate::output::{lent, Level};
use crate::state::AudioSnapshot;
use crate::AppState;

/// The sink of the Snapcast chain (`geb-route.sh`): never a stand-in.
const SINK: &str = "snapcast";
/// The nodes of the engine, under its current and its former names (`geb-route.sh`).
const ENGINES: [&str; 3] = [
    "alsa_playback.pidash:",
    "alsa_playback.brokerdash:",
    "alsa_playback.gebetszeiten:",
];
/// How often the outputs are looked at. A change of the level does not wait for it.
const EVERY: Duration = Duration::from_secs(3);

type Address = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// Endless. With `direct` the engine writes into snapserver's FIFO and nothing stands in.
pub(super) async fn run(state: Arc<AppState>, direct: bool) {
    if direct {
        return std::future::pending().await;
    }
    let speaker = Box::new(crate::audio::first_speaker);
    let stand_in = StandIn::new(Programs::default(), state.db.clone(), speaker);
    // Subscribed before the first look, so that no change is missed.
    let changes = state.audio_tx.subscribe();
    drive(|| shown(&state), changes, stand_in, EVERY).await
}

/// Looks every `every`, and at once when the level that `shown` tells has changed. Other
/// `changes` of the sound (the master volume) are no reason to look.
async fn drive(
    shown: impl Fn() -> Option<Level>,
    mut changes: Receiver<AudioSnapshot>,
    mut stand_in: StandIn,
    every: Duration,
) {
    loop {
        let level = shown();
        stand_in.step(level).await;
        let next = Instant::now() + every;
        loop {
            match tokio::time::timeout_at(next, changes.recv()).await {
                Err(_) => break,
                // Nobody tells changes any more: the looks go on.
                Ok(Err(RecvError::Closed)) => {
                    tokio::time::sleep_until(next).await;
                    break;
                }
                Ok(_) if shown() != level => break,
                Ok(_) => {}
            }
        }
    }
}

/// The level of `geb-bt` as snapserver last told it. `None`: not known.
fn shown(state: &AppState) -> Option<Level> {
    let now = state.audio_state.read();
    now.bt_ok.then_some(Level {
        percent: now.bt_percent,
        muted: now.bt_muted,
    })
}

/// Does the engine play on the node `name`, by what `pw-link -l` prints: a port, and below it
/// `|-> <port>` for each port it is linked to.
fn engine_plays_on(links: &str, name: &str) -> bool {
    let to = format!("{name}:");
    let mut engine = false;
    links.lines().any(|line| {
        match line.trim().strip_prefix("|-> ") {
            Some(port) => return engine && port.starts_with(&to),
            None if !line.starts_with(' ') => engine = ENGINES.iter().any(|e| line.starts_with(e)),
            None => {}
        }
        false
    })
}

struct StandIn {
    programs: Programs,
    db: Db,
    /// Address of the Bluetooth speaker of this device, asked at every look.
    speaker: Address,
    /// Serial of the output that stands in and the level it was given.
    given: Option<(String, Level)>,
}

impl StandIn {
    fn new(programs: Programs, db: Db, speaker: Address) -> Self {
        Self {
            programs,
            db,
            speaker,
            given: None,
        }
    }

    /// Looks once: an output that stands in follows `level`, the level of `geb-bt`; one that no
    /// longer does gets its own level back.
    async fn step(&mut self, level: Option<Level>) {
        match self.node().await {
            Some(node) => self.follow(&node, level).await,
            None => {
                self.given = None;
                self.release().await;
            }
        }
    }

    /// Gives `node` the loudness of `level`, unless it has it from here already. Its own level is
    /// remembered first; if that cannot be read, the output is left alone.
    async fn follow(&mut self, node: &Node, level: Option<Level>) {
        let Some(level) = level else { return };
        let wanted = (node.serial.clone(), loudness::to_local(level));
        if self.given.as_ref() == Some(&wanted) {
            return;
        }
        if !lent::remember(&self.programs, &self.db, node).await {
            return;
        }
        // Forgotten if it fails: the output may have taken a part of it.
        self.given = None;
        if self.programs.set_level(node, wanted.1).await {
            tracing::info!(output = %node.label, level = ?wanted.1, "snapcast: level for the output that stands in for the speaker");
            self.given = Some(wanted);
        } else {
            tracing::warn!(output = %node.label, "snapcast: the output that stands in for the speaker did not take its level");
        }
    }

    /// The output that stood in gets its own level back, once it is known that the engine no
    /// longer plays on it.
    async fn release(&self) {
        let Some(name) = lent::output(&self.db) else {
            return;
        };
        let links = self.programs.ask("pw-link", &["-l"]).await;
        if links.is_some_and(|links| !engine_plays_on(&links, &name)) {
            lent::give_back(&self.programs, &self.db).await;
        }
    }

    /// The output that stands in. `None`: no speaker is chosen, it is here, PipeWire does not
    /// answer, or there is no other output.
    async fn node(&self) -> Option<Node> {
        let own = format!("bluez_output.{}", (self.speaker)()?.replace(':', "_"));
        let nodes = self.programs.nodes().await?;
        if nodes.iter().any(|n| n.name.starts_with(&own)) {
            return None;
        }
        let node = self.programs.default_sink().await??;
        // The speaker may have appeared between the two looks.
        (node.name != SINK && !node.name.starts_with(&own)).then_some(node)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tokio::sync::broadcast;

    use super::*;
    use crate::db;
    use crate::output::local::tests::{Fake, BOX, MAC};
    use crate::test_support::{write_script, TestApp};

    const TV: (u32, u32, &str, &str) = (48, 51, "alsa_output.hdmi", "Volume: 1.00");
    const SPEAKER: (u32, u32, &str, &str) = (42, 58, BOX, "Volume: 0.80");
    /// As `pw-link -l` prints the engine while it plays on the sink and on the TV.
    const ON_TV: &str = "alsa_playback.pidash:output_FL\n  |-> snapcast:playback_FL\n  \
        |-> alsa_output.hdmi:playback_FL\nsnapcast:monitor_FL\n  |-> geb-snapfeed:input_FL\n";
    const ON_SINK: &str = "alsa_playback.pidash:output_FL\n  |-> snapcast:playback_FL\n";

    fn l(percent: u8, muted: bool) -> Option<Level> {
        Some(Level { percent, muted })
    }

    fn stand_in(fake: &Fake, mac: Option<&str>) -> StandIn {
        let mac = mac.map(String::from);
        let speaker = Box::new(move || mac.clone());
        StandIn::new(fake.programs(), db::open_in_memory(), speaker)
    }

    /// `pw-link -l` prints `links`; without them it fails.
    fn links(fake: &Fake, links: Option<&str>) {
        let at = fake.dir().join("links");
        write_script(
            &fake.dir().join("pw-link"),
            &format!("cat {}\n", at.display()),
        );
        match links {
            Some(links) => std::fs::write(at, links).unwrap(),
            None => drop(std::fs::remove_file(at)),
        }
    }

    fn lent(tv: &StandIn) -> String {
        db::kv_get(&tv.db, "output_lent").unwrap_or_default()
    }

    /// The speaker is away: the TV follows the level of `geb-bt`, at the same loudness, and is
    /// not told the same twice. What it had before is remembered once.
    #[tokio::test]
    async fn the_output_that_stands_in_follows_the_level() {
        let fake = Fake::new();
        fake.nodes(&[TV]);
        let mut tv = stand_in(&fake, Some(MAC));
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "volume 48 0.41, mute 48 0");
        assert_eq!(lent(&tv), "100 0 alsa_output.hdmi");
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "");
        tv.step(l(35, true)).await;
        assert_eq!(fake.log(), "mute 48 1, volume 48 0.41");
        // A call to prayer: 70 % and not muted.
        tv.step(l(70, false)).await;
        assert_eq!(fake.log(), "volume 48 0.61, mute 48 0");
        // The same output with a new serial has lost what it was given.
        fake.nodes(&[(48, 77, TV.2, TV.3)]);
        tv.step(l(70, false)).await;
        assert_eq!(fake.log(), "volume 48 0.61, mute 48 0");
        assert_eq!(
            lent(&tv),
            "100 0 alsa_output.hdmi",
            "its own level, not ours"
        );
    }

    /// While the speaker is here nothing stands in, whichever output is the default one. The TV
    /// gets its own level back, but only once the engine no longer plays on it, and when the
    /// speaker leaves again the TV follows anew.
    #[tokio::test]
    async fn the_speaker_returns_and_the_output_gets_its_own_level_back() {
        let fake = Fake::new();
        let mut tv = stand_in(&fake, Some(MAC));
        fake.nodes(&[(48, 51, TV.2, "Volume: 0.90 [MUTED]")]);
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "volume 48 0.41, mute 48 0");
        for (nodes, linked) in [([TV, SPEAKER], None), ([SPEAKER, TV], Some(ON_TV))] {
            fake.nodes(&nodes);
            links(&fake, linked);
            tv.step(l(90, false)).await;
            assert_eq!(fake.log(), "", "the engine may still play there");
        }
        links(&fake, Some(ON_SINK));
        tv.step(l(90, false)).await;
        assert_eq!(
            (fake.log().as_str(), lent(&tv).as_str()),
            ("mute 48 1, volume 48 0.90", "")
        );
        tv.step(l(90, false)).await;
        assert_eq!(fake.log(), "", "given back once");
        fake.nodes(&[(48, 51, TV.2, "Volume: 0.90 [MUTED]")]);
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "volume 48 0.41, mute 48 0");
    }

    /// No chosen speaker, no other output, an unknown level or a silent PipeWire: nothing.
    #[tokio::test]
    async fn without_a_reason_nothing_is_touched() {
        let fake = Fake::new();
        fake.nodes(&[TV]);
        stand_in(&fake, None).step(l(35, false)).await;
        let mut tv = stand_in(&fake, Some(MAC));
        tv.step(None).await;
        for other in ["snapcast", "auto_null"] {
            fake.nodes(&[(37, 37, other, "Volume: 1.00")]);
            tv.step(l(35, false)).await;
        }
        fake.silent();
        tv.step(l(35, false)).await;
        assert_eq!((fake.log().as_str(), lent(&tv).as_str()), ("", ""));
    }

    /// The speaker appears between the list of the nodes and the look at the default output, and
    /// is that output already: it is not taken for a stand-in.
    #[tokio::test]
    async fn a_speaker_that_appears_during_the_look_is_no_stand_in() {
        let fake = Fake::new();
        fake.nodes(&[SPEAKER, TV]);
        let listed = fake.dir().join("listed");
        let all = std::fs::read_to_string(fake.dir().join("nodes")).unwrap();
        let tv_only = &all[all.find("\tid 48").unwrap()..];
        std::fs::write(&listed, tv_only).unwrap();
        write_script(
            &fake.dir().join("pw-cli"),
            &format!("cat {}\n", listed.display()),
        );
        let mut tv = stand_in(&fake, Some(MAC));
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "");
    }

    /// An output that does not take the level, or only a part of it, is asked again at the next
    /// look, also when the level is back at what it was given last.
    #[tokio::test]
    async fn a_level_that_was_not_taken_is_tried_again() {
        let fake = Fake::new();
        fake.nodes(&[TV]);
        let mut tv = stand_in(&fake, Some(MAC));
        fake.stuck(true);
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "");
        fake.stuck(false);
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "volume 48 0.41, mute 48 0");
        // The volume of the next level is taken, its mute is not.
        fake.deaf(true);
        tv.step(l(70, false)).await;
        assert_eq!(fake.log(), "volume 48 0.61");
        fake.deaf(false);
        tv.step(l(35, false)).await;
        assert_eq!(fake.log(), "volume 48 0.41, mute 48 0");
    }

    /// An output whose own level cannot be read is left alone.
    #[tokio::test]
    async fn an_output_that_does_not_tell_its_level_is_left_alone() {
        let fake = Fake::new();
        fake.nodes(&[TV]);
        std::fs::remove_file(fake.dir().join("level.48")).unwrap();
        let mut tv = stand_in(&fake, Some(MAC));
        tv.step(l(35, false)).await;
        assert_eq!((fake.log().as_str(), lent(&tv).as_str()), ("", ""));
    }

    #[test]
    fn the_links_of_the_engine_are_read_as_pw_link_prints_them() {
        assert!(engine_plays_on(ON_TV, "alsa_output.hdmi"));
        assert!(!engine_plays_on(ON_SINK, "alsa_output.hdmi"));
        assert!(!engine_plays_on("", "alsa_output.hdmi"));
        // A name that only begins like it is another output.
        assert!(!engine_plays_on(ON_TV, "alsa_output.hd"));
        // Someone else plays there, and the engine under a former name.
        let other = "firefox:output_FL\n  |-> alsa_output.hdmi:playback_FL\n";
        assert!(!engine_plays_on(other, "alsa_output.hdmi"));
        let former = "alsa_playback.brokerdash:output_FR\n  |-> alsa_output.hdmi:playback_FR\n";
        assert!(engine_plays_on(former, "alsa_output.hdmi"));
        // Links towards the engine's port list (`|<-`) are not its outputs.
        let back = "alsa_playback.pidash:output_FL\n  |<- alsa_output.hdmi:monitor_FL\n";
        assert!(!engine_plays_on(back, "alsa_output.hdmi"));
    }

    #[tokio::test]
    async fn the_level_is_the_one_of_geb_bt_once_it_is_known() {
        let app = TestApp::new();
        app.state.set_bt(40, true, false);
        assert_eq!(shown(&app.state), None);
        app.state.set_bt(40, true, true);
        assert_eq!(shown(&app.state), l(40, true));
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..500 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never happened: {what}");
    }

    /// `pw-cli` also counts how often it was asked: once per look.
    fn counting(fake: &Fake) -> impl Fn() -> usize {
        let (nodes, looks) = (fake.dir().join("nodes"), fake.dir().join("looks"));
        let script = format!("echo >> {}\ncat {}\n", looks.display(), nodes.display());
        write_script(&fake.dir().join("pw-cli"), &script);
        move || std::fs::read_to_string(&looks).map_or(0, |l| l.lines().count())
    }

    fn logged(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("log")).unwrap_or_default()
    }

    /// A change of the level is followed at once, long before the next look is due; another
    /// change of the sound is no reason to look.
    #[tokio::test]
    async fn a_change_of_the_level_does_not_wait_for_the_next_look() {
        let (app, fake) = (TestApp::new(), Fake::new());
        fake.nodes(&[TV]);
        let looks = counting(&fake);
        app.state.set_bt(35, false, true);
        let (state, tv) = (app.state.clone(), stand_in(&fake, Some(MAC)));
        let changes = state.audio_tx.subscribe();
        let long = Duration::from_secs(3600);
        let task = tokio::spawn(async move { drive(|| shown(&state), changes, tv, long).await });
        until("first look", || {
            logged(fake.dir()).contains("volume 48 0.41")
        })
        .await;
        let before = looks();
        app.state.set_master(55);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            looks(),
            before,
            "the master volume is not the level of the speaker"
        );
        app.state.set_bt(70, false, true);
        until("the change", || {
            logged(fake.dir()).contains("volume 48 0.61")
        })
        .await;
        task.abort();
    }

    /// Without any change the outputs are looked at again and again, also when nobody tells
    /// changes any more, and not in a tight loop then.
    #[tokio::test]
    async fn the_outputs_are_looked_at_regularly() {
        let fake = Fake::new();
        fake.nodes(&[TV]);
        let looks = counting(&fake);
        let (tell, changes) = broadcast::channel(4);
        drop(tell);
        let tv = stand_in(&fake, Some(MAC));
        let every = Duration::from_millis(200);
        let task = tokio::spawn(drive(|| l(35, false), changes, tv, every));
        until("first look", || {
            logged(fake.dir()).contains("volume 48 0.41")
        })
        .await;
        // A new serial: found by a later look alone.
        fake.nodes(&[(48, 77, TV.2, TV.3)]);
        until("a later look", || {
            logged(fake.dir()).matches("volume 48 0.41").count() == 2
        })
        .await;
        let before = looks();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            (1..=4).contains(&(looks() - before)),
            "{} looks",
            looks() - before
        );
        task.abort();
    }

    /// With the direct output nothing ever stands in.
    #[tokio::test]
    async fn the_direct_output_has_no_stand_in() {
        let app = TestApp::new();
        let run = run(app.state.clone(), true);
        let waited = tokio::time::timeout(Duration::from_millis(100), run).await;
        assert!(waited.is_err());
    }
}
