//! Progress of fetching tracks: the model for the UI and SSE, and the parsing of ffmpeg's
//! progress output (pure, testable).
//!
//! ffmpeg: `-progress pipe:1` writes `key=value` lines, the last one of each group being
//! `progress=continue|end` (ffmpeg documentation), and the encoded time as
//! `out_time_us=<microseconds>`.
//!
//! If no total size is known, there is NO percentage (`percent = None`); the UI then shows a
//! bar without a number instead of an invented one.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::broadcast;

/// Share `done/total` in percent, clamped to 0–100, one decimal. `total == 0` has no meaningful
/// percentage.
pub fn percent(done: u64, total: u64) -> Option<f64> {
    if total == 0 {
        return None;
    }
    let p = (done as f64 / total as f64 * 100.0).clamp(0.0, 100.0);
    Some((p * 10.0).round() / 10.0)
}

/// A parsed line of `ffmpeg -progress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfLine {
    /// Duration encoded so far, in microseconds.
    OutTimeUs(u64),
    /// `progress=end`: encoding finished.
    End,
    /// Everything else (including `out_time_us=N/A` at the start).
    Other,
}

/// Parses one stdout line of `ffmpeg -progress pipe:1`.
pub fn parse_ffmpeg_line(line: &str) -> FfLine {
    match line.trim().split_once('=') {
        Some(("out_time_us", v)) => v.trim().parse().map_or(FfLine::Other, FfLine::OutTimeUs),
        Some(("progress", "end")) => FfLine::End,
        _ => FfLine::Other,
    }
}

/// Phase of a track download, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// In the queue (one download runs at a time).
    Queued,
    /// yt-dlp is downloading the audio track.
    Downloading,
    /// ffmpeg is converting to MP3.
    Converting,
    /// Stored.
    Done,
    /// Failed (reason in `error`).
    Failed,
}

/// Progress of ONE video (key `yt_id`: the same file can be in several playlists, the UI marks
/// all rows). Fields in alphabetical order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrackProgress {
    /// Bytes downloaded so far (only while downloading).
    pub bytes: Option<u64>,
    /// Plain-text reason for `failed`.
    pub error: Option<String>,
    pub eta_secs: Option<u64>,
    /// 0–100; `None` = size unknown (bar without a number).
    pub percent: Option<f64>,
    pub phase: Phase,
    /// Total size (exact or estimated), only while downloading.
    pub total_bytes: Option<u64>,
    pub yt_id: String,
}

impl TrackProgress {
    /// Progress without numbers (waiting, done).
    pub fn phase_only(yt_id: &str, phase: Phase) -> Self {
        Self {
            bytes: None,
            error: None,
            eta_secs: None,
            percent: if phase == Phase::Done {
                Some(100.0)
            } else {
                None
            },
            phase,
            total_bytes: None,
            yt_id: yt_id.to_string(),
        }
    }

    /// Failed, with a reason.
    pub fn failed(yt_id: &str, error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::phase_only(yt_id, Phase::Failed)
        }
    }

    /// `bytes` of `total_bytes` are here; without a total there is no percentage.
    pub fn downloading(
        yt_id: &str,
        bytes: u64,
        total_bytes: Option<u64>,
        eta_secs: Option<u64>,
    ) -> Self {
        Self {
            bytes: Some(bytes),
            error: None,
            eta_secs,
            percent: total_bytes.and_then(|total| percent(bytes, total)),
            phase: Phase::Downloading,
            total_bytes,
            yt_id: yt_id.to_string(),
        }
    }

    /// Conversion: `done_us` of `total_us` (duration), otherwise without a number.
    pub fn converting(yt_id: &str, done_us: u64, total_us: Option<u64>) -> Self {
        Self {
            percent: total_us.and_then(|t| percent(done_us, t)),
            ..Self::phase_only(yt_id, Phase::Converting)
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(self.phase, Phase::Done | Phase::Failed)
    }
}

/// Minimum gap between two pushes for the same video within a phase (≤ 4/s): enough for a
/// smooth bar without flooding the channel ([`CHANNEL_CAPACITY`]). Phase changes and final states
/// always go out immediately.
pub const PUSH_MIN_GAP: Duration = Duration::from_millis(250);

/// Capacity of the progress channel. A slow receiver missing intermediate states is harmless;
/// final states also arrive via the `playlists` event and the GET snapshot.
const CHANNEL_CAPACITY: usize = 128;

struct Entry {
    current: TrackProgress,
    last_push: Option<(Instant, Phase)>,
}

/// Registry of all running, waiting and failed downloads (in memory). The final state is
/// persisted in the DB (file or error); the registry only provides LIVE progress.
pub struct DownloadTracker {
    entries: Mutex<HashMap<String, Entry>>,
    tx: broadcast::Sender<Arc<str>>,
}

impl Default for DownloadTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadTracker {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self {
            entries: Mutex::new(HashMap::new()),
            tx,
        }
    }

    /// New state for a video (throttled push, see [`PUSH_MIN_GAP`]).
    pub fn update(&self, p: TrackProgress) {
        self.update_at(p, Instant::now());
    }

    fn update_at(&self, p: TrackProgress, now: Instant) {
        let push = {
            let mut map = self.entries.lock();
            let e = map.entry(p.yt_id.clone()).or_insert_with(|| Entry {
                current: p.clone(),
                last_push: None,
            });
            e.current = p.clone();
            let due = match e.last_push {
                None => true,
                Some((at, phase)) => {
                    phase != p.phase || p.is_terminal() || now.duration_since(at) >= PUSH_MIN_GAP
                }
            };
            if due {
                e.last_push = Some((now, p.phase));
            }
            // Done: remove it from the registry (from now on the state is in the DB).
            if p.phase == Phase::Done {
                map.remove(&p.yt_id);
            }
            due
        };
        if push {
            if let Ok(json) = serde_json::to_string(&crate::i18n::json(&p, &["error"]).0) {
                let _ = self.tx.send(Arc::from(json));
            }
        }
    }

    /// Marks a video as waiting if the registry does not know it yet (progress already running
    /// is not overwritten).
    pub fn ensure_queued(&self, yt_id: &str) {
        let known = self.entries.lock().contains_key(yt_id);
        if !known {
            self.update(TrackProgress::phase_only(yt_id, Phase::Queued));
        }
    }

    /// Removes waiting entries no longer in `keep` (track deleted, or finished some other way).
    /// Running and failed ones stay.
    pub fn prune_queued(&self, keep: &std::collections::HashSet<&str>) {
        self.entries
            .lock()
            .retain(|yt, e| e.current.phase != Phase::Queued || keep.contains(yt.as_str()));
    }

    /// Removes an entry (e.g. track deleted or a retry starts over).
    pub fn forget(&self, yt_id: &str) {
        self.entries.lock().remove(yt_id);
    }

    /// All current states (for building the page), sorted by yt_id.
    pub fn snapshot(&self) -> Vec<TrackProgress> {
        let mut v: Vec<TrackProgress> = self
            .entries
            .lock()
            .values()
            .map(|e| e.current.clone())
            .collect();
        v.sort_by(|a, b| a.yt_id.cmp(&b.yt_id));
        v
    }

    /// Subscribes to the pushed states (ready-made JSON per message).
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<str>> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_is_clamped_and_rounded() {
        assert_eq!(percent(1, 3), Some(33.3));
        assert_eq!(percent(150, 100), Some(100.0));
        assert_eq!(percent(1, 0), None);
    }

    #[test]
    fn ffmpeg_lines() {
        assert_eq!(
            parse_ffmpeg_line("out_time_us=8000000"),
            FfLine::OutTimeUs(8_000_000)
        );
        assert_eq!(parse_ffmpeg_line("out_time_us=N/A"), FfLine::Other);
        assert_eq!(parse_ffmpeg_line("progress=continue"), FfLine::Other);
        assert_eq!(parse_ffmpeg_line("progress=end"), FfLine::End);
        assert_eq!(parse_ffmpeg_line("speed= 460x"), FfLine::Other);
    }

    #[test]
    fn phase_as_json() {
        assert_eq!(
            serde_json::to_string(&Phase::Downloading).unwrap(),
            "\"downloading\""
        );
    }

    fn dl(yt: &str, done: u64) -> TrackProgress {
        TrackProgress::downloading(yt, done, Some(100), None)
    }

    #[test]
    fn tracker_throttles_within_a_phase() {
        let t = DownloadTracker::new();
        let mut rx = t.subscribe();
        let t0 = Instant::now();
        t.update_at(dl("a", 10), t0);
        t.update_at(dl("a", 20), t0 + Duration::from_millis(100)); // too early
        t.update_at(dl("a", 30), t0 + PUSH_MIN_GAP); // due
        let got: Vec<String> =
            std::iter::from_fn(|| rx.try_recv().ok().map(|j| j.to_string())).collect();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[1].contains("\"percent\":30.0"), "{got:?}");
        // The snapshot still has the latest state.
        assert_eq!(t.snapshot()[0].percent, Some(30.0));
    }

    #[test]
    fn phase_changes_and_the_end_go_out_immediately() {
        let t = DownloadTracker::new();
        let mut rx = t.subscribe();
        let t0 = Instant::now();
        t.update_at(dl("a", 50), t0);
        t.update_at(
            TrackProgress::converting("a", 1, Some(10)),
            t0 + Duration::from_millis(1),
        );
        t.update_at(
            TrackProgress::phase_only("a", Phase::Done),
            t0 + Duration::from_millis(2),
        );
        let n = std::iter::from_fn(|| rx.try_recv().ok()).count();
        assert_eq!(n, 3);
        assert!(
            t.snapshot().is_empty(),
            "finished entries leave the registry"
        );
    }

    #[test]
    fn error_stays_in_the_registry_until_forget() {
        let t = DownloadTracker::new();
        t.update(TrackProgress::failed("a", "Video unavailable"));
        let s = t.snapshot();
        assert_eq!(
            (s[0].phase, s[0].error.as_deref()),
            (Phase::Failed, Some("Video unavailable"))
        );
        t.forget("a");
        assert!(t.snapshot().is_empty());
    }

    #[test]
    fn conversion_without_duration_has_no_percentage() {
        assert_eq!(TrackProgress::converting("a", 5, None).percent, None);
        assert_eq!(
            TrackProgress::converting("a", 5_000_000, Some(10_000_000)).percent,
            Some(50.0)
        );
    }
}
