//! Stream reader: an ffmpeg child process (radio) or the channel of the live TV pipeline.

use rodio::Sink;

use std::sync::Arc;

use super::unix_now;
use crate::audio::leveler::LIVE_LATENCY_FRAMES;
use crate::audio::radio::radio_ffmpeg_args;
use crate::media::feed::Feed;

/// Reads a decoded radio stream from an ffmpeg child process (PCM f32, 48 kHz, stereo) and passes
/// it to the engine in chunks. The bounded channel slows ffmpeg down by backpressure while the
/// engine is not pulling. Dropping the reader ends ffmpeg (no zombie, no stream left running).
pub(super) struct RadioReader {
    pub(super) rx: std::sync::mpsc::Receiver<Vec<f32>>,
    /// Own ffmpeg (radio); `None` for live TV, whose pipeline belongs to the live TV supervisor.
    child: Option<std::process::Child>,
    /// A source with a feed: where the channel comes from, for the sync anchor; `None` for radio.
    pub(super) live: Option<Live>,
    /// Live TV with a regular video (not a live stream): nothing is pulled during the adhan or a
    /// pause. Audio and pipeline stand still and continue at the same position.
    pub(super) vod: bool,
    /// Limits silently draining a live stream to real time.
    pub(super) pacer: crate::media::feed::DrainPacer,
}

/// The channel of one generation of a feed.
pub(super) struct Live {
    pub(super) feed: Arc<Feed>,
    pub(super) gen: u64,
    /// Frames received so far.
    frames: u64,
}

impl RadioReader {
    /// Counts a received chunk (interleaved stereo samples).
    pub(super) fn note(&mut self, samples: usize) {
        if let Some(live) = self.live.as_mut() {
            live.frames += (samples / 2) as u64;
        }
    }
}

impl Drop for RadioReader {
    fn drop(&mut self) {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Live TV: take the channel of the current pipeline generation (if ready).
pub(super) fn take_live_reader(tap: &Arc<Feed>) -> Option<RadioReader> {
    tap.take().map(|(gen, rx)| RadioReader {
        rx,
        child: None,
        live: Some(Live {
            feed: tap.clone(),
            gen,
            frames: 0,
        }),
        vod: !tap.is_live(),
        pacer: crate::media::feed::DrainPacer::default(),
    })
}

/// Live TV: report the anchor, i.e. which frame is at the sink's mixer right now.
pub(super) fn report_live(rr: Option<&RadioReader>, sink: &Sink) {
    if let Some(live) = rr.and_then(|r| r.live.as_ref()) {
        let head = crate::media::feed::head_frames(live.frames, sink.len(), sink.get_pos());
        // The limiter holds back 5 ms, so the mixer is at older audio.
        let head = head.saturating_sub(LIVE_LATENCY_FRAMES);
        let now_ms = (unix_now() * 1000.0) as i64;
        live.feed.report(live.gen, now_ms, head);
    }
}

/// Live TV: pull this tick's audio and discard it (silent, but live; see [`live_feed`]). Takes the
/// channel first if needed, so the pipeline is never held up. `tap`: the feed of the selected
/// source; no-op when that has none.
pub(super) fn drain_live(
    rr: &mut Option<RadioReader>,
    tap: Option<&Arc<Feed>>,
    sink: &Sink,
    mono: f64,
) {
    let Some(tap) = tap else {
        return;
    };
    // Also take a new channel (switched, pipeline restarted): the old one is dead, and if nobody
    // pulled, the supervisor would consider the new pipeline hung.
    if let Some(new) = take_live_reader(tap) {
        *rr = Some(new);
    }
    if let Some(r) = rr.as_mut() {
        if let Some(live) = &r.live {
            // Regular video: pull nothing, the pipeline is held on purpose.
            live.feed.set_held(live.gen, r.vod);
        }
        if !r.vod {
            // Live stream: discard only as much as real time has passed.
            while r
                .pacer
                .may_take(mono, r.live.as_ref().map_or(0, |l| l.frames))
            {
                match r.rx.try_recv() {
                    Ok(c) => r.note(c.len()),
                    Err(_) => break,
                }
            }
        }
    }
    report_live(rr.as_ref(), sink);
}

/// Starts `ffmpeg` for a radio stream and a reader thread that sends the raw PCM in chunks. `None` if
/// ffmpeg does not start. ffmpeg follows HTTP redirects itself and reconnects after dropouts
/// (`-reconnect`); a half-open stream ends through `-rw_timeout` (see [`radio_ffmpeg_args`]).
/// Deliberately NO overall timeout (the stream runs indefinitely) and not through `process.rs`:
/// [`RadioReader`] controls the lifetime (kill and reap on drop).
pub(super) fn spawn_radio_reader(ffmpeg: &std::path::Path, url: &str) -> Option<RadioReader> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(ffmpeg)
        .args(radio_ffmpeg_args(url))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| tracing::warn!(error = %e, "Radio: cannot start ffmpeg"))
        .ok()?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    // Bounded channel: keeps buffering low and slows ffmpeg down by backpressure.
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(16);
    if std::thread::Builder::new()
        .name("radio".to_string())
        .spawn(move || {
            const FRAMES: usize = 4096; // stereo frames per chunk (~85 ms)
            let mut buf = vec![0u8; FRAMES * 2 * 4];
            loop {
                if stdout.read_exact(&mut buf).is_err() {
                    break; // EOF / ffmpeg ended
                }
                // Raw bytes (f32 little-endian) -> samples. buf.len() is a multiple of 4, so there
                // is no remainder.
                let (frames, _) = buf.as_chunks::<4>();
                let samples: Vec<f32> = frames.iter().map(|&b| f32::from_le_bytes(b)).collect();
                if tx.send(samples).is_err() {
                    break; // engine gone / reader dropped
                }
            }
        })
        .is_err()
    {
        let _ = child.kill();
        let _ = child.wait(); // reap it, otherwise it stays a zombie
        return None;
    }
    Some(RadioReader {
        rx,
        child: Some(child),
        live: None,
        vod: false,
        pacer: crate::media::feed::DrainPacer::default(),
    })
}
