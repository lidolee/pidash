//! Additional Bluetooth speakers besides the first one (`geb-bt`, `geb-snapclient.service`).
//!
//! Each gets its own snapclient with its own ID; snapserver remembers volume and latency per ID.
//! Only with `PIDASH_OUTPUT=direct`: on the PipeWire path `geb-route` reroutes every output.
//!
//! The first speaker and the call to prayer depend on none of this.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Child;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::audio::{conf, first_speaker, mac};
use crate::backoff::Backoff;
use crate::db::{self, Db};
use crate::error::AppError;
use crate::output::pipewire::{Node, Programs};
use crate::process::{run as run_tool, RunOpts};
use crate::AppState;

const KV: &str = "speakers";
/// An adapter holds at most 7 connections, one of which is the first speaker.
const MAX: usize = 6;
const MAX_NAME: usize = 40;
const STEP: Duration = Duration::from_secs(3);
/// How long a snapclient must run to count as healthy.
const STABLE: Duration = Duration::from_secs(60);
const CONNECT: Duration = Duration::from_secs(30);
/// The ALSA device "pipewire", from the package pipewire-alsa.
const ALSA_PIPEWIRE: &str = "/etc/alsa/conf.d/50-pipewire.conf";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    pub mac: String,
    pub name: String,
}

impl Speaker {
    /// ID at snapserver.
    pub fn id(&self) -> String {
        format!("geb-bt-{}", self.mac.replace(':', "").to_lowercase())
    }
}

/// Are additional speakers possible on this device?
pub fn available() -> bool {
    conf().direct
}

fn parse(json: Option<&str>) -> Vec<Speaker> {
    json.and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default()
}

pub fn list(db: &Db) -> Vec<Speaker> {
    parse(db::kv_get(db, KV).as_deref())
}

/// The speakers that should be playing now. `geb-snapclient` serves the first one.
pub fn active(db: &Db) -> Vec<Speaker> {
    if !available() {
        return Vec::new();
    }
    let mut all = list(db);
    let first = first_speaker();
    all.retain(|s| Some(&s.mac) != first.as_ref());
    all
}

/// Is this an additional speaker, also while it is the first one as well? On a device where these
/// are not `possible` a list from before means nothing.
pub fn uses(db: &Db, address: &str, possible: bool) -> bool {
    possible && list(db).iter().any(|s| s.mac == address)
}

/// Changes the list in one step; on an error it stays as it is.
fn change<T>(
    db: &Db,
    f: impl FnOnce(&mut Vec<Speaker>) -> Result<T, AppError>,
) -> Result<T, AppError> {
    let mut result = Err(AppError::NotFound("unknown device".into()));
    db::try_kv_update(db, KV, |old| {
        let mut all = parse(old.as_deref());
        result = f(&mut all);
        match (&result, serde_json::to_string(&all)) {
            (Ok(_), Ok(json)) => vec![(KV.into(), json)],
            _ => Vec::new(),
        }
    })?;
    result
}

pub fn add(db: &Db, address: &str, name: &str) -> Result<Speaker, AppError> {
    let mac = mac(address).ok_or_else(|| AppError::BadRequest("Not a Bluetooth address".into()))?;
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    if name.is_empty() {
        return Err(AppError::BadRequest("name is required".into()));
    }
    let new = Speaker { mac, name };
    change(db, |all| {
        if first_speaker().as_ref() == Some(&new.mac) || all.iter().any(|s| s.mac == new.mac) {
            return Err(AppError::Conflict("already exists".into()));
        }
        if all.len() >= MAX {
            return Err(AppError::Conflict("Too many Bluetooth speakers".into()));
        }
        all.push(new.clone());
        Ok(new)
    })
}

pub fn remove(db: &Db, id: &str) -> Result<(), AppError> {
    change(db, |all| {
        let before = all.len();
        all.retain(|s| s.id() != id);
        match all.len() < before {
            true => Ok(()),
            false => Err(AppError::NotFound("unknown device".into())),
        }
    })
}

/// Keeps the snapclients running and connects what is missing.
pub async fn run(state: Arc<AppState>) {
    if !available() {
        return std::future::pending().await;
    }
    let alsa = Path::new(ALSA_PIPEWIRE).exists();
    if !alsa {
        // The package requires pipewire-alsa whenever snapclient is installed (pidash.spec).
        tracing::warn!(
            missing = ALSA_PIPEWIRE,
            "Speaker: pipewire-alsa is missing, playing through PulseAudio: expect cuts in the music"
        );
    }
    let mut runner = Runner::new(Programs::default(), alsa);
    let mut tick = tokio::time::interval(STEP);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let praying = state.now_playing.read().announcing();
        runner.step(&active(&state.db), praying).await;
    }
}

struct Client {
    child: Child,
    node: Node,
    since: Instant,
}

struct Slot {
    client: Option<Client>,
    /// Earliest time of the next start or connection attempt.
    start_at: Instant,
    start_wait: Backoff,
    connect_at: Instant,
    connect_wait: Backoff,
}

impl Slot {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            client: None,
            start_at: now,
            start_wait: Backoff::new(STEP, Duration::from_secs(60)),
            connect_at: now,
            connect_wait: Backoff::new(CONNECT, Duration::from_secs(600)),
        }
    }
}

struct Runner {
    tools: Programs,
    /// Play through [`ALSA_PIPEWIRE`]; without it through PulseAudio.
    alsa: bool,
    slots: HashMap<String, Slot>,
    /// The running connection attempt: only one at a time, because searching occupies the radio.
    connecting: Option<JoinHandle<()>>,
}

impl Runner {
    fn new(tools: Programs, alsa: bool) -> Self {
        Self {
            tools,
            alsa,
            slots: HashMap::new(),
            connecting: None,
        }
    }

    async fn step(&mut self, speakers: &[Speaker], praying: bool) {
        // Whoever drops off the list goes silent: `kill_on_drop`.
        self.slots
            .retain(|mac, _| speakers.iter().any(|s| s.mac == *mac));
        if self.connecting.as_ref().is_some_and(|c| c.is_finished()) {
            self.connecting = None;
        }
        // During the call to prayer the radio belongs to the speakers already playing.
        if praying || speakers.is_empty() {
            if let Some(c) = self.connecting.take() {
                c.abort();
            }
        }
        if speakers.is_empty() {
            return;
        }
        // If PipeWire does not answer, everything stays as it is.
        let Some(nodes) = self.tools.nodes().await else {
            return;
        };
        for s in speakers {
            let prefix = format!("bluez_output.{}", s.mac.replace(':', "_"));
            let node = nodes.iter().find(|n| n.name.starts_with(&prefix));
            let slot = self.slots.entry(s.mac.clone()).or_insert_with(Slot::new);
            slot.check(s, node);
            match node {
                Some(node) => {
                    slot.connect_wait.reset();
                    slot.connect_at = Instant::now();
                    if slot.client.is_none() && slot.start_at <= Instant::now() {
                        slot.start(&self.tools, self.alsa, s, node).await;
                    }
                }
                None if !praying
                    && self.connecting.is_none()
                    && slot.connect_at <= Instant::now() =>
                {
                    slot.connect_at = Instant::now() + slot.connect_wait.next_delay();
                    self.connecting = Some(connect(&self.tools, &s.mac));
                }
                None => {}
            }
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        if let Some(c) = self.connecting.take() {
            c.abort();
        }
    }
}

impl Slot {
    /// Removes a snapclient that has ended or whose output no longer exists.
    fn check(&mut self, s: &Speaker, node: Option<&Node>) {
        let Some(c) = &mut self.client else { return };
        let ended = !matches!(c.child.try_wait(), Ok(None));
        if !ended && node == Some(&c.node) {
            if c.since.elapsed() >= STABLE {
                self.start_wait.reset();
            }
            return;
        }
        if ended {
            let wait = self.start_wait.next_delay();
            self.start_at = Instant::now() + wait;
            tracing::warn!(speaker = %s.name, ?wait, "Speaker: snapclient ended, retrying");
        } else {
            tracing::info!(speaker = %s.name, "Speaker: output gone or changed");
        }
        self.client = None;
    }

    async fn start(&mut self, tools: &Programs, alsa: bool, s: &Speaker, node: &Node) {
        // As with the first speaker: volume and mute are controlled in Snapcast, the hardware
        // level is fixed and open. The node may have been muted while it was the local output.
        let _ = tools.ask("wpctl", &["set-volume", &node.id, "0.80"]).await;
        let _ = tools.ask("wpctl", &["set-mute", &node.id, "0"]).await;
        let id = s.id();
        // Why ALSA, and what the two variables do: packaging/libexec/geb-snapclient-run.sh.
        let (player, card) = if alsa {
            ("alsa", "pipewire")
        } else {
            ("pulse", node.name.as_str())
        };
        let args = [
            "--player",
            player,
            "--soundcard",
            card,
            "--hostID",
            &id,
            "--mixer",
            "software",
            "tcp://127.0.0.1:1704",
        ];
        let spawned = tools
            .command("snapclient", &args)
            .env("PIPEWIRE_NODE", &node.name)
            .env(
                "PIPEWIRE_PROPS",
                "{ node.dont-fallback=true node.linger=true }",
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        match spawned {
            Ok(child) => {
                tracing::info!(speaker = %s.name, "Speaker: snapclient started");
                self.client = Some(Client {
                    child,
                    node: node.clone(),
                    since: Instant::now(),
                });
            }
            Err(e) => {
                self.start_at = Instant::now() + self.start_wait.next_delay();
                tracing::warn!(speaker = %s.name, error = %e, "Speaker: could not start snapclient");
            }
        }
    }
}

/// `trust` allows the speaker to connect by itself in the future.
fn connect(tools: &Programs, mac: &str) -> JoinHandle<()> {
    let trust = tools.command("bluetoothctl", &["trust", mac]);
    let connect = tools.command("bluetoothctl", &["connect", mac]);
    tokio::spawn(async move {
        let opts = RunOpts::new(CONNECT).max_output(4096);
        let _ = run_tool(trust, opts.clone()).await;
        let _ = run_tool(connect, opts).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11:22:33:44:55:66";
    const B: &str = "AA:BB:CC:DD:EE:FF";

    fn speaker(mac: &str) -> Speaker {
        let name = "Kitchen".into();
        Speaker {
            mac: mac.into(),
            name,
        }
    }

    fn message<T: std::fmt::Debug>(r: Result<T, AppError>) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn add_and_remove_entries() {
        let db = db::open_in_memory();
        let new = add(&db, "aa:bb:cc:dd:ee:ff", "  Kitchen ").unwrap();
        assert_eq!(new, speaker(B));
        assert_eq!(new.id(), "geb-bt-aabbccddeeff");
        assert!(message(add(&db, B, "Bathroom")).contains("already exists"));
        assert!(message(add(&db, "nonsense", "Bathroom")).contains("Bluetooth address"));
        assert!(message(add(&db, A, "  ")).contains("name is required"));
        for i in 1..MAX {
            add(&db, &format!("11:22:33:44:55:0{i}"), "x").unwrap();
        }
        assert!(message(add(&db, A, "x")).contains("Too many"));
        assert_eq!(list(&db).len(), MAX);

        assert!(message(remove(&db, "geb-bt")).contains("unknown device"));
        remove(&db, "geb-bt-aabbccddeeff").unwrap();
        assert_eq!(list(&db).len(), MAX - 1);
        assert!(!list(&db).contains(&speaker(B)));
        let listed = "11:22:33:44:55:01";
        assert!(uses(&db, listed, true) && !uses(&db, listed, false) && !uses(&db, B, true));
        // A device without `PIDASH_OUTPUT=direct` leaves the list unused.
        assert!(active(&db).is_empty());
    }

    /// Fake programs that log their calls.
    struct Fakes(tempfile::TempDir);

    impl Fakes {
        fn new() -> (Self, Runner) {
            Self::with(false)
        }

        fn with(alsa: bool) -> (Self, Runner) {
            let dir = tempfile::tempdir().unwrap();
            let at = dir.path().display();
            for (name, body) in [
                ("pw-cli", format!("cat {at}/nodes")),
                ("wpctl", format!("echo wpctl $* >> {at}/log")),
                (
                    "snapclient",
                    format!(
                        "echo snapclient $4 $6 $$ >> {at}/log\necho played $2 $4 $PIPEWIRE_NODE $PIPEWIRE_PROPS >> {at}/log\n[ -e {at}/crash ] && exit 1\nexec sleep 300"
                    ),
                ),
                (
                    "bluetoothctl",
                    format!("echo $* >> {at}/log\n[ $1 = trust ] || exec sleep 300"),
                ),
            ] {
                crate::test_support::write_script(&dir.path().join(name), &body);
            }
            let runner = Runner::new(Programs::fake(dir.path()), alsa);
            let fakes = Self(dir);
            fakes.nodes(&[]);
            (fakes, runner)
        }

        fn nodes(&self, names: &[&str]) {
            let node =
                |(i, n): (usize, &&str)| format!("\tid {i}, type x\n\t\tnode.name = \"{n}\"\n");
            let text: String = names.iter().enumerate().map(node).collect();
            std::fs::write(self.0.path().join("nodes"), text).unwrap();
        }

        /// Waits until the log has `n` lines starting with `start`.
        async fn wait(&self, start: &str, n: usize) -> Vec<String> {
            for _ in 0..500 {
                let lines = self.lines(start);
                if lines.len() >= n {
                    assert_eq!(lines.len(), n, "{lines:?}");
                    return lines;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("{n}× {start}: {:?}", self.lines(""));
        }

        fn lines(&self, start: &str) -> Vec<String> {
            let log = std::fs::read_to_string(self.0.path().join("log")).unwrap_or_default();
            let hits = log.lines().filter(|l| l.starts_with(start));
            hits.map(String::from).collect()
        }
    }

    /// Waits until the process from a `snapclient` line is gone.
    async fn gone(line: &str) {
        let pid = line.rsplit(' ').next().unwrap();
        for _ in 0..500 {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
            if stat.is_empty() || stat.contains(") Z ") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still running: {line}");
    }

    const NODE_A: &str = "bluez_output.11_22_33_44_55_66.1";
    const NODE_B: &str = "bluez_output.AA_BB_CC_DD_EE_FF.1";

    #[tokio::test]
    async fn every_speaker_has_its_own_snapclient() {
        let (fakes, mut r) = Fakes::new();
        let both = [speaker(A), speaker(B)];
        // An unrelated speaker (the first one, `geb-bt`) is left alone.
        fakes.nodes(&["bluez_output.00_00_00_00_00_00.1", NODE_A, NODE_B]);
        r.step(&both, false).await;
        let started = fakes.wait("snapclient", 2).await;
        for (node, id) in [
            (NODE_A, "geb-bt-112233445566"),
            (NODE_B, "geb-bt-aabbccddeeff"),
        ] {
            let line = format!("snapclient {node} {id} ");
            assert!(started.iter().any(|l| l.starts_with(&line)), "{started:?}");
        }
        assert_eq!(
            fakes.lines("wpctl"),
            [
                "wpctl set-volume 1 0.80",
                "wpctl set-mute 1 0",
                "wpctl set-volume 2 0.80",
                "wpctl set-mute 2 0"
            ]
        );
        r.step(&both, true).await;
        fakes.wait("snapclient", 2).await;

        // PipeWire does not answer: playback continues.
        std::fs::remove_file(fakes.0.path().join("nodes")).unwrap();
        r.step(&both, false).await;
        assert!(r.slots.values().all(|s| s.client.is_some()));

        // A is switched off, B is removed.
        fakes.nodes(&[NODE_B]);
        r.step(&both, true).await;
        let of = |node: &str| started.iter().find(|l| l.contains(node)).unwrap();
        gone(of(NODE_A)).await;
        assert!(r.slots[B].client.is_some());
        r.step(&both[..1], true).await;
        gone(of(NODE_B)).await;
        assert!(
            fakes.lines("connect").is_empty(),
            "never during the call to prayer"
        );
    }

    #[tokio::test]
    async fn plays_through_alsa_on_its_own_node_only() {
        for (alsa, how) in [
            (true, "alsa pipewire".to_string()),
            (false, format!("pulse {NODE_A}")),
        ] {
            let (fakes, mut r) = Fakes::with(alsa);
            fakes.nodes(&["bluez_output.00_00_00_00_00_00.1", NODE_A]);
            r.step(&[speaker(A)], false).await;
            let props = "{ node.dont-fallback=true node.linger=true }";
            assert_eq!(
                fakes.wait("played", 1).await,
                [format!("played {how} {NODE_A} {props}")]
            );
        }
    }

    #[tokio::test]
    async fn crashed_snapclient_returns_after_a_delay() {
        let (fakes, mut r) = Fakes::new();
        let one = [speaker(A)];
        fakes.nodes(&[NODE_A]);
        std::fs::write(fakes.0.path().join("crash"), "").unwrap();
        r.step(&one, false).await;
        gone(&fakes.wait("snapclient", 1).await[0]).await;
        while r.slots[A].client.is_some() {
            r.step(&one, false).await;
        }
        assert!(r.slots[A].start_at > Instant::now());
        r.step(&one, false).await;
        fakes.wait("snapclient", 1).await;
        r.slots.get_mut(A).unwrap().start_at = Instant::now();
        r.step(&one, false).await;
        fakes.wait("snapclient", 2).await;
    }

    #[tokio::test]
    async fn missing_speakers_are_connected_one_at_a_time_and_never_during_the_call() {
        let (fakes, mut r) = Fakes::new();
        let both = [speaker(A), speaker(B)];
        r.step(&both, true).await;
        assert!(r.connecting.is_none());
        r.step(&both, false).await;
        fakes.wait("connect", 1).await;
        r.step(&both, false).await;
        assert_eq!(fakes.lines("connect"), [format!("connect {A}")]);
        // The call to prayer cancels the search.
        r.step(&both, true).await;
        assert!(r.connecting.is_none());
        // Then it is B's turn; A waits for its delay.
        r.step(&both, false).await;
        assert_eq!(fakes.wait("connect", 2).await[1], format!("connect {B}"));
        assert!(r.slots[A].connect_at > Instant::now());
    }
}
