//! The output device: open it, monitor it, and reopen it after it is lost (e.g. a PipeWire
//! restart).
//!
//! The engine owns only the two sinks, which always live. A separate thread ([`Service`]) decides
//! who pulls their audio: the device or, while there is none, the thread itself (in real time,
//! discarded). This is necessary because `Sink::clear`/`try_seek` block until someone pulls: with a
//! dead device the engine would hang forever (reproduced by restarting PipeWire). Opening and
//! closing can hang as well, so each device does that in a thread of its own.

use std::any::Any;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rodio::cpal::traits::HostTrait;
use rodio::queue::SourcesQueueOutput;
use rodio::{OutputStream, Sink, Source, StreamError};

use crate::audio::health::AudioStatus;
use crate::audio::output::{OutputStep, OutputWatch};

/// Tick of the device thread, and the amount discarded at a time.
const STEP: Duration = Duration::from_millis(10);
/// How long an abandoned device may take to close (seconds).
const CLOSE_SECS: f64 = 10.0;

/// The audio of both sinks, pulled by the device or by the [`Service`].
pub(crate) struct Queues {
    queues: [Mutex<SourcesQueueOutput<f32>>; 2],
    /// Number of the device that may pull right now.
    turn: AtomicU64,
    /// Samples pulled by the device (rodio does not report a dead stream).
    pulled: AtomicU64,
}

/// One of the two queues as a source for a device; ends once the device is abandoned.
pub(crate) struct Tap {
    queues: Arc<Queues>,
    index: usize,
    turn: u64,
}

impl Queues {
    pub(crate) fn taps(self: &Arc<Self>) -> [Tap; 2] {
        let turn = self.turn.load(Ordering::SeqCst);
        [0, 1].map(|index| Tap {
            queues: self.clone(),
            index,
            turn,
        })
    }

    /// Pulls `STEP` worth of audio and discards it.
    fn discard(&self) {
        for q in &self.queues {
            let mut q = q.lock();
            let n = q.sample_rate() as usize * q.channels() as usize / 100;
            for _ in 0..n {
                q.next();
            }
        }
    }
}

impl Iterator for Tap {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.queues.turn.load(Ordering::Relaxed) != self.turn {
            return None;
        }
        self.queues.pulled.fetch_add(1, Ordering::Relaxed);
        self.queues.queues[self.index].lock().next()
    }
}

impl Source for Tap {
    fn current_frame_len(&self) -> Option<usize> {
        self.queues.queues[self.index].lock().current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.queues.queues[self.index].lock().channels()
    }
    fn sample_rate(&self) -> u32 {
        self.queues.queues[self.index].lock().sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

type Open = dyn Fn(&Arc<Queues>) -> Result<Box<dyn Any>, String> + Send + Sync;

/// Opens a device that plays [`Queues::taps`]. The returned value keeps it open and is dropped in
/// the same thread (`OutputStream` is `!Send`).
#[derive(Clone)]
pub(crate) struct Opener {
    name: &'static str,
    open: Arc<Open>,
}

impl Opener {
    pub(crate) fn new(
        name: &'static str,
        open: impl Fn(&Arc<Queues>) -> Result<Box<dyn Any>, String> + Send + Sync + 'static,
    ) -> Self {
        let open = Arc::new(open);
        Self { name, open }
    }

    /// Which way out this is, for the log and for tests.
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }
}

/// The way out through PipeWire.
pub(crate) fn device() -> Opener {
    Opener::new("device", open_device)
}

/// The default output device (ALSA "default" = PipeWire).
///
/// Not `OutputStream::try_default`: it falls back to any other device, even ALSA "null". If
/// PipeWire were briefly missing at startup, the adhan would then play into the void, unnoticed and
/// permanently.
fn open_device(queues: &Arc<Queues>) -> Result<Box<dyn Any>, String> {
    let (stream, handle) = rodio::cpal::default_host()
        .default_output_device()
        .ok_or(StreamError::NoDevice)
        .and_then(|d| OutputStream::try_from_device(&d))
        .map_err(|e| e.to_string())?;
    for tap in queues.taps() {
        handle.play_raw(tap).map_err(|e| e.to_string())?;
    }
    Ok(Box::new(stream))
}

/// The engine's two sinks. Field order = drop order.
pub(super) struct Output {
    /// Calls to prayer, test playback and the calibration signal.
    pub(super) events: Sink,
    /// Music, radio and live TV audio.
    pub(super) ambient: Sink,
    service: JoinHandle<()>,
    /// Ends the device thread together with the engine.
    _stop: Sender<()>,
}

impl Output {
    pub(super) fn start(status: Arc<AudioStatus>, opener: Opener) -> Self {
        status.set_output(false);
        let (events, events_rx) = Sink::new_idle();
        let (ambient, ambient_rx) = Sink::new_idle();
        let queues = Arc::new(Queues {
            queues: [Mutex::new(events_rx), Mutex::new(ambient_rx)],
            turn: AtomicU64::new(0),
            pulled: AtomicU64::new(0),
        });
        let (stop, stopped) = channel();
        let service = std::thread::Builder::new()
            .name("audio-out".to_string())
            .spawn(move || Service::new(queues, status, opener).run(&stopped))
            .expect("could not start the audio output");
        Self {
            events,
            ambient,
            service,
            _stop: stop,
        }
    }

    /// Without the device thread there is no sound: the engine then ends too, and the process
    /// restarts (`supervisor::supervise_audio`).
    pub(super) fn assert_running(&self) {
        assert!(!self.service.is_finished(), "audio output thread ended");
    }
}

/// A device (opening or open) in its own thread.
struct Device {
    opened: Receiver<Result<(), String>>,
    thread: JoinHandle<()>,
    /// When this is dropped, the thread closes the device.
    _keep: Sender<()>,
    open: bool,
    /// Proven to be playing, and reported as such.
    proven: bool,
}

struct Service {
    queues: Arc<Queues>,
    status: Arc<AudioStatus>,
    opener: Opener,
    device: Option<Device>,
    /// Abandoned device and the deadline by which it must have closed.
    closing: Option<(JoinHandle<()>, f64)>,
    watch: OutputWatch,
    last_error: String,
}

impl Service {
    fn new(queues: Arc<Queues>, status: Arc<AudioStatus>, opener: Opener) -> Self {
        Self {
            queues,
            status,
            opener,
            device: None,
            closing: None,
            watch: OutputWatch::new(),
            last_error: String::new(),
        }
    }

    fn run(mut self, stop: &Receiver<()>) {
        let t0 = Instant::now();
        let mut next = t0;
        loop {
            self.tick(t0.elapsed().as_secs_f64());
            next = (next + STEP).max(Instant::now() - STEP);
            let wait = next.saturating_duration_since(Instant::now());
            if stop.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                return;
            }
        }
    }

    fn tick(&mut self, mono: f64) {
        self.check_closing(mono);
        self.check_opening(mono);
        let pulled = self.queues.pulled.load(Ordering::Relaxed);
        let playing = self.device.as_ref().is_some_and(|d| d.open);
        if !playing {
            self.queues.discard();
        }
        if let Some(d) = self.device.as_mut().filter(|d| d.open) {
            if !d.proven && self.watch.proven() {
                d.proven = true;
                self.last_error.clear();
                self.status.set_output(true);
                tracing::info!("Audio: output device is playing");
            }
        }
        // Never overtake an attempt that is still opening.
        if self.device.is_some() && !playing {
            return;
        }
        match self.watch.step(mono, playing.then_some(pulled)) {
            OutputStep::Keep => {}
            OutputStep::Lost => {
                self.queues.turn.fetch_add(1, Ordering::SeqCst);
                self.status.set_output(false);
                self.report("device stopped pulling audio");
                self.closing = self.device.take().map(|d| (d.thread, mono + CLOSE_SECS));
            }
            OutputStep::Open => self.device = Some(self.open()),
        }
    }

    /// Log only what is new: the journal lives in RAM.
    fn report(&mut self, error: &str) {
        if self.last_error != error {
            tracing::warn!(error, "Audio: waiting for an output device");
            self.last_error = error.to_string();
        }
    }

    fn open(&self) -> Device {
        let (tx, opened) = channel();
        let (keep, closed) = channel::<()>();
        let (queues, opener) = (self.queues.clone(), self.opener.clone());
        let thread = std::thread::spawn(move || {
            let device = (opener.open)(&queues);
            let _ = tx.send(device.as_ref().map(|_| ()).map_err(Clone::clone));
            if device.is_ok() {
                let _ = closed.recv();
            }
        });
        Device {
            opened,
            thread,
            _keep: keep,
            open: false,
            proven: false,
        }
    }

    fn check_opening(&mut self, mono: f64) {
        let Some(d) = self.device.as_mut().filter(|d| !d.open) else {
            return;
        };
        let error = match d.opened.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(Ok(())) => {
                d.open = true;
                self.watch.opened(mono);
                return;
            }
            Ok(Err(e)) => e,
            Err(TryRecvError::Disconnected) => "opening aborted".to_string(),
        };
        self.device = None;
        self.watch.failed(mono);
        self.report(&error);
    }

    fn check_closing(&mut self, mono: f64) {
        if let Some((thread, deadline)) = &self.closing {
            if thread.is_finished() {
                self.closing = None;
            } else {
                // After a write error cpal can spin forever (full CPU, log flood) and never close.
                // Only a process restart cleans that up; the new process opens the device from
                // scratch, so this does not become a restart loop.
                assert!(mono < *deadline, "cannot close the output device");
            }
        }
    }
}
