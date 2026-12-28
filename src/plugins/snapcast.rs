//! Snapcast: the same sound in several rooms and in the browsers of the wall displays.
//!
//! With the plugin on, the sound of the engine goes to snapserver, either through PipeWire and the
//! units of the audio chain (`packaging/systemd/user/geb-*.service`) or, with `PIDASH_OUTPUT=direct`,
//! straight into its FIFO. The speaker of the device is then the Snapcast client `geb-bt`, and its
//! level is the one snapserver keeps for that client. Further Bluetooth speakers, the delay of
//! every client and the test signal to measure it belong here too.

use std::path::PathBuf;
use std::sync::Arc;

use axum::routing::{delete, get, post};
use axum::Router;
use parking_lot::Mutex;

use super::{Plugin, Task};
use crate::audio::Opener;
use crate::db::Db;
use crate::output::{duck, local, Ask, Level, Output};
use crate::problems::{self, Problem};
use crate::tools::Tools;
use crate::AppState;

mod api;
mod care;
mod conf;
#[cfg(feature = "audio")]
mod fifo;
mod snapctl;
mod speakers;
mod standin;
mod sync;

#[cfg(all(test, feature = "audio"))]
pub(crate) use fifo::open as open_fifo;

const ID: &str = "snapcast";
/// snapserver's FIFO, see `packaging/tmpfiles/pidash-snapaudio.conf`.
#[cfg(feature = "audio")]
const FIFO: &str = "/run/pidash-snap/fifo";

pub(crate) struct Snapcast {
    /// The program without which there is no Snapcast on this device. `None`: not looked for.
    server: Option<PathBuf>,
    first: Arc<Speaker>,
}

impl Snapcast {
    pub(crate) fn from_env() -> Self {
        let conf = crate::env_config::global().snapserver_conf();
        let conf = std::fs::read_to_string(conf).ok();
        let buffer_ms = conf.map_or(conf::DEFAULT_BUFFER_MS, |text| conf::buffer_ms(&text));
        // The tests run on machines without Snapcast and still have every plugin on.
        let server = (!cfg!(test)).then(|| PathBuf::from("snapserver"));
        Self::new(server, buffer_ms, crate::audio::conf().direct)
    }

    fn new(server: Option<PathBuf>, buffer_ms: i64, direct: bool) -> Self {
        let chain = Arc::new(Chain::new(buffer_ms, direct));
        let first = Arc::new(Speaker { id: None, chain });
        Self { server, first }
    }
}

impl Plugin for Snapcast {
    fn id(&self) -> &'static str {
        ID
    }

    /// Both programs: without snapclient next to snapserver the speaker of this device stays
    /// silent, and `geb-snapclient.service` starts in vain forever.
    fn unavailable(&self, tools: &Tools) -> bool {
        self.server.as_ref().is_some_and(|server| {
            let client = server.with_file_name("snapclient");
            !tools.has(server) || !tools.has(&client)
        })
    }

    fn output(&self) -> Option<Arc<dyn Output>> {
        Some(self.first.clone())
    }

    /// The local speaker was the output until now: `geb-bt` continues at its loudness. And for
    /// the way back before the loudness of `geb-bt` is known, see [`loudness::UNKNOWN`].
    fn start(self: Arc<Self>, state: &Arc<AppState>) {
        let level = local::handed_over(&state.db).map(loudness::from_local);
        *self.first.chain.take_over.lock() = level;
        local::start_from_guess(&state.db, loudness::to_local(loudness::UNKNOWN));
    }

    fn uses_speaker(&self, state: &AppState, address: &str) -> bool {
        speakers::uses(&state.db, address, speakers::available())
    }

    fn routes(self: Arc<Self>, _state: &Arc<AppState>) -> Router<Arc<AppState>> {
        Router::new()
            .route(
                "/api/v1/speakers",
                get(api::api_speakers).post(api::api_speaker_add),
            )
            .route("/api/v1/speakers/{id}", delete(api::api_speaker_remove))
            .route(
                "/api/v1/speakers/{id}/volume",
                post(api::api_speaker_volume),
            )
            // Multi-room sync: trigger the calibration click, read and set client latencies.
            .route("/api/v1/audio/calibrate", post(sync::api_calibrate))
            .route(
                "/api/v1/audio/sync",
                get(sync::api_sync_status).post(sync::api_sync_set),
            )
            .route("/api/v1/audio/sync/{id}", delete(sync::api_sync_forget))
    }

    fn tasks(self: Arc<Self>, state: &Arc<AppState>) -> Vec<Task> {
        let (state, away, kept) = (state.clone(), state.clone(), state.clone());
        let direct = self.first.chain.direct;
        let chain = self.first.chain.clone();
        vec![
            Task::new("speakers", move || speakers::run(state.clone())),
            Task::new("stand-in", move || standin::run(away.clone(), direct)),
            Task::new("clients", move || care::run(kept.clone(), chain.clone())),
        ]
    }

    /// The clients that should play along and have been gone for a while.
    fn problem(&self, _state: &AppState) -> Option<Problem> {
        care::problem(&self.first.chain.missing.lock())
    }

    /// Also before the restart that switches the plugin off: the local speaker then starts at the
    /// loudness that `geb-bt` has now. Without an answer from snapserver it is the one last seen
    /// ([`Chain::seen`]).
    fn stop(self: Arc<Self>, state: &Arc<AppState>) {
        let now = state.audio_state.read().clone();
        if now.bt_ok {
            let level = Level {
                percent: now.bt_percent,
                muted: now.bt_muted,
            };
            self.first.chain.seen(&state.db, level);
        }
    }
}

/// What all speakers of the chain share.
struct Chain {
    /// snapserver plays a sample this long after it has read it.
    buffer_ms: i64,
    /// The engine writes into snapserver's FIFO itself (`PIDASH_OUTPUT=direct`).
    direct: bool,
    /// The level `geb-bt` still has to get, from the output that was in use before.
    take_over: Mutex<Option<Level>>,
    /// snapserver said that a client came, went or was changed: [`care`] looks at once.
    changed: tokio::sync::Notify,
    /// Names of the clients that have been gone for too long, from [`care`].
    missing: Mutex<Vec<String>>,
}

impl Chain {
    fn new(buffer_ms: i64, direct: bool) -> Self {
        Self {
            buffer_ms,
            direct,
            take_over: Mutex::new(None),
            changed: tokio::sync::Notify::new(),
            missing: Mutex::new(Vec::new()),
        }
    }

    /// `geb-bt` has this level. If it is the user's, the local speaker would start from it: kept
    /// at once, because Snapcast may go without a word (its package removed, snapserver down at
    /// the switch). Not the user's are the level of an announcement and whatever `geb-bt` has
    /// before it got the level that is owed to it.
    fn seen(&self, db: &Db, level: Level) {
        if self.take_over.lock().is_none() && !duck::holds(db, level) {
            local::start_from(db, loudness::to_local(level));
        }
    }

    /// The level to give `geb-bt` now. `Err`: an announcement has the speaker and its level
    /// wins; what is owed follows when the level from before the announcement is back.
    fn due(&self, db: &Db) -> Result<Option<Level>, ()> {
        let owed = *self.take_over.lock();
        match owed.is_some() && duck::busy(db) {
            true => Err(()),
            false => Ok(owed),
        }
    }

    /// `geb-bt` has the level that was owed.
    fn taken_over(&self, db: &Db) {
        *self.take_over.lock() = None;
        local::taken_over(db);
    }
}

/// A speaker of the device behind snapserver. `None` = the first (`geb-bt`), otherwise the id of
/// a further one.
struct Speaker {
    id: Option<String>,
    chain: Arc<Chain>,
}

fn level((percent, muted): (u8, bool)) -> Level {
    Level { percent, muted }
}

impl Output for Speaker {
    fn opener(&self) -> Opener {
        if !self.chain.direct {
            return crate::audio::device_opener();
        }
        #[cfg(feature = "audio")]
        return Opener::new("fifo", |queues| {
            fifo::open(std::path::Path::new(FIFO), queues)
        });
        #[cfg(not(feature = "audio"))]
        Opener::silent("fifo")
    }
    fn level(&self) -> Ask<'_, Option<Level>> {
        Box::pin(async move {
            match &self.id {
                None => snapctl::bt_get().await,
                Some(id) => snapctl::volume(id).await,
            }
            .map(level)
        })
    }
    fn level_now(&self) -> Ask<'_, Option<Level>> {
        Box::pin(async move {
            match &self.id {
                // Past the circuit breaker: a hanging poll must not delay the announcement.
                None => snapctl::bt_get_priority().await,
                // Not for these: if snapserver hangs, they must not all wait one after another.
                Some(id) => snapctl::volume(id).await,
            }
            .map(level)
        })
    }
    fn set_level(&self, l: Level) -> Ask<'_, bool> {
        Box::pin(async move {
            match &self.id {
                None => snapctl::bt_set(l.percent, l.muted).await,
                Some(id) => snapctl::set_volume(id, l.percent, l.muted).await,
            }
        })
    }
    fn connected(&self) -> Ask<'_, Option<bool>> {
        Box::pin(snapctl::bt_connected())
    }
    fn listeners(&self) -> Ask<'_, Option<Vec<String>>> {
        Box::pin(async {
            let clients = snapctl::clients_status().await?;
            let connected = clients.into_iter().filter(|c| c.connected);
            Some(connected.map(|c| c.name).collect())
        })
    }
    fn delay_ms(&self) -> i64 {
        self.chain.buffer_ms
    }
    /// Only `geb-bt` takes over a level. It still gets it from the watcher, which also notes
    /// that it has it ([`Chain::taken_over`]).
    fn owed(&self) -> Option<Level> {
        match self.id {
            None => *self.chain.take_over.lock(),
            Some(_) => None,
        }
    }
    fn more(&self, db: &Db) -> Vec<(String, Arc<dyn Output>)> {
        let one = |s: speakers::Speaker| {
            let (id, chain) = (Some(s.id()), self.chain.clone());
            (s.id(), Arc::new(Speaker { id, chain }) as Arc<dyn Output>)
        };
        speakers::active(db).into_iter().map(one).collect()
    }
    fn unreachable(&self) -> Option<Problem> {
        Some(Problem {
            id: "snapserver",
            level: problems::Level::Error,
            text: "The service that sends sound to the speakers is not running.".into(),
            hint: Some("Restart the Raspberry Pi if this does not go away within a few minutes."),
        })
    }
    fn watch(self: Arc<Self>, state: Arc<AppState>) -> Ask<'static, ()> {
        Box::pin(async move { snapctl::watch(state, &self.chain).await })
    }
}

/// The same loudness on both ways to the speaker, for the moment the output is switched.
///
/// Behind snapserver the node of the speaker stands at [`NODE`] (`geb-snapclient-run.sh`), and
/// snapclient scales the samples by [`gain`]. The local output sets the node itself. PipeWire's
/// volume is the cube root of the factor on the samples, so the node volume `v` with the same
/// loudness is `NODE · ∛gain(percent)`.
mod loudness {
    use super::Level;

    /// Volume of the speaker's node while snapclient plays on it.
    const NODE: f64 = 0.80;

    /// What the local speaker starts from when it takes over and nobody knows how loud `geb-bt`
    /// was, in the scale of snapserver: muted, so that it is never louder than before, and quiet
    /// once someone unmutes it. Without this the local speaker would find its node at [`NODE`],
    /// the loudest Snapcast can be, and take that for its level.
    pub(super) const UNKNOWN: Level = Level {
        percent: 35,
        muted: true,
    };

    /// Factor on the samples for a level in snapserver: snapclient's `--mixer software`
    /// (`Player::setVolume_exp` with base 10 in Snapcast 0.35).
    fn gain(percent: u8) -> f64 {
        (10f64.powf(f64::from(percent) / 100.0) - 1.0) / 9.0
    }

    /// Level of the local speaker that sounds like `l` in snapserver.
    pub(super) fn to_local(l: Level) -> Level {
        let node = NODE * gain(l.percent.min(100)).cbrt();
        Level {
            percent: (node * 100.0).round() as u8,
            ..l
        }
    }

    /// Level in snapserver that sounds like `l` on the local speaker. Above [`NODE`] the local
    /// speaker is louder than snapserver can be: then its loudest.
    pub(super) fn from_local(l: Level) -> Level {
        let gain = (f64::from(l.percent) / 100.0 / NODE).powi(3).min(1.0);
        Level {
            percent: (100.0 * (1.0 + 9.0 * gain).log10()).round() as u8,
            ..l
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn l(percent: u8) -> Level {
            Level {
                percent,
                muted: false,
            }
        }

        /// Factor on the samples that the ear gets.
        fn through_snapserver(percent: u8) -> f64 {
            gain(percent) * NODE.powi(3)
        }
        fn local(percent: u8) -> f64 {
            (f64::from(percent) / 100.0).powi(3)
        }
        fn db(a: f64, b: f64) -> f64 {
            20.0 * (a / b).log10()
        }

        #[test]
        fn a_switch_keeps_the_loudness() {
            for (snap, node) in [(0, 0), (1, 11), (10, 25), (35, 41), (70, 61), (100, 80)] {
                assert_eq!(to_local(l(snap)).percent, node, "{snap}");
            }
            // Within one step of the scale it lands on; both are coarse at the quiet end.
            for snap in 5..=100 {
                let jump = db(local(to_local(l(snap)).percent), through_snapserver(snap));
                assert!(jump.abs() < 0.7, "{snap}: {jump:.2} dB");
            }
            for node in 30..=80 {
                let jump = db(through_snapserver(from_local(l(node)).percent), local(node));
                assert!(jump.abs() < 0.7, "{node}: {jump:.2} dB");
            }
            // And back to where it was, give or take a step.
            for snap in 0..=100u8 {
                let back = from_local(to_local(l(snap))).percent;
                assert!(back.abs_diff(snap) <= 1, "{snap} -> {back}");
            }
        }

        #[test]
        fn louder_than_snapserver_can_be_becomes_its_loudest_and_muted_stays() {
            assert_eq!(from_local(l(100)).percent, 100);
            assert_eq!(from_local(l(81)).percent, 100);
            let muted = Level {
                percent: 35,
                muted: true,
            };
            assert!(to_local(muted).muted && from_local(muted).muted);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{request, TestApp};
    use axum::http::{Method, StatusCode};

    /// `PIDASH_OUTPUT` decides how the engine opens its way out, as long as the plugin is on.
    #[test]
    fn the_way_out_follows_the_audio_configuration() {
        for (direct, want) in [(false, "device"), (true, "fifo")] {
            let plugin = Snapcast::new(None, 1000, direct);
            assert_eq!(plugin.output().unwrap().opener().name(), want);
        }
    }

    /// snapserver's buffer is the delay that video follows.
    #[test]
    fn the_delay_is_the_buffer_of_snapserver() {
        let first = Snapcast::new(None, 1500, false).first;
        assert_eq!(first.delay_ms(), 1500);
        assert!(first.id.is_none());
    }

    /// Without both programs there is no Snapcast, whatever the switch says.
    #[test]
    fn unavailable_without_snapserver_or_snapclient() {
        let dir = tempfile::tempdir().unwrap();
        let (server, client) = (dir.path().join("snapserver"), dir.path().join("snapclient"));
        let plugin = Snapcast::new(Some(server.clone()), 1000, false);
        let tools = Tools::default();
        assert!(plugin.unavailable(&tools));
        crate::test_support::write_script(&server, "#!/bin/sh\n");
        assert!(plugin.unavailable(&tools), "the server alone");
        std::fs::remove_file(&server).unwrap();
        crate::test_support::write_script(&client, "#!/bin/sh\n");
        assert!(plugin.unavailable(&tools), "the client alone");
        crate::test_support::write_script(&server, "#!/bin/sh\n");
        assert!(!plugin.unavailable(&tools));
        assert!(!Snapcast::new(None, 1000, false).unavailable(&tools));
        // On the device both are looked up by their names.
        let named = PathBuf::from("snapserver").with_file_name("snapclient");
        assert_eq!(named, PathBuf::from("snapclient"));
    }

    /// All endless tasks of the plugin are started.
    #[tokio::test]
    async fn the_plugin_runs_the_speakers_the_stand_in_and_the_care_for_the_clients() {
        let app = TestApp::new();
        let tasks = app.state.plugins.find::<Snapcast>().tasks(&app.state);
        let names: Vec<_> = tasks.iter().map(|t| t.name).collect();
        assert_eq!(names, ["speakers", "stand-in", "clients"]);
    }

    #[test]
    fn the_problem_has_a_translation() {
        let p = Snapcast::new(None, 1000, false)
            .first
            .unreachable()
            .unwrap();
        assert_eq!((p.id, p.level), ("snapserver", problems::Level::Error));
        assert!(crate::i18n::find(&p.text).is_some(), "{}", p.text);
    }

    /// Going off, the plugin leaves the loudness of `geb-bt` for the local speaker; coming on,
    /// it takes over the loudness the local speaker had.
    #[tokio::test]
    async fn the_level_is_handed_over_in_both_directions() {
        let app = TestApp::new();
        let plugin = app.state.plugins.find::<Snapcast>();
        // Nothing is known about the speaker: nothing is handed over.
        plugin.clone().stop(&app.state);
        assert!(crate::db::kv_get(&app.state.db, "local_level").is_none());
        app.state.set_bt(70, true, true);
        plugin.clone().stop(&app.state);
        assert_eq!(
            crate::db::kv_get(&app.state.db, "local_level").as_deref(),
            Some("61 1")
        );
        // The local speaker was never in use: nothing to take over.
        plugin.clone().start(&app.state);
        assert_eq!(*plugin.first.chain.take_over.lock(), None);

        let fake = local::tests::Fake::new();
        fake.nodes(&[(42, 58, local::tests::BOX, "Volume: 0.80")]);
        let speaker = fake.local(&app.state.db, Some(local::tests::MAC));
        speaker.prepare().await;
        assert_eq!(fake.log(), "default 42, mute 42 1, volume 42 0.61");
        let quiet = Level {
            percent: 41,
            muted: false,
        };
        assert!(speaker.set_level(quiet).await);
        plugin.clone().start(&app.state);
        let want = Level {
            percent: 34,
            muted: false,
        };
        assert_eq!(*plugin.first.chain.take_over.lock(), Some(want));
        // A call to prayer that begins before `geb-bt` has it returns to it; the further
        // speakers take over nothing.
        assert_eq!(plugin.first.owed(), Some(want));
        let (id, chain) = (Some("kitchen".into()), plugin.first.chain.clone());
        assert_eq!(Speaker { id, chain }.owed(), None);
        plugin.first.chain.taken_over(&app.state.db);
        assert_eq!(plugin.first.owed(), None);
    }

    /// Nothing is known about the loudness of `geb-bt`, and Snapcast goes: its client left the
    /// node at 0.80, the loudest Snapcast can be. The local speaker must not take that for its
    /// level: it starts muted, at a quiet volume, so that it is never louder than before.
    #[tokio::test]
    async fn without_a_known_level_the_local_speaker_starts_muted_and_quiet() {
        let app = TestApp::new();
        let plugin = app.state.plugins.find::<Snapcast>();
        let kept = || crate::db::kv_get(&app.state.db, "local_level");
        plugin.clone().start(&app.state);
        assert_eq!(kept().as_deref(), Some("41 1"));
        assert_eq!(
            *plugin.first.chain.take_over.lock(),
            None,
            "nothing to take over"
        );
        let fake = local::tests::Fake::new();
        fake.nodes(&[(42, 58, local::tests::BOX, "Volume: 0.80")]);
        let speaker = fake.local(&app.state.db, Some(local::tests::MAC));
        speaker.prepare().await;
        assert_eq!(fake.log(), "default 42, mute 42 1, volume 42 0.41");
        // A level that is known stays.
        crate::db::kv_set(&app.state.db, "local_level", "25 0");
        crate::db::kv_set(&app.state.db, "local_in_use", "0");
        plugin.clone().start(&app.state);
        assert_eq!(kept().as_deref(), Some("25 0"));
    }

    /// A speaker muted while the local output drove it must be heard under Snapcast: there the
    /// mute is the one of `geb-bt` in snapserver, and only the script of the client touches the
    /// node. Runs the real script against the PipeWire of scripts.
    #[tokio::test]
    async fn the_client_unmutes_the_node_that_the_local_output_muted() {
        let app = TestApp::new();
        let fake = local::tests::Fake::new();
        fake.nodes(&[(42, 58, local::tests::BOX, "Volume: 0.30")]);
        let speaker = fake.local(&app.state.db, Some(local::tests::MAC));
        speaker.prepare().await;
        let muted = Level {
            percent: 30,
            muted: true,
        };
        assert!(speaker.set_level(muted).await);
        assert_eq!(fake.log(), "default 42, mute 42 1, volume 42 0.30");
        // Snapcast is switched on: the plugin takes the level and the mute over for `geb-bt` ...
        let plugin = app.state.plugins.find::<Snapcast>();
        plugin.clone().start(&app.state);
        let owed = plugin.first.chain.take_over.lock().unwrap();
        assert!(owed.muted);
        // ... and the client leaves the node open at its fixed volume.
        let here = std::env::current_dir().unwrap().join("packaging/libexec");
        let script = std::fs::read_to_string(here.join("geb-snapclient-run.sh")).unwrap();
        let script = script
            .replace("/usr/libexec/pidash/", &format!("{}/", here.display()))
            .replace("/etc/pidash/audio.conf", "/nonexistent/audio.conf")
            // The way that names the node among the arguments, whatever this machine has.
            .replace(
                "/etc/alsa/conf.d/50-pipewire.conf",
                "/nonexistent/alsa.conf",
            )
            .replace("/usr/bin/snapclient", "echo");
        let run = fake.dir().join("run.sh");
        crate::test_support::write_script(&run, &script);
        // No engine plays on the speaker any more.
        crate::test_support::write_script(&fake.dir().join("pw-link"), "#!/bin/sh\n");
        let path = format!("{}:/usr/bin:/bin", fake.dir().display());
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg(&run).env("PATH", path).kill_on_drop(true);
        let out = tokio::time::timeout(std::time::Duration::from_secs(20), cmd.output());
        let out = out.await.expect("the script hangs").unwrap();
        let started = String::from_utf8_lossy(&out.stdout);
        assert!(
            started.contains(&format!(
                "--soundcard {} --hostID geb-bt",
                local::tests::BOX
            )),
            "{started} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fake.log(), "volume 42 0.80, mute 42 0");
    }

    /// Switched off: its addresses are gone, nothing asks snapserver, and the level comes from the
    /// local speaker.
    #[tokio::test]
    async fn off_means_no_routes_and_the_local_speaker() {
        let off = TestApp::without_plugins();
        assert!(off.state.plugins.output().is_none());
        for (method, path) in [
            (Method::GET, "/api/v1/speakers"),
            (Method::POST, "/api/v1/speakers"),
            (Method::DELETE, "/api/v1/speakers/geb-bt-aabbccddeeff"),
            (Method::POST, "/api/v1/speakers/geb-bt-aabbccddeeff/volume"),
            (Method::GET, "/api/v1/audio/sync"),
            (Method::POST, "/api/v1/audio/sync"),
            (Method::POST, "/api/v1/audio/calibrate"),
        ] {
            let (status, _) = request(&off.router, method, path, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
        assert!(off.state.plugins.tasks(&off.state).is_empty());
        let switches = off.state.plugins.switches(&off.state.db).unwrap();
        let own = switches.iter().find(|s| s.id == ID).unwrap();
        assert!(!own.on && !own.missing && own.needs.is_none());
    }
}
