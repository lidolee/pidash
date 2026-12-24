//! Sound that a pipeline outside the engine produces and the engine plays: the handover between
//! the two, and where the engine says which part is audible.

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::Duration;

use parking_lot::Mutex;

use super::{AUDIO_BUFFER_CHUNKS, CHUNK_FRAMES, SAMPLE_RATE};

/// Report from the engine: at wall-clock time `wall_ms`, PCM frame `head_frames` (counted from
/// the pipeline start) was at the rodio mixer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    pub gen: u64,
    pub wall_ms: i64,
    pub head_frames: u64,
}

/// The frame currently at the mixer: everything received minus what is still waiting in the
/// sink (`sink_len` chunks of [`CHUNK_FRAMES`] each, of the front one `pos_in_chunk` has
/// already been played). Pure and testable; the engine calls it on every tick.
#[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine (cfg(audio))
pub fn head_frames(received: u64, sink_len: usize, pos_in_chunk: Duration) -> u64 {
    let played_in_front = (pos_in_chunk.as_secs_f64() * SAMPLE_RATE as f64) as u64;
    let queued = (sink_len as u64 * CHUNK_FRAMES as u64).saturating_sub(played_in_front);
    received.saturating_sub(queued)
}

/// The feeds of all sources, each with the prefix of its sources (`livetv:`).
pub type Feeds = Vec<(&'static str, std::sync::Arc<Feed>)>;

#[derive(Default)]
struct TapInner {
    gen: u64,
    rx: Option<Receiver<Vec<f32>>>,
    anchor: Option<Anchor>,
    /// The source of the current generation is a live stream (otherwise a normal video).
    is_live: bool,
    /// The engine is holding the audio on purpose (normal video during pause or adhan): the
    /// pipeline stands still intentionally, and the stall watchdog must not restart it.
    held: bool,
    /// The engine has played this generation's channel to the end (end of the video).
    drained: bool,
}

/// Handover point between pipeline and engine: on each start the pipeline installs a new
/// channel (new generation); the engine takes the receiver and reports anchors back.
/// Generations keep an anchor of an old pipeline from applying to the new one.
#[derive(Default)]
pub struct Feed {
    inner: Mutex<TapInner>,
}

impl Feed {
    pub fn new() -> Self {
        Self::default()
    }

    /// New generation with a fresh, bounded channel; returns the sender.
    pub fn install(&self, is_live: bool) -> (u64, SyncSender<Vec<f32>>) {
        let (tx, rx) = std::sync::mpsc::sync_channel(AUDIO_BUFFER_CHUNKS);
        let mut i = self.inner.lock();
        i.gen += 1;
        i.rx = Some(rx);
        i.anchor = None;
        i.is_live = is_live;
        i.held = false;
        i.drained = false;
        (i.gen, tx)
    }

    /// Is the current generation a live stream?
    #[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine
    pub fn is_live(&self) -> bool {
        self.inner.lock().is_live
    }

    /// Engine: audio held on purpose (`true`), or playing/being drained.
    #[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine
    pub fn set_held(&self, gen: u64, held: bool) {
        let mut i = self.inner.lock();
        if i.gen == gen {
            i.held = held;
        }
    }

    /// Is the engine holding the audio of the current generation on purpose?
    pub fn held(&self) -> bool {
        self.inner.lock().held
    }

    /// Engine: the channel of generation `gen` has ended (sender gone) and the sink has been
    /// played to the end.
    #[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine
    pub fn mark_drained(&self, gen: u64) {
        let mut i = self.inner.lock();
        if i.gen == gen {
            i.drained = true;
        }
    }

    /// Has the engine played the current generation to the end?
    pub fn drained(&self) -> bool {
        self.inner.lock().drained
    }

    /// Pipeline ended: advance the generation, nothing left to take.
    pub fn clear(&self) {
        let mut i = self.inner.lock();
        i.gen += 1;
        i.rx = None;
        i.anchor = None;
        i.held = false;
    }

    /// Engine: takes the receiver of the current generation (once).
    #[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine
    pub fn take(&self) -> Option<(u64, Receiver<Vec<f32>>)> {
        let mut i = self.inner.lock();
        let gen = i.gen;
        i.rx.take().map(|rx| (gen, rx))
    }

    /// Engine: reports an anchor (outdated generations are ignored).
    #[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine
    pub fn report(&self, gen: u64, wall_ms: i64, head_frames: u64) {
        let mut i = self.inner.lock();
        if i.gen == gen {
            i.anchor = Some(Anchor {
                gen,
                wall_ms,
                head_frames,
            });
        }
    }

    /// Last anchor of the current generation.
    pub fn anchor(&self) -> Option<Anchor> {
        let i = self.inner.lock();
        i.anchor.filter(|a| a.gen == i.gen)
    }

    /// Current generation.
    pub fn generation(&self) -> u64 {
        self.inner.lock().gen
    }
}

/// Limits silent draining (adhan, pause, test, unsynced clock) to real time: only as much is
/// discarded as time has passed since draining began. This preserves the channel's lead (see
/// [`AUDIO_BUFFER_CHUNKS`]); ffmpeg runs without `-re` and would otherwise run ahead to the
/// live edge or read a normal video to its end.
#[derive(Debug, Default, Clone)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))] // used by the engine (cfg(audio))
pub struct DrainPacer {
    start: Option<(f64, u64)>,
}

#[cfg_attr(not(feature = "audio"), allow(dead_code))]
impl DrainPacer {
    /// Normal playback: restart the pacing.
    pub fn reset(&mut self) {
        self.start = None;
    }

    /// May another chunk be discarded at (monotonic) time `now`? `drained` = frames of this
    /// generation taken so far.
    pub fn may_take(&mut self, now: f64, drained: u64) -> bool {
        let (t0, f0) = *self.start.get_or_insert((now, drained));
        let due = ((now - t0).max(0.0) * SAMPLE_RATE as f64) as u64;
        drained.saturating_sub(f0) < due
    }
}

/// Where the PCM from ffmpeg goes.
pub enum PcmSink {
    /// To the engine (blocking: the engine sets the pace of the pipeline).
    Engine(SyncSender<Vec<f32>>),
    /// Discard (build without the audio engine: the video runs anyway).
    Discard,
}

/// Reads PCM (f32le stereo) in chunks of [`CHUNK_FRAMES`], counts the frames in `frames` (sign
/// of life for the stall watchdog) and passes them on. Ends at EOF (ffmpeg exited) or when the
/// engine has dropped the receiver.
pub fn pump_pcm(mut src: impl Read, sink: PcmSink, frames: &AtomicU64) {
    let mut buf = vec![0u8; CHUNK_FRAMES * 2 * 4];
    loop {
        if src.read_exact(&mut buf).is_err() {
            return;
        }
        frames.fetch_add(CHUNK_FRAMES as u64, Ordering::Relaxed);
        if let PcmSink::Engine(tx) = &sink {
            let (chunks, _) = buf.as_chunks::<4>();
            let samples: Vec<f32> = chunks.iter().map(|&b| f32::from_le_bytes(b)).collect();
            if tx.send(samples).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simulates a 3-minute adhan over live TV: ffmpeg (without -re) can read at most up to the
    /// live edge (15 s reserve + real time) and put at most AUDIO_BUFFER_CHUNKS into the
    /// channel; the engine drains silently every 100 ms. Afterwards the channel's lead must
    /// exceed one segment (5 s), otherwise the video segment for the audio has not been written
    /// yet.
    #[test]
    fn adhan_over_live_tv_keeps_the_lead() {
        let chunk = CHUNK_FRAMES as u64;
        let reserve = 15 * SAMPLE_RATE; // live_start_index -3: 3 × 5 s
        let mut produced = 0u64; // put into the channel
        let mut drained = 0u64; // taken by the engine
        let mut pacer = DrainPacer::default();
        // Steady state: channel full.
        produced += AUDIO_BUFFER_CHUNKS as u64 * chunk;
        let t0 = 1000.0;
        for tick in 0..=1800 {
            let now = t0 + tick as f64 * 0.1;
            // ffmpeg refills, limited by the live edge and the channel size.
            let edge = reserve + ((now - t0) * SAMPLE_RATE as f64) as u64;
            while produced + chunk <= edge.max(produced)
                && produced - drained < AUDIO_BUFFER_CHUNKS as u64 * chunk
            {
                produced += chunk;
            }
            // Engine during the adhan: drain silently.
            while produced > drained && pacer.may_take(now, drained) {
                drained += chunk;
            }
        }
        let lead_s = (produced - drained) as f64 / SAMPLE_RATE as f64;
        assert!(
            lead_s > 5.0,
            "channel lead after the adhan is only {lead_s:.2} s"
        );
    }

    #[test]
    fn draining_follows_real_time() {
        let mut p = DrainPacer::default();
        let c = CHUNK_FRAMES as u64;
        // The first call starts the clock: no time has passed yet.
        assert!(!p.may_take(10.0, 0));
        // 1 s later: up to 48000 frames (11 chunks of 4096 = 45056).
        let mut n = 0u64;
        while p.may_take(11.0, n) {
            n += c;
        }
        assert_eq!(
            n,
            12 * c,
            "until real time is reached (including the started chunk)"
        );
        p.reset();
        assert!(!p.may_take(50.0, n), "restarted after reset");
    }

    #[test]
    fn tap_generations_cut_off_old_anchors() {
        let tap = Feed::new();
        assert!(tap.take().is_none());
        let (g1, tx1) = tap.install(true);
        let (rg, rx) = tap.take().unwrap();
        assert_eq!(rg, g1);
        assert!(tap.take().is_none(), "can be taken only once");
        tx1.send(vec![0.0; 4]).unwrap();
        assert_eq!(rx.recv().unwrap().len(), 4);
        tap.report(g1, 5, 7);
        assert_eq!(tap.anchor().unwrap().head_frames, 7);

        let (g2, _tx2) = tap.install(true);
        assert!(g2 > g1);
        assert!(
            tap.anchor().is_none(),
            "new pipeline: the old anchor does not apply"
        );
        tap.report(g1, 9, 9);
        assert!(
            tap.anchor().is_none(),
            "report of the old generation dropped"
        );
        tap.clear();
        assert!(tap.take().is_none());
    }

    #[test]
    fn pcm_pump_counts_frames_and_passes_chunks_on() {
        // 2.5 chunks of f32le stereo: only whole chunks are passed on.
        let bytes: Vec<u8> = (0..(CHUNK_FRAMES * 5))
            .flat_map(|i| (i as f32).to_le_bytes())
            .collect();
        let frames = AtomicU64::new(0);
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        pump_pcm(
            std::io::Cursor::new(bytes.clone()),
            PcmSink::Engine(tx),
            &frames,
        );
        let got: Vec<Vec<f32>> = rx.try_iter().collect();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].len(), CHUNK_FRAMES * 2);
        assert_eq!(got[1][0], (CHUNK_FRAMES * 2) as f32);
        assert_eq!(frames.load(Ordering::Relaxed), 2 * CHUNK_FRAMES as u64);

        let frames = AtomicU64::new(0);
        pump_pcm(std::io::Cursor::new(bytes), PcmSink::Discard, &frames);
        assert_eq!(frames.load(Ordering::Relaxed), 2 * CHUNK_FRAMES as u64);
    }

    #[test]
    fn head_frame_subtracts_the_waiting_sink() {
        let c = CHUNK_FRAMES as u64;
        // 10 chunks received, 4 in the sink, nothing of the front one played.
        assert_eq!(head_frames(10 * c, 4, Duration::ZERO), 6 * c);
        // 42.6 ms of the front chunk played (= 2048 frames at 48 kHz).
        assert_eq!(
            head_frames(10 * c, 4, Duration::from_micros(42_667)),
            6 * c + 2048
        );
        // Empty sink: everything received has passed (also when discarding during the adhan).
        assert_eq!(head_frames(7 * c, 0, Duration::ZERO), 7 * c);
        // Never negative.
        assert_eq!(head_frames(1, 4, Duration::ZERO), 0);
    }
}
