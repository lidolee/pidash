//! One running ffmpeg: starting it, its signs of life, and why it has to end. Whether another one
//! follows is decided by the supervisor.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use super::ffmpeg::{pipeline_args, Alignment, StartSeq};
use super::ytdlp::{refresh_deadline, Resolved};
use super::{Pipeline, PLAYLIST};
use crate::media::feed::{pump_pcm, PcmSink};
use crate::media::SAMPLE_RATE;

/// Child process that is killed AND reaped on drop (no zombie).
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What happens after a pipeline ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum After {
    /// Abort or error: resolve again after `backoff_min`.
    Retry,
    /// Planned (URLs are expiring): resolve again immediately.
    Refresh,
    /// A normal video finished cleanly: stop (idle), do not resolve again.
    Ended,
}

/// If ffmpeg exits with 0 on a normal video (not a live stream), the video is over; any other
/// exit is an abort (a live stream never ends "regularly", it is resolved again).
pub(super) fn after_exit(success: bool, is_live: bool) -> After {
    if success && !is_live {
        After::Ended
    } else {
        After::Retry
    }
}

/// End of a video: ffmpeg is done, the engine still plays what is in the channel.
pub(super) struct PlayingOut {
    /// Waited so far. Held time (pause/adhan) does not count.
    waited: Duration,
    last: Instant,
}

impl PlayingOut {
    pub(super) fn begin() -> Self {
        Self {
            waited: Duration::ZERO,
            last: Instant::now(),
        }
    }

    /// Has the engine played everything, or taken too long?
    pub(super) fn is_over(&mut self, p: &Pipeline) -> bool {
        if !p.tap.held() {
            self.waited += self.last.elapsed();
        }
        self.last = Instant::now();
        p.tap.drained() || self.waited >= p.timing.finish_timeout
    }
}

/// A running pipeline.
pub(super) struct Running {
    /// The source is a live stream (determines what a clean end means).
    pub(super) is_live: bool,
    child: ChildGuard,
    frames: Arc<AtomicU64>,
    last_frames: u64,
    last_progress: Instant,
    /// Last change of the playlist: (timestamp of the file, seen at).
    playlist: (Option<std::time::SystemTime>, Instant),
    pub(super) started: Instant,
    /// The URLs came from the cache (not fresh from yt-dlp).
    pub(super) from_cache: bool,
    /// The first segment has been reported (log "first segment").
    pub(super) ready_seen: bool,
    /// When the owner was last told that the picture runs.
    pub(super) picture_at: Option<Instant>,
    /// The video is over and only its sound is still being played.
    pub(super) playing_out: Option<PlayingOut>,
    start_seq: Arc<Mutex<StartSeq>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    deadline: Option<i64>,
}

impl Running {
    pub(super) fn start(
        p: &Pipeline,
        r: &Resolved,
        start_secs: Option<f64>,
        from_cache: bool,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&p.dir).map_err(|e| format!("{}: {e}", p.dir.display()))?;
        p.clean_dir();
        let mut child = Command::new(p.tools().ffmpeg())
            .args(pipeline_args(r, &p.dir, start_secs))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg does not start: {e}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child = ChildGuard(child);
        let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
            return Err("ffmpeg has no stdout/stderr".into());
        };
        let frames = Arc::new(AtomicU64::new(0));
        let sink = if p.pcm_to_engine {
            PcmSink::Engine(p.tap.install(r.is_live).1)
        } else {
            p.tap.clear();
            PcmSink::Discard
        };
        {
            let frames = frames.clone();
            std::thread::Builder::new()
                .name("livetv-pcm".into())
                .spawn(move || pump_pcm(stdout, sink, &frames))
                .map_err(|e| e.to_string())?;
        }
        let start_seq = Arc::new(Mutex::new(StartSeq::default()));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        {
            let (seq, tail) = (start_seq.clone(), stderr_tail.clone());
            let (vf, af) = (r.video_format.clone(), r.audio_format.clone());
            std::thread::Builder::new()
                .name("livetv-log".into())
                .spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        seq.lock().feed(&line, &vf, &af);
                        if !line.contains("Opening '") {
                            let mut t = tail.lock();
                            if t.len() >= 8 {
                                t.pop_front();
                            }
                            t.push_back(line);
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(Self {
            child,
            frames,
            last_frames: 0,
            last_progress: Instant::now(),
            playlist: (None, Instant::now()),
            started: Instant::now(),
            from_cache,
            ready_seen: false,
            picture_at: None,
            playing_out: None,
            start_seq,
            stderr_tail,
            deadline: refresh_deadline(r, p.timing.refresh_margin_secs),
            is_live: r.is_live,
        })
    }

    /// Ends the pipeline and cleans up (kill + reap, audio generation, HLS directory).
    pub(super) fn end(self, p: &Pipeline) {
        drop(self);
        p.tap.clear();
        p.clean_dir();
    }

    /// Checks the pipeline: `Some(reason)` = end it.
    pub(super) fn check(&mut self, p: &Pipeline) -> Option<(String, After)> {
        if let Ok(Some(st)) = self.child.0.try_wait() {
            let tail = self
                .stderr_tail
                .lock()
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(" | ");
            let after = after_exit(st.success(), self.is_live);
            return Some((format!("ffmpeg exited ({st}): {tail}"), after));
        }
        let f = self.frames.load(Ordering::Relaxed);
        let written = std::fs::metadata(p.dir.join(PLAYLIST))
            .and_then(|m| m.modified())
            .ok();
        if written != self.playlist.0 {
            self.playlist = (written, Instant::now());
        }
        if p.tap.held() {
            // The engine is holding the audio on purpose (normal video during pause or adhan):
            // ffmpeg is blocked on the full channel, which is not a stall.
            self.last_progress = Instant::now();
            self.playlist.1 = self.last_progress;
        } else if f != self.last_frames {
            self.last_frames = f;
            self.last_progress = Instant::now();
        } else if self.last_progress.elapsed() >= p.timing.stall {
            return Some(("no audio from ffmpeg (stall)".into(), After::Retry));
        }
        if self.ready_seen && self.playlist.1.elapsed() >= p.timing.picture_stall {
            return Some(("no picture from ffmpeg (stall)".into(), After::Retry));
        }
        if let Alignment::Misaligned { video, audio } = self.start_seq.lock().verdict() {
            return Some((
                format!("video/audio start at segment {video}/{audio}"),
                After::Retry,
            ));
        }
        if self
            .deadline
            .is_some_and(|d| chrono::Utc::now().timestamp() >= d)
        {
            // Planned: the URLs expire soon -> resolve again without a backoff penalty. If
            // yt-dlp returns URLs that have almost expired, this would become a restart loop,
            // so pipelines that ran only briefly count as failed.
            let after = if self.started.elapsed() < p.timing.backoff_max {
                After::Retry
            } else {
                After::Refresh
            };
            return Some(("URLs are expiring, resolving again".into(), after));
        }
        None
    }

    /// Seconds played by this pipeline: with the engine the frame at the mixer (anchor),
    /// without it the frames read.
    pub(super) fn played_secs(&self, p: &Pipeline) -> f64 {
        let frames = if p.pcm_to_engine {
            p.tap.anchor().map_or(0, |a| a.head_frames)
        } else {
            self.frames.load(Ordering::Relaxed)
        };
        frames as f64 / SAMPLE_RATE as f64
    }
}
