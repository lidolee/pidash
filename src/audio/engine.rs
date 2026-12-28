//! The engine thread: applies the decisions of the other audio modules to rodio. Built only with
//! the "audio" feature (see `mod engine` in `audio.rs`).

mod ambient;
mod commands;
mod event;
mod files;
pub(super) mod output;
mod plan_change;
mod radio_reader;
mod sounds;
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
use rodio::{Decoder, Sink, Source};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use self::output::{Opener, Output};
use self::radio_reader::{drain_live, RadioReader};
use self::sounds::SoundFiles;
use super::begun::Begun;
use super::broken::BrokenFiles;
use super::command::AudioCmd;
use super::health::{AudioStatus, Watch};
use super::leveled::Leveled;
use super::leveler::LiveLevels;
use super::lineup::{Entry, Id};
use super::queue::{name_of, upcoming, Buffered};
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
    /// All announcements around now and their order, recomputed only every few seconds to save CPU.
    announced: Vec<Announcement>,
    line: Vec<Entry>,
    line_calc: f64,
    /// The sound on the event sink.
    loaded: Option<Id>,
    /// The announcement in progress, also in the pause before what follows it.
    current: Option<Id>,
    /// What has begun or was stopped: new settings no longer change it.
    begun: Begun,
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
    /// `queue[qidx]` is the target of a jump and not loaded yet: it plays before the user's queue.
    target_next: bool,
    /// Resume after a restart: seek to this position (ms) in this file once it is loaded.
    resume: Option<(PathBuf, u64)>,
    /// "Up next" queue, plays before the playlist.
    user_queue: VecDeque<PathBuf>,
    /// What the sink has buffered, in playback order. The front entry is playing now; when the sink
    /// gets shorter, tracks have finished.
    buffered: Vec<Buffered>,
    /// Broken ambient files: do not decode them again on every tick.
    broken: BrokenFiles,
    /// Not one file of the list could be played at the last look, and the sink is empty: when to
    /// look again (monotonic). `None` = the list has something to play, or was not looked at yet.
    retry_at: Option<f64>,
}

/// Player transport for ambient ONLY (announcements are unaffected): pause state, skip/previous/seek
/// requests and the sleep timer.
struct Transport {
    paused: bool,
    /// Paused only until [`AudioCmd::AmbientRelease`]. Never set while the music plays.
    held: bool,
    skip_req: bool,
    prev_req: bool,
    seek_req: Option<u64>,
    /// Sleep timer: stop after the current track.
    stop_after: bool,
    /// Sleep timer: fade-out (start, duration).
    fade: Option<(f64, f64)>,
}

impl Transport {
    /// Someone's choice; it also ends a hold.
    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.held = false;
    }

    fn hold(&mut self) {
        self.held |= !self.paused;
        self.paused = true;
    }

    fn release(&mut self) {
        if self.held {
            self.set_paused(false);
        }
    }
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
    /// Puts a decoded track into the ambient sink, with loudness leveling.
    fn load(&mut self, sound: AudioFile, path: PathBuf, queued: bool, ambient: &Sink) {
        let track = Buffered {
            source: self.cur_source.clone(),
            path,
            duration: sound.total_duration(),
            queued,
        };
        let gain = self.gains.get(track.name()).copied();
        ambient.append(Leveled::new(sound, gain, self.normalize));
        self.buffered.push(track);
    }

    /// Clears the sink. Preloaded tracks from the user's queue go back to its front: they have not
    /// been heard yet.
    fn unload(&mut self, ambient: &Sink) {
        ambient.clear();
        for track in self.buffered.drain(..).skip(1).rev().filter(|t| t.queued) {
            self.user_queue.push_front(track.path);
        }
    }

    /// The file that plays first after an announcement that was already in progress at the start.
    fn first_up(&self) -> Option<&Path> {
        let resume = self.resume.as_ref().map(|(file, _)| file);
        let first = resume.or(self.plan_files.first());
        first.filter(|p| p.exists()).map(PathBuf::as_path)
    }

    /// Nothing is loaded and `shown`, the file the player names, is the song that waits for play.
    fn waiting_is_named(&self, shown: &str) -> bool {
        self.buffered.is_empty() && self.target().is_some_and(|t| name_of(t) == shown)
    }

    /// Position in the current track. As long as the one to resume has not been loaded, it is
    /// where that will continue: otherwise a second restart would start it over.
    fn position_ms(&self, ambient: &Sink) -> u64 {
        match &self.resume {
            Some((_, ms)) if self.buffered.is_empty() => *ms,
            _ => ambient.get_pos().as_millis() as u64,
        }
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
                announced: Vec::new(),
                line: Vec::new(),
                line_calc: f64::NEG_INFINITY,
                loaded: None,
                current: None,
                begun: Begun::after_restart(sh.status.stopped(), &sh.plugins.sounds()),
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
                target_next: false,
                resume: None,
                user_queue: VecDeque::new(),
                buffered: Vec::new(),
                broken: BrokenFiles::default(),
                retry_at: None,
            },
            transport: Transport {
                paused: false,
                held: false,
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

        if self.clock_gate(now, mono) == ClockGate::Unsynced {
            return;
        }

        self.refresh_events(now, mono);
        let scan = self.scan_events(now);
        let in_progress = scan.in_progress().is_some();
        self.signal_ducking(now, in_progress);

        if self.event.test_playing {
            // The calibration click: radio is not drained; live TV stays live.
            self.hold_stream(mono);
        } else {
            match &scan.active {
                // No latency offset: Snapcast compensates the output latency per client.
                Some(ev) => {
                    self.hold_ambient(mono);
                    self.play_event(ev, now, mono, master);
                }
                None => {
                    self.end_event();
                    match in_progress {
                        true => self.hold_ambient(mono),
                        false => self.play_ambient(now, mono, master, &scan),
                    }
                }
            }
        }

        self.watch_event(scan.active.as_ref(), now, mono);
        self.publish_preview();
        self.wait_for_next_cmd(ENGINE_TICK);
    }

    /// Without a trustworthy clock an announcement could be due at any moment, so nothing plays:
    /// ambient is muted, an announcement that has begun plays to its end, the engine waits, and the
    /// iteration ends ([`ClockGate::Unsynced`]). Music alone does not depend on the time of day.
    fn clock_gate(&mut self, now: f64, mono: f64) -> ClockGate {
        if !self.event.files.sounds.is_empty() && !(self.sh.clock_ok)() {
            self.finish_event_without_clock(now, mono);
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
        let list = &self.list;
        let files = self.stream.cur_stream.is_none();
        // A picked song that the player already names as the current one (`tick_paused`) is not
        // "up next" as well.
        let named = list.waiting_is_named(&self.sh.now_shared.read().file);
        let now = || {
            let target = list.target().filter(|_| !named);
            let preloaded = list.buffered.iter().skip(1).map(Buffered::name);
            let first = preloaded.chain(target.map(name_of));
            let queued = list.user_queue.iter();
            let qidx = list.qidx + usize::from(list.target().is_some());
            let (looping, shuffle) = (list.looping, list.shuffle);
            let next = upcoming(first, queued, &list.queue, qidx, looping, shuffle);
            next.filter(move |_| files)
        };
        let last = &mut self.preview.last_upcoming;
        if !now().eq(last.iter().map(|u| (u.file.as_str(), u.queued))) {
            let entry = |(file, queued): (&str, bool)| UpNext {
                file: file.to_string(),
                queued,
            };
            *last = now().map(entry).collect();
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
