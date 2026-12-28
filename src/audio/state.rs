//! State shared between the engine and the rest: playback plan and "now playing".

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;

/// Resolved ambient playback plan: the concrete list of files the engine plays as a queue. main,
/// the API and the downloader recompute it and pass it to the engine through
/// `Arc<RwLock<AmbientPlan>>`. Snapcast does the synchronization, so the engine needs only the
/// queue.
#[derive(Clone, Default)]
pub struct AmbientPlan {
    pub source: String,
    pub files: Vec<PathBuf>,
    pub shuffle: bool,
    /// Set if the active source is a stream (radio station or live TV), which the engine then plays
    /// instead of the file queue. `None` = files.
    pub stream: Option<String>,
    /// Loudness gain per file (file name -> linear factor). A file without an entry is leveled
    /// while it plays.
    pub gains: HashMap<String, f32>,
    /// Loudness leveling enabled (also applies to radio and live TV).
    pub normalize: bool,
    pub version: u64,
    /// Prefixes of the sources that bring their own sound through a feed (`livetv:`). Set once at
    /// start; rebuilding the plan keeps it.
    pub feeds: Arc<[&'static str]>,
}

/// The current ambient track and pause state, for the player in the settings dashboard. The engine
/// writes `source`, `file` and `paused`; the API looks up the title in the DB. `event` is the
/// prayer sound that is currently running (adhan, salawat, Friday, test), so the dashboard can show
/// it (ambient is paused or muted meanwhile).
#[derive(Clone, Default)]
pub struct NowPlaying {
    /// Label of the active prayer sound (`Fajr`…`Isha`, `Salawat`,
    /// `Friday morning`; for a test the name of the test).
    pub event: Option<String>,
    /// `event` is the test adhan (not a real prayer).
    pub event_test: bool,
    /// Label of the prayer sound that follows after the few seconds of silence right now.
    pub event_next: Option<String>,
    /// Current song title of a radio station (ICY, `radio_meta`), valid only for the source
    /// `stream_title_for`.
    pub stream_title: Option<String>,
    pub stream_title_for: String,
    pub source: String,
    pub file: String,
    pub paused: bool,
    /// Paused by the user (during a call to prayer `paused` is set anyway).
    pub user_paused: bool,
    /// Radio without audio: the station is gone and the engine is reconnecting.
    pub stalled: bool,
    /// Radio that failed for good: only the slow attempts are left
    /// ([`super::radio::RadioSupervisor::gave_up`]). Never set while paused or for another source.
    pub gave_up: bool,
    /// Playback position in the current track (ms, from rodio's `Sink::get_pos`, which starts at 0
    /// for each track and does not count pauses). Radio/empty: 0.
    pub position_ms: u64,
    /// What comes next (file names, at most [`UPCOMING_MAX`]).
    pub upcoming: Vec<UpNext>,
    /// Counts every change of `upcoming` (clients reload the list only then).
    pub queue_rev: u64,
    /// Sleep timer "end of track" is active.
    pub stop_after_current: bool,
}

impl NowPlaying {
    /// Is an announcement in progress? The silence between its sounds belongs to it.
    pub fn announcing(&self) -> bool {
        self.event.is_some() || self.event_next.is_some()
    }
}

/// An entry of the "up next" preview.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpNext {
    /// File name (`<yt-id>.mp3`).
    pub file: String,
    /// From the queue (added by the user) rather than the playlist.
    pub queued: bool,
}

/// Length of the "up next" preview.
pub const UPCOMING_MAX: usize = 50;

/// Shared "now playing" state (the engine writes, the API reads).
pub type NowShared = Arc<RwLock<NowPlaying>>;
