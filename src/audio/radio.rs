//! The radio reader as the engine sees it: restart decisions, ffmpeg arguments and classification
//! of the running stream.

use std::time::Duration;

use crate::backoff::Backoff;

/// Initial and maximum delay between radio restarts.
pub const RADIO_BACKOFF_MIN: Duration = Duration::from_secs(1);
pub const RADIO_BACKOFF_MAX: Duration = Duration::from_secs(60);
/// How long a reader must deliver chunks before the backoff is reset. The first chunk alone is not
/// enough: a station that drops again after 1 s would otherwise be restarted every second forever.
pub const RADIO_STABLE_SECS: f64 = 10.0;
/// No chunk for this long despite a live reader = the stream hangs (half-open connection) -> drop
/// the reader. Deliberately > `-rw_timeout` (15 s), so that ffmpeg gives up first and the watchdog
/// is only the fallback.
pub const RADIO_STALL_SECS: f64 = 20.0;
/// `-rw_timeout` for ffmpeg in MICROseconds (ffmpeg protocol option "Maximum time to wait for
/// (network) read/write operations to complete, in microseconds"; applies to the tcp/tls layer
/// below http/https). 15 s.
pub const RADIO_RW_TIMEOUT_US: u64 = 15_000_000;

/// State of the radio reader as the engine sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum ReaderState {
    /// No reader.
    Absent,
    /// The reader is alive (channel connected).
    Alive,
    /// Channel disconnected: ffmpeg has ended.
    Disconnected,
}

/// What the engine should do with the radio reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub enum RadioAction {
    Wait,
    /// Start a new reader (then call `on_spawned` or `on_spawn_failed`).
    Spawn,
    /// Drop the reader (kill and reap on drop); restart only after the backoff.
    Drop,
}

/// Decides when to restart the radio reader: exponential backoff instead of a restart on every 100
/// ms tick, plus a stall watchdog.
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct RadioSupervisor {
    backoff: Backoff,
    next_spawn_at: f64,
    progress_at: f64,
    first_chunk_at: Option<f64>,
    last_chunk_at: f64,
    /// The wait before the next start is the longest there is, see [`RadioSupervisor::gave_up`].
    slow: bool,
}

impl Default for RadioSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl RadioSupervisor {
    /// Fresh state: the first start happens at once.
    pub fn new() -> Self {
        Self {
            backoff: Backoff::new(RADIO_BACKOFF_MIN, RADIO_BACKOFF_MAX),
            next_spawn_at: f64::NEG_INFINITY,
            progress_at: 0.0,
            first_chunk_at: None,
            last_chunk_at: f64::INFINITY,
            slow: false,
        }
    }

    /// Seconds without audio from the station, counted from the first attempt to start its reader (0
    /// while held).
    pub fn silent_for(&self, now: f64) -> f64 {
        (now - self.last_chunk_at).max(0.0)
    }

    /// Has the station failed for good? The fast restarts are used up: the wait before the next one
    /// has grown to [`RADIO_BACKOFF_MAX`], and from here on the station is only called once per
    /// such wait. Over with the first sound that arrives.
    pub fn gave_up(&self) -> bool {
        self.slow
    }

    fn schedule_retry(&mut self, now: f64) {
        let wait = self.backoff.next_delay();
        self.slow = wait >= RADIO_BACKOFF_MAX;
        self.next_spawn_at = now + wait.as_secs_f64();
        self.first_chunk_at = None;
    }

    /// Decision for this tick.
    pub fn tick(&mut self, now: f64, state: ReaderState) -> RadioAction {
        match state {
            ReaderState::Absent if now >= self.next_spawn_at => RadioAction::Spawn,
            ReaderState::Absent => RadioAction::Wait,
            ReaderState::Disconnected => {
                self.schedule_retry(now);
                RadioAction::Drop
            }
            ReaderState::Alive if now - self.progress_at > RADIO_STALL_SECS => {
                self.schedule_retry(now);
                RadioAction::Drop
            }
            ReaderState::Alive => RadioAction::Wait,
        }
    }

    /// The reader was started.
    pub fn on_spawned(&mut self, now: f64) {
        self.progress_at = now;
        self.last_chunk_at = self.last_chunk_at.min(now);
        self.first_chunk_at = None;
    }

    /// Starting failed (ffmpeg missing or similar): retry after the backoff.
    pub fn on_spawn_failed(&mut self, now: f64) {
        self.last_chunk_at = self.last_chunk_at.min(now);
        self.schedule_retry(now);
    }

    /// A chunk was delivered. After [`RADIO_STABLE_SECS`] of continuous operation the station
    /// counts as stable and the backoff starts at `min` again.
    pub fn on_chunk(&mut self, now: f64) {
        self.progress_at = now;
        self.last_chunk_at = now;
        self.slow = false;
        let first = *self.first_chunk_at.get_or_insert(now);
        if now - first >= RADIO_STABLE_SECS {
            self.backoff.reset();
        }
    }

    /// The engine is deliberately not pulling chunks (pause, test playback, unsynchronized clock):
    /// hold the stall counter, otherwise the watchdog would trigger a false restart afterwards.
    pub fn hold(&mut self, now: f64) {
        self.progress_at = now;
        self.last_chunk_at = now;
    }
}

/// ffmpeg arguments for a radio stream (raw PCM f32le, 48 kHz, stereo on stdout). `-rw_timeout`
/// comes BEFORE `-i` because it is an input protocol option; without it a half-open stream would
/// stay silent indefinitely.
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn radio_ffmpeg_args(url: &str) -> Vec<String> {
    let rw_timeout = RADIO_RW_TIMEOUT_US.to_string();
    [
        "-hide_banner",
        "-loglevel",
        "error",
        // Reconnect automatically after network dropouts (http/https).
        "-reconnect",
        "1",
        "-reconnect_streamed",
        "1",
        "-reconnect_delay_max",
        "5",
        "-rw_timeout",
        &rw_timeout,
        "-i",
        url,
        // Raw PCM: f32 little-endian, 48 kHz, stereo -> rodio SamplesBuffer.
        "-f",
        "f32le",
        "-ar",
        "48000",
        "-ac",
        "2",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Does `source` bring its own sound through a feed ([`crate::media::feed::Feed`]) instead of
/// files or an ffmpeg reader of the engine? `feeds`: the prefixes of such sources.
pub fn is_fed(feeds: &[&'static str], source: &str) -> bool {
    let mut ids = feeds.iter().map(|p| crate::media::id_in(p, source));
    ids.any(|id| id.is_some())
}

/// File name the engine reports for a running stream. Radio: the station name. A source with a
/// feed (`fed`): empty (no file title; history and resume ignore it, and `now_playing::dto`
/// asks the source for its title).
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub fn stream_file_label(source: &str, fed: bool) -> &'static str {
    if fed {
        ""
    } else {
        crate::radio::name_of(source).unwrap_or("Radio")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ffmpeg is missing: the station never plays, and the pages must learn that.
    #[test]
    fn a_reader_that_never_starts_counts_as_silence() {
        let mut r = RadioSupervisor::new();
        assert_eq!(r.silent_for(100.0), 0.0);
        for now in [100.0, 101.0, 103.0] {
            r.on_spawn_failed(now);
        }
        assert_eq!(r.silent_for(110.0), 10.0);
    }

    #[test]
    fn radio_first_start_is_immediate() {
        let mut sup = RadioSupervisor::new();
        assert_eq!(sup.tick(0.0, ReaderState::Absent), RadioAction::Spawn);
    }

    #[test]
    fn radio_respawns_with_backoff_instead_of_every_tick() {
        // Dead station: every reader is disconnected at once. Restarts after 1 s, 2 s, 4 s, 8 s ...
        let mut sup = RadioSupervisor::new();
        let mut starts = Vec::new();
        let mut reader = false;
        for tick in 0..=300 {
            let now = tick as f64 * 0.1; // 30 s in 100 ms ticks
            let state = if reader {
                ReaderState::Disconnected
            } else {
                ReaderState::Absent
            };
            match sup.tick(now, state) {
                RadioAction::Spawn => {
                    sup.on_spawned(now);
                    starts.push(now);
                    reader = true;
                }
                RadioAction::Drop => reader = false,
                RadioAction::Wait => {}
            }
        }
        // Starts at ~0, 1, 3, 7, 15 (give or take a tick); 31 s is out of range.
        assert_eq!(starts.len(), 5, "{starts:?}");
        assert!(starts[1] - starts[0] >= 0.9);
        assert!(starts[2] - starts[1] >= 1.9);
        assert!(starts[3] - starts[2] >= 3.9);
        assert!(starts[4] - starts[3] >= 7.9);
    }

    /// Runs a station whose reader ends at once, in 100 ms ticks, and returns when it gave up.
    fn dead_station_gives_up_at(sup: &mut RadioSupervisor, from: f64, secs: f64) -> Option<f64> {
        let mut reader = false;
        for tick in 0..=(secs * 10.0) as u32 {
            let now = from + f64::from(tick) * 0.1;
            let state = match reader {
                true => ReaderState::Disconnected,
                false => ReaderState::Absent,
            };
            match sup.tick(now, state) {
                RadioAction::Spawn => {
                    sup.on_spawned(now);
                    reader = true;
                }
                RadioAction::Drop => reader = false,
                RadioAction::Wait => {}
            }
            if sup.gave_up() {
                return Some(now);
            }
        }
        None
    }

    /// A dead address: the restarts wait 1, 2, 4, 8, 16 and 32 s. The seventh failure in a row is
    /// the first that waits the full minute, and that is when the station counts as gone.
    #[test]
    fn a_dead_station_gives_up_once_only_the_slow_restarts_are_left() {
        let mut sup = RadioSupervisor::new();
        assert!(!sup.gave_up());
        let at = dead_station_gives_up_at(&mut sup, 0.0, 300.0).expect("gives up");
        assert!((63.0..64.5).contains(&at), "{at}");
        // It stays so while the station is called once a minute ...
        assert_eq!(sup.tick(at + 59.0, ReaderState::Absent), RadioAction::Wait);
        assert_eq!(sup.tick(at + 60.0, ReaderState::Absent), RadioAction::Spawn);
        sup.on_spawn_failed(at + 60.0);
        assert!(sup.gave_up());
        // ... and is over with the first sound.
        sup.on_spawned(at + 120.0);
        assert!(sup.gave_up(), "started, nothing heard yet");
        sup.on_chunk(at + 121.0);
        assert!(!sup.gave_up());
    }

    /// A dropout that ends in time is none: the station that played stably starts at 1 s again.
    #[test]
    fn a_station_that_comes_back_in_time_never_gave_up() {
        let mut sup = RadioSupervisor::new();
        assert_eq!(dead_station_gives_up_at(&mut sup, 0.0, 60.0), None);
        sup.on_spawned(61.0);
        for i in 0..=110 {
            sup.on_chunk(61.0 + f64::from(i) * 0.1);
        }
        assert_eq!(dead_station_gives_up_at(&mut sup, 72.0, 60.0), None);
        // Being paused or held during an announcement does not count against it.
        let mut sup = RadioSupervisor::new();
        sup.on_spawned(0.0);
        sup.hold(3600.0);
        assert!(!sup.gave_up());
    }

    #[test]
    fn radio_backoff_is_capped_at_60s() {
        let mut sup = RadioSupervisor::new();
        for _ in 0..10 {
            sup.on_spawn_failed(0.0);
        }
        assert_eq!(sup.tick(59.0, ReaderState::Absent), RadioAction::Wait);
        assert_eq!(sup.tick(60.0, ReaderState::Absent), RadioAction::Spawn);
    }

    #[test]
    fn radio_backoff_resets_only_after_stable_playback() {
        let mut sup = RadioSupervisor::new();
        for _ in 0..4 {
            sup.on_spawn_failed(0.0); // backoff grows to 16 s
        }
        // The reader runs but delivers only briefly (3 s): no reset.
        sup.on_spawned(100.0);
        for i in 0..30 {
            sup.on_chunk(100.0 + i as f64 * 0.1);
        }
        assert_eq!(
            sup.tick(103.0, ReaderState::Disconnected),
            RadioAction::Drop
        );
        assert_eq!(sup.tick(110.0, ReaderState::Absent), RadioAction::Wait);

        // Stable for >= 10 s: reset -> the next failure waits 1 s again.
        let mut sup = RadioSupervisor::new();
        for _ in 0..4 {
            sup.on_spawn_failed(0.0);
        }
        sup.on_spawned(100.0);
        for i in 0..=110 {
            sup.on_chunk(100.0 + i as f64 * 0.1);
        }
        assert_eq!(
            sup.tick(111.0, ReaderState::Disconnected),
            RadioAction::Drop
        );
        assert_eq!(sup.tick(111.5, ReaderState::Absent), RadioAction::Wait);
        assert_eq!(sup.tick(112.0, ReaderState::Absent), RadioAction::Spawn);
    }

    #[test]
    fn radio_stall_watchdog_drops_a_hung_reader() {
        let mut sup = RadioSupervisor::new();
        sup.on_spawned(0.0);
        assert_eq!(sup.tick(19.0, ReaderState::Alive), RadioAction::Wait);
        assert_eq!(sup.tick(21.0, ReaderState::Alive), RadioAction::Drop);
        // Chunks keep it alive.
        let mut sup = RadioSupervisor::new();
        sup.on_spawned(0.0);
        sup.on_chunk(30.0);
        assert_eq!(sup.tick(40.0, ReaderState::Alive), RadioAction::Wait);
    }

    #[test]
    fn radio_hold_prevents_a_false_stall_after_a_pause() {
        let mut sup = RadioSupervisor::new();
        sup.on_spawned(0.0);
        sup.hold(300.0); // paused for 5 min
        assert_eq!(sup.tick(301.0, ReaderState::Alive), RadioAction::Wait);
    }

    #[test]
    fn ffmpeg_args_have_rw_timeout_in_microseconds_before_the_input() {
        let a = radio_ffmpeg_args("http://x/y");
        let t = a
            .iter()
            .position(|x| x == "-rw_timeout")
            .expect("rw_timeout");
        let i = a.iter().position(|x| x == "-i").expect("-i");
        assert!(t < i, "input option must come before -i");
        assert_eq!(a[t + 1], "15000000"); // 15 s in µs
        assert_eq!(a[i + 1], "http://x/y");
        assert_eq!(a.last().map(String::as_str), Some("-"));
    }

    #[test]
    fn stream_label_is_the_radio_name_and_empty_for_live_tv() {
        assert_eq!(stream_file_label("radio:srf1", false), "SRF 1");
        assert_eq!(stream_file_label("radio:unknown", false), "Radio");
        // Empty: history and resume (player.rs) ignore live TV.
        let fed = is_fed(&["livetv:"], "livetv:gCNeDWCI0vo");
        assert_eq!(stream_file_label("livetv:gCNeDWCI0vo", fed), "");
        assert_eq!(
            crate::player::history_entry("livetv:gCNeDWCI0vo", "", false, None),
            None
        );
    }
}
