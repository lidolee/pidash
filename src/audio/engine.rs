//! The engine thread: applies the decisions of the other audio modules to rodio. Built only with
//! the "audio" feature (see `mod engine` in `audio.rs`).

mod ambient;
mod commands;
mod event;
mod files;
pub(super) mod output;
mod plan_change;
mod radio_reader;
mod stream;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use rodio::Decoder;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use self::event::SoundFiles;
use self::output::{Opener, Output};
use self::radio_reader::{drain_live, RadioReader};
use super::broken::BrokenFiles;
use super::command::AudioCmd;
use super::health::{AudioStatus, Watch};
use super::leveled::Leveled;
use super::leveler::LiveLevels;
use super::queue::upcoming_list;
use super::radio::RadioSupervisor;
use super::state::{AmbientPlan, NowShared, UpNext};
use super::wait::{wait_for_cmd, CmdWait, ENGINE_TICK, UNSYNCED_TICK};
use crate::announce::Announcement;
use crate::config::Settings;
use crate::media::feed::{Feed, Feeds};
use crate::plugins::Plugins;

fn shuffle_vec(v: &mut [PathBuf]) {
    // Small dependency-free xorshift PRNG, seeded from the clock.
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15)
        | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let j = (x % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

type AudioFile = Decoder<BufReader<File>>;

fn decode(path: &PathBuf) -> Option<AudioFile> {
    let f = File::open(path).ok()?;
    Decoder::new(BufReader::new(f)).ok()
}

/// Seconds of fade-out and fade-in around announcements.
const DUCK: f64 = 10.0;

/// Pause between an announcement and its follower. NO ambient plays in this window; it is real
/// silence.
const GAP: f64 = 5.0;

/// The shared handles and the command channel (see `spawn_with_heartbeat`).
struct Handles {
    plugins: Plugins,
    rx: UnboundedReceiver<AudioCmd>,
    settings: Arc<RwLock<Settings>>,
    test_event: Arc<RwLock<Option<Announcement>>>,
    plan: Arc<RwLock<AmbientPlan>>,
    duck_tx: UnboundedSender<bool>,
    now_shared: NowShared,
    beat: Arc<crate::health::Heartbeat>,
    /// The sound of sources that have a pipeline of their own, by the prefix of those sources.
    feeds: Feeds,
    status: Arc<AudioStatus>,
    /// Can the system clock be trusted?
    clock_ok: fn() -> bool,
}

impl Handles {
    /// The feed that brings the sound of `stream`, if it is a source of that kind.
    fn feed(&self, stream: Option<&str>) -> Option<&Arc<Feed>> {
        let mut feeds = self.feeds.iter();
        feeds.find_map(|(prefix, feed)| crate::media::id_in(prefix, stream?).map(|_| feed))
    }
}

/// Radio and live TV on the ambient sink.
struct StreamState {
    /// The ffmpeg reader or live TV channel for `cur_stream`.
    radio_reader: Option<RadioReader>,
    radio_sup: RadioSupervisor,
    /// URL of the active stream. If set, the engine streams to the ambient sink instead of playing
    /// the file queue; ducking and pause work the same because the sink is the same.
    cur_stream: Option<String>,
    /// A feed and its generation whose channel has ended (sender gone). Once the sink has drained,
    /// its supervisor is told that the video is over.
    live_done: Option<(Arc<Feed>, u64)>,
    /// Loudness leveling of live sources (remembers the gain per station).
    levels: LiveLevels,
    /// ffmpeg of the core ([`crate::tools::Tools::ffmpeg`]): radio needs no feature for it.
    ffmpeg: PathBuf,
}

/// Announcements, test playback and the signal for Bluetooth ducking.
struct EventState {
    /// Sound files with their durations (otherwise every tick would decode them).
    files: SoundFiles,
    /// Events, recomputed only every few seconds to save CPU.
    evs: Vec<Announcement>,
    /// What follows them, with its start.
    followers: Vec<Announcement>,
    evs_calc: f64,
    cur_event_epoch: i64,
    /// Stopped by hand: start and end, including the follower.
    stopped: (i64, i64),
    /// File not playable: earliest time (monotonic) for another attempt.
    retry_at: f64,
    watch: Watch,
    test_playing: bool,
    /// Bluetooth ducking: whether the btduck task was told "on", and when the last heartbeat was
    /// sent.
    duck_on: bool,
    last_hb: f64,
}

/// Ambient queue from the AmbientPlan, plus the user's queue and the preloaded tracks. Snapcast
/// keeps the clients in sync, so this just plays gaplessly and starts over at the end of the list
/// (reshuffled if shuffle is on).
struct Playlist {
    plan_ver: u64,
    queue: Vec<PathBuf>,
    /// The UNSHUFFLED file list the current `queue` was built from. `classify_plan_change` compares
    /// prefixes against it to tell append from reset.
    plan_files: Vec<PathBuf>,
    qidx: usize,
    shuffle: bool,
    /// Repeat, on by default (the plan loops forever). Off = stop at the end of the list. Switched
    /// live by AudioCmd::AmbientLoop.
    looping: bool,
    /// The source that is playing.
    cur_source: String,
    /// Loudness gains (from the plan).
    gains: HashMap<String, f32>,
    /// Leveling enabled (from the plan; also applies to live sources).
    normalize: bool,
    /// "Play this track": target and time of arrival (monotonic). Applied only once the target is
    /// in the current plan (decide_jump).
    pending_jump: Option<(PathBuf, f64)>,
    /// Resume after a restart: seek here after the jump.
    resume_seek: Option<(String, u64)>,
    /// "Up next" queue, plays before the playlist.
    user_queue: VecDeque<PathBuf>,
    /// What the sink has buffered, in playback order: source, file name and duration (if the
    /// decoder knows it). The front entry is playing now; when the sink gets shorter, tracks have
    /// finished. The duration is used to preload shortly before the end (wants_preload).
    buf_files: VecDeque<(String, String, Option<Duration>)>,
    /// Broken ambient files: do not decode them again on every tick.
    broken: BrokenFiles,
}

/// Player transport for ambient ONLY (announcements are unaffected): pause state, skip/previous/seek
/// requests and the sleep timer.
struct Transport {
    paused: bool,
    skip_req: bool,
    prev_req: bool,
    seek_req: Option<u64>,
    /// Sleep timer: stop after the current track.
    stop_after: bool,
    /// Sleep timer: fade-out (start, duration).
    fade: Option<(f64, f64)>,
}

/// The last published "up next" preview.
struct Preview {
    last_upcoming: Vec<UpNext>,
    queue_rev: u64,
}

/// State of the engine loop; [`Engine::tick`] is one iteration.
///
/// Field order is drop order (the engine only ends by panicking): first the stream reader (which
/// stops ffmpeg), then the sinks and the output device, and last the channels and shared handles.
struct Engine {
    /// A command that arrived while waiting is handled first in the next iteration.
    pending: Option<AudioCmd>,
    /// Small current-thread runtime, only for `timeout(rx.recv())`: waiting for a command instead
    /// of sleeping keeps the engine responsive.
    wait_rt: Option<tokio::runtime::Runtime>,
    /// Monotonic time for backoff and watchdogs, independent of NTP jumps.
    mono_origin: Instant,
    stream: StreamState,
    event: EventState,
    list: Playlist,
    transport: Transport,
    preview: Preview,
    out: Output,
    sh: Handles,
}

/// May this iteration continue? See [`Engine::clock_gate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClockGate {
    Synced,
    /// Time of day unknown and the wait is already over: the iteration ends here.
    Unsynced,
}

impl Playlist {
    /// The track with loudness leveling (for the ambient sink only).
    fn leveled(&self, d: AudioFile, name: &str) -> Leveled<AudioFile> {
        Leveled::new(d, self.gains.get(name).copied(), self.normalize)
    }
}

impl Engine {
    /// Initial state. The output device opens in the background (`output`); without one the loop
    /// still runs (commands, heartbeat).
    fn new(sh: Handles, sounds: [PathBuf; 2], opener: Opener) -> Self {
        let mono_origin = Instant::now();
        let wait_rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .map_err(
                |e| tracing::warn!(error = %e, "Audio: no command runtime, using a fixed tick"),
            )
            .ok();

        Self {
            pending: None,
            wait_rt,
            mono_origin,
            stream: StreamState {
                radio_reader: None,
                radio_sup: RadioSupervisor::new(),
                cur_stream: None,
                live_done: None,
                levels: LiveLevels::default(),
                ffmpeg: crate::tools::Tools::from_env().ffmpeg(),
            },
            event: EventState {
                files: SoundFiles::new(sh.plugins.sounds(), sounds),
                evs: Vec::new(),
                followers: Vec::new(),
                evs_calc: f64::NEG_INFINITY,
                cur_event_epoch: i64::MIN,
                stopped: (i64::MIN, i64::MIN),
                retry_at: 0.0,
                watch: Watch::default(),
                test_playing: false,
                duck_on: false,
                last_hb: f64::NEG_INFINITY,
            },
            list: Playlist {
                plan_ver: u64::MAX,
                queue: Vec::new(),
                plan_files: Vec::new(),
                qidx: 0,
                shuffle: false,
                looping: true,
                cur_source: String::new(),
                gains: HashMap::new(),
                normalize: true,
                pending_jump: None,
                resume_seek: None,
                user_queue: VecDeque::new(),
                buf_files: VecDeque::new(),
                broken: BrokenFiles::default(),
            },
            transport: Transport {
                paused: false,
                skip_req: false,
                prev_req: false,
                seek_req: None,
                stop_after: false,
                fade: None,
            },
            preview: Preview {
                last_upcoming: Vec::new(),
                queue_rev: 0,
            },
            out: Output::start(sh.status.clone(), opener),
            sh,
        }
    }

    fn tick(&mut self) {
        self.tick_at(unix_now(), self.mono_origin.elapsed().as_secs_f64());
    }

    /// One iteration of the engine loop at wall clock time `now`.
    fn tick_at(&mut self, now: f64, mono: f64) {
        // Sign of life for /healthz and the systemd watchdog, once per iteration, even while the
        // clock is not synchronized.
        self.sh.beat.beat();
        self.out.assert_running();
        // Read only the volume: the full settings are cloned every 2 s in `refresh_events`, not on
        // every 100 ms tick.
        let master = self.sh.settings.read().volume();
        self.handle_commands(mono);

        // No Bluetooth latency offset: Snapcast compensates output latency per client.
        let a_now = now;

        if self.clock_gate(mono) == ClockGate::Unsynced {
            return;
        }

        self.refresh_events(now, mono);
        let (scan, active) = self.scan_active_event(now);
        self.signal_ducking(now, &scan);

        if !self.event.test_playing {
            if let Some(ev) = &active {
                self.play_event(ev, a_now, mono, master);
            } else {
                self.play_ambient(now, mono, master, &scan);
            }
        } else {
            // Test playback: radio is not drained; live TV stays live.
            self.hold_stream(mono);
        }

        self.watch_event(&scan, active.as_ref(), mono);
        self.publish_preview();
        self.wait_for_next_cmd(ENGINE_TICK);
    }

    /// Without a trustworthy clock an announcement could be due at any moment, so nothing plays:
    /// ambient is muted, the engine waits, and the iteration ends ([`ClockGate::Unsynced`]). Music
    /// alone does not depend on the time of day.
    fn clock_gate(&mut self, mono: f64) -> ClockGate {
        if !self.event.files.sounds.is_empty() && !(self.sh.clock_ok)() {
            self.out.ambient.set_volume(0.0);
            // Do not hold up live TV (see live_feed): drain it silently.
            self.hold_stream(mono);
            self.wait_for_next_cmd(UNSYNCED_TICK);
            return ClockGate::Unsynced;
        }
        ClockGate::Synced
    }

    /// The stream is not being played right now: drain live TV silently and suspend the stall
    /// watchdog.
    fn hold_stream(&mut self, mono: f64) {
        drain_live(
            &mut self.stream.radio_reader,
            self.sh.feed(self.stream.cur_stream.as_deref()),
            &self.out.ambient,
            mono,
        );
        self.stream.radio_sup.hold(mono);
    }

    /// Publishes the "up next" preview in EVERY state (even paused or during an announcement);
    /// changes increment queue_rev.
    fn publish_preview(&mut self) {
        let upcoming = if self.stream.cur_stream.is_some() {
            Vec::new()
        } else {
            let preloaded: Vec<String> = self
                .list
                .buf_files
                .iter()
                .skip(1)
                .map(|b| b.1.clone())
                .collect();
            let uq: Vec<PathBuf> = self.list.user_queue.iter().cloned().collect();
            upcoming_list(
                &preloaded,
                &uq,
                &self.list.queue,
                self.list.qidx,
                self.list.looping,
                self.list.shuffle,
            )
        };
        if upcoming != self.preview.last_upcoming {
            self.preview.last_upcoming = upcoming;
            self.preview.queue_rev = self.preview.queue_rev.wrapping_add(1);
            let mut n = self.sh.now_shared.write();
            n.upcoming = self.preview.last_upcoming.clone();
            n.queue_rev = self.preview.queue_rev;
        }
        let t = &self.transport;
        let n = self.sh.now_shared.read();
        if (n.stop_after_current, n.user_paused) != (t.stop_after, t.paused) {
            drop(n);
            let mut n = self.sh.now_shared.write();
            n.stop_after_current = t.stop_after;
            n.user_paused = t.paused;
        }
    }

    /// Waits on the command channel instead of sleeping: commands (pause/skip/seek) take effect at
    /// once, and the tick stays <= `timeout`.
    fn wait_for_next_cmd(&mut self, timeout: Duration) {
        if let CmdWait::Cmd(c) = wait_for_cmd(self.wait_rt.as_ref(), &mut self.sh.rx, timeout) {
            self.pending = Some(c);
        }
    }
}

#[allow(clippy::too_many_arguments)] // same handles as spawn_with_heartbeat
pub(super) fn engine_thread(
    rx: UnboundedReceiver<AudioCmd>,
    plugins: Plugins,
    settings: Arc<RwLock<Settings>>,
    test_event: Arc<RwLock<Option<Announcement>>>,
    plan: Arc<RwLock<AmbientPlan>>,
    duck_tx: UnboundedSender<bool>,
    now_shared: NowShared,
    beat: Arc<crate::health::Heartbeat>,
    feeds: Feeds,
    opener: Opener,
    status: Arc<AudioStatus>,
) -> std::thread::JoinHandle<()> {
    let handles = Handles {
        rx,
        plugins,
        settings,
        test_event,
        plan,
        duck_tx,
        now_shared,
        beat,
        feeds,
        status,
        clock_ok: || crate::clock_trust::clock_state().plays(),
    };
    std::thread::Builder::new()
        .name("audio".to_string())
        .spawn(move || {
            let sounds = crate::announce::sound_dirs();
            let mut engine = Engine::new(handles, sounds, opener);
            loop {
                engine.tick();
            }
        })
        .expect("could not start the audio engine")
}
