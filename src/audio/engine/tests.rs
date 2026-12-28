//! The real engine including device monitoring, except that the device is a thread pulling the
//! audio in real time ([`FakeDevice`]) instead of ALSA. The wall clock can be set freely
//! ([`Rig::jump`]).

mod announcements;
mod core_alone;
mod feed_timing;
mod playlist;
mod restart;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use rodio::Source;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use super::output::{Opener, Queues, Tap};
use super::*;
use crate::audio::health::{Fault, Outcome, Record};
use crate::audio::lineup::GAP;
use crate::plugins::{self, Plugins};

/// What happens when the device is opened.
const NONE: u8 = 0;
const WORKS: u8 = 1;
const MUTE: u8 = 2;

/// Duration of the test adhans (seconds).
const ADHAN: f64 = 20.0;
const FAJR: f64 = 30.0;

/// Silence as WAV (the engine detects the format from the content).
fn wav(path: &Path, secs: f64) {
    wav_at(path, secs, 0);
}

/// Like [`wav`], but every sample has the value `level`.
fn wav_at(path: &Path, secs: f64, level: i16) {
    const RATE: u32 = 8000;
    let data = level
        .to_le_bytes()
        .repeat((secs * f64::from(RATE)) as usize);
    let len = data.len() as u32;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + len).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes()); // PCM
    b.extend(1u16.to_le_bytes()); // mono
    b.extend(RATE.to_le_bytes());
    b.extend((RATE * 2).to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(len.to_le_bytes());
    b.extend(data);
    std::fs::write(path, b).unwrap();
}

/// Pulls in real time until it is dropped or "dies".
struct FakeDevice(Arc<AtomicBool>);

impl FakeDevice {
    fn open(queues: &Arc<Queues>, dead: Arc<AtomicBool>) -> Self {
        let closed = Arc::new(AtomicBool::new(false));
        let (stop, mut taps): (_, [Tap; 2]) = (closed.clone(), queues.taps());
        std::thread::spawn(move || {
            let mut next = Instant::now();
            while !stop.load(Ordering::SeqCst) {
                if !dead.load(Ordering::SeqCst) {
                    for t in &mut taps {
                        let n = t.sample_rate() as usize * t.channels() as usize / 100;
                        t.take(n).for_each(drop);
                    }
                }
                next += Duration::from_millis(10);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Self(closed)
    }
}

impl Drop for FakeDevice {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Rig {
    engine: Engine,
    tx: UnboundedSender<AudioCmd>,
    duck: UnboundedReceiver<bool>,
    dir: tempfile::TempDir,
    /// Wall clock at the start of monotonic time.
    base: f64,
    device: Arc<AtomicU8>,
    /// Has the most recently opened device stopped pulling?
    dead: Arc<AtomicBool>,
    opens: Arc<AtomicUsize>,
    records: Vec<Record>,
}

impl Rig {
    /// Engine with an open device, music `a`/`b` and both adhan files; the clock is `offset`
    /// seconds away from Dhuhr on 2026-11-02 (a Monday).
    fn new(offset: f64) -> Self {
        let mut r = Self::cold(offset, |dir| {
            wav(&dir.join("adhan.mp3"), ADHAN);
            wav(&dir.join("adhan_fajr.mp3"), FAJR);
        });
        r.until("device open", up);
        r
    }

    fn cold(offset: f64, files: impl Fn(&Path)) -> Self {
        Self::with_device(offset, WORKS, files)
    }

    fn with_device(offset: f64, device: u8, files: impl Fn(&Path)) -> Self {
        Self::with_output(offset, device, files, None)
    }

    /// `output`: a real output path instead of [`FakeDevice`].
    fn with_output(offset: f64, device: u8, files: impl Fn(&Path), output: Option<Opener>) -> Self {
        let feeds = vec![("livetv:", Arc::new(Feed::new()))];
        Self::with_plugins(offset, device, files, output, every_plugin(), feeds)
    }

    /// `plugins`: the plugins of this device, with the `feeds` of their sources.
    fn with_plugins(
        offset: f64,
        device: u8,
        files: impl Fn(&Path),
        output: Option<Opener>,
        plugins: Plugins,
        feeds: Feeds,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        files(dir.path());
        for n in ["a.mp3", "b.mp3"] {
            wav(&dir.path().join(n), 120.0);
        }
        let plan = AmbientPlan {
            source: "p".into(),
            files: vec![dir.path().join("a.mp3"), dir.path().join("b.mp3")],
            version: 1,
            ..AmbientPlan::default()
        };
        let (tx, rx) = unbounded_channel();
        let (duck_tx, duck) = unbounded_channel();
        // Not the default of 100: a level that is ignored or applied twice would not show there.
        let settings = Settings {
            volume_percent: 80,
            ..Settings::default()
        };
        let base = event(&settings, "Dhuhr") as f64 + offset;
        let sh = Handles {
            rx,
            plugins,
            settings: Arc::new(RwLock::new(settings)),
            test_event: Arc::default(),
            plan: Arc::new(RwLock::new(plan)),
            duck_tx,
            now_shared: NowShared::default(),
            beat: Arc::default(),
            feeds,
            status: Arc::default(),
            clock_ok: || true,
        };
        let device = Arc::new(AtomicU8::new(device));
        let opens = Arc::new(AtomicUsize::new(0));
        let dead = Arc::new(AtomicBool::new(false));
        let opener = {
            let (device, opens, dead) = (device.clone(), opens.clone(), dead.clone());
            Opener::new("test", move |q: &Arc<Queues>| {
                opens.fetch_add(1, Ordering::SeqCst);
                let device = device.load(Ordering::SeqCst);
                if device == NONE {
                    return Err("no device".to_string());
                }
                dead.store(device == MUTE, Ordering::SeqCst);
                Ok(Box::new(FakeDevice::open(q, dead.clone())) as Box<dyn std::any::Any>)
            })
        };
        let engine = Engine::new(
            sh,
            [dir.path().to_path_buf(), dir.path().join("supplied")],
            output.unwrap_or(opener),
        );
        Self {
            engine,
            tx,
            duck,
            dir,
            base,
            device,
            dead,
            opens,
            records: Vec::new(),
        }
    }

    fn mono(&self) -> f64 {
        self.engine.mono_origin.elapsed().as_secs_f64()
    }

    fn now(&self) -> f64 {
        self.base + self.mono()
    }

    fn tick(&mut self) {
        let (now, mono) = (self.now(), self.mono());
        self.engine.tick_at(now, mono);
        self.records.extend(self.engine.sh.status.take_records());
    }

    /// Moves the wall clock forward by `secs`.
    fn jump(&mut self, secs: f64) {
        self.base += secs;
        self.tick();
    }

    /// Ticks until `cond` holds.
    #[track_caller]
    fn until(&mut self, what: &str, cond: impl Fn(&Engine) -> bool) {
        let t0 = Instant::now();
        while !cond(&self.engine) {
            assert!(t0.elapsed() < Duration::from_secs(20), "timeout: {what}");
            self.tick();
        }
    }

    fn last(&self) -> Option<Outcome> {
        self.records.last().map(|r| r.outcome)
    }
}

fn every_plugin() -> Plugins {
    Plugins::new(
        plugins::all(),
        &crate::db::open_in_memory(),
        &crate::test_support::tools(),
    )
}

/// Start of a prayer on 2026-11-02.
fn event(s: &Settings, label: &str) -> i64 {
    let noon = chrono::DateTime::parse_from_rfc3339("2026-11-02T12:00:00Z").unwrap();
    let noon = noon.with_timezone(&chrono::Utc);
    let near = noon.timestamp() - 43_200..noon.timestamp() + 43_200;
    every_plugin()
        .announcements(s, noon)
        .into_iter()
        .find(|e| e.label == label && near.contains(&e.epoch))
        .unwrap()
        .epoch
}

fn pos(s: &rodio::Sink) -> f64 {
    s.get_pos().as_secs_f64()
}

fn up(e: &Engine) -> bool {
    e.sh.status.output_down_for().is_none()
}

fn playing(e: &Engine) -> bool {
    !e.out.events.empty() && !e.out.events.is_paused()
}

#[test]
fn adhan_fades_out_pauses_and_resumes_the_music() {
    let mut r = Rig::new(-60.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.3);
    assert!((r.engine.out.ambient.volume() - 0.8).abs() < 1e-6);
    assert!(r.engine.out.events.empty());

    r.jump(60.0 - r.mono() - 5.0); // 5 s before the prayer
    let v = r.engine.out.ambient.volume();
    assert!((0.3..0.5).contains(&v), "half faded out: {v}");
    assert!(r.duck.try_recv().is_err(), "no ducking signal yet");

    r.jump(8.0); // 3 s into the adhan
    assert!(playing(&r.engine));
    assert!((r.engine.out.events.volume() - 0.8).abs() < 1e-6);
    let p = pos(&r.engine.out.events);
    assert!(
        (2.5..4.5).contains(&p),
        "joined at the expected position: {p}"
    );
    assert_eq!(r.engine.out.ambient.volume(), 0.0);
    assert!(r.engine.out.ambient.is_paused());
    let np = r.engine.sh.now_shared.read().clone();
    assert_eq!((np.event.as_deref(), np.paused), (Some("Dhuhr"), true));
    assert_eq!(r.duck.try_recv(), Ok(true));
    r.tick(); // state after the pause
    let music = pos(&r.engine.out.ambient);

    r.jump(ADHAN); // over, music fades in
    r.tick();
    assert!(!r.engine.out.ambient.is_paused());
    let v = r.engine.out.ambient.volume();
    assert!(v > 0.0 && v < 0.79, "fading in: {v}");
    assert!(r.engine.out.events.empty());
    assert_eq!(r.duck.try_recv(), Ok(false));
    let after = pos(&r.engine.out.ambient);
    assert!((music..music + 1.5).contains(&after), "{music} -> {after}");
    r.jump(15.0);
    assert!((r.engine.out.ambient.volume() - 0.8).abs() < 1e-6);
}

#[test]
fn nearly_muted_master_does_not_make_the_adhan_inaudible() {
    let mut r = Rig::new(2.0);
    r.engine.sh.settings.write().volume_percent = 1;
    r.until("adhan playing", playing);
    r.tick();
    assert!((r.engine.out.events.volume() - 1.0).abs() < 1e-6);
}

#[test]
fn user_pause_survives_the_adhan() {
    let mut r = Rig::new(-60.0);
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("paused", |e| e.out.ambient.is_paused());
    r.jump(65.0);
    assert!(playing(&r.engine));
    r.jump(ADHAN + 30.0);
    r.tick();
    assert!(r.engine.out.ambient.is_paused());
}

#[test]
fn source_change_during_the_adhan_applies_afterwards() {
    let mut r = Rig::new(2.0);
    r.until("adhan playing", playing);
    {
        let mut p = r.engine.sh.plan.write();
        p.source = "q".into();
        p.files = vec![r.dir.path().join("b.mp3")];
        p.version += 1;
    }
    r.tick();
    assert!(playing(&r.engine), "adhan plays on");
    assert!(r.engine.out.ambient.is_paused() || r.engine.out.ambient.empty());
    r.jump(ADHAN + 30.0);
    r.until("new source playing", |e| pos(&e.out.ambient) > 0.0);
    let np = r.engine.sh.now_shared.read().clone();
    assert_eq!((np.source.as_str(), np.file.as_str()), ("q", "b.mp3"));
}

#[test]
fn without_a_trustworthy_clock_everything_stays_silent() {
    static CLOCK: AtomicBool = AtomicBool::new(false);
    let mut r = Rig::cold(2.0, |d| wav(&d.join("adhan.mp3"), ADHAN));
    r.engine.sh.clock_ok = || CLOCK.load(Ordering::SeqCst);
    r.until("device open", up);
    r.tick();
    assert!(r.engine.out.events.empty() && r.engine.out.ambient.empty());
    assert_eq!(r.engine.out.ambient.volume(), 0.0);
    assert!(
        r.engine.sh.beat.age().is_some(),
        "heartbeat continues anyway"
    );
    CLOCK.store(true, Ordering::SeqCst);
    r.until("adhan playing", playing);
}

/// Nobody can interrupt, so the time of day does not matter.
#[test]
fn music_plays_without_a_clock_if_nothing_is_announced() {
    let mut r = Rig::cold(2.0, |d| wav(&d.join("adhan.mp3"), ADHAN));
    r.engine.sh.plugins = Plugins::default();
    r.engine.event.files = SoundFiles::new(Vec::new(), [r.dir.path().into(), r.dir.path().into()]);
    r.engine.sh.clock_ok = || false;
    r.until("music playing", |e| up(e) && pos(&e.out.ambient) > 0.3);
    assert!((r.engine.out.ambient.volume() - 0.8).abs() < 1e-6);
    assert!(!playing(&r.engine), "in the middle of what would be a call");
    assert!(r.engine.sh.status.broken_files().is_empty());
}

#[test]
fn broken_fajr_adhan_is_replaced_by_the_regular_one() {
    let mut r = Rig::cold(0.0, |d| {
        wav(&d.join("adhan.mp3"), ADHAN);
        std::fs::write(d.join("adhan_fajr.mp3"), "not audio").unwrap();
    });
    let s = Settings::default();
    r.base += (event(&s, "Fajr") - event(&s, "Dhuhr")) as f64 + 2.0;
    r.until("substitute playing", |e| up(e) && playing(e));
    assert!(r
        .engine
        .sh
        .status
        .broken_files()
        .contains(&"adhan_fajr.mp3"));
    // Audible for longer than the first second without a device.
    let t0 = r.mono();
    r.until("heard", |e| {
        e.mono_origin.elapsed().as_secs_f64() > t0 + 3.0
    });
    r.jump(ADHAN); // the window follows the substitute
    r.tick();
    assert!(r.engine.sh.now_shared.read().event.is_none());
    assert_eq!(r.last(), Some(Outcome::Played));
}

#[test]
fn custom_file_takes_precedence_over_the_bundled_one() {
    let dir = tempfile::tempdir().unwrap();
    let (own, supplied) = (dir.path().join("own"), dir.path().join("supplied"));
    for d in [&own, &supplied] {
        std::fs::create_dir(d).unwrap();
    }
    for name in ["adhan.mp3", "adhan_fajr.mp3", "salawat.mp3"] {
        wav(&supplied.join(name), 20.0);
    }
    wav(&own.join("adhan.mp3"), 10.0);
    std::fs::write(own.join("adhan_fajr.mp3"), "not audio").unwrap();
    let mut files = SoundFiles::new(every_plugin().sounds(), [own.clone(), supplied]);
    // Missing from the bundled files too: only this one is not playable.
    let want = (vec!["friday_morning.mp3"], vec!["adhan_fajr.mp3"]);
    assert_eq!(files.check(0.0), want);
    assert_eq!(files.check(1.0), want, "also without decoding again");
    let played = |files: &SoundFiles, name| {
        let (file, sound) = files.open(name).unwrap();
        assert_eq!(file, name);
        (
            sound.total_duration().unwrap().as_secs(),
            files.secs(name) as u64,
        )
    };
    assert_eq!(played(&files, "adhan.mp3"), (10, 10), "custom file wins");
    assert_eq!(played(&files, "adhan_fajr.mp3"), (20, 20), "damaged");
    assert_eq!(played(&files, "salawat.mp3"), (20, 20), "missing");
    // Repaired and deleted files take effect without a restart.
    wav(&own.join("adhan_fajr.mp3"), 5.0);
    std::fs::remove_file(own.join("adhan.mp3")).unwrap();
    assert_eq!(files.check(2.0).1, Vec::<&str>::new());
    assert_eq!(played(&files, "adhan_fajr.mp3"), (5, 5));
    assert_eq!(played(&files, "adhan.mp3"), (20, 20));
}

#[test]
fn missing_file_is_reported_and_played_once_it_appears() {
    let mut r = Rig::cold(2.0, |_| {});
    r.until("device open", up);
    let t0 = r.mono();
    while r.mono() - t0 < 1.0 {
        r.tick();
    }
    assert!(!playing(&r.engine));
    assert!(r.engine.sh.status.broken_files().contains(&"adhan.mp3"));
    // The file arrives during the prayer: it plays without a restart.
    wav(&r.dir.path().join("adhan.mp3"), 60.0);
    r.until("played after all", playing);
}

#[test]
fn failed_adhan_is_reported_as_failed() {
    let mut r = Rig::cold(2.0, |_| {});
    r.until("device open", up);
    r.until("reported", |e| e.mono_origin.elapsed().as_secs_f64() > 11.5);
    assert_eq!(r.last(), Some(Outcome::Failed(Fault::File)));
    assert_eq!(r.records[0].label, "Dhuhr");
}

#[test]
fn without_a_device_the_loop_runs_and_opens_one_later() {
    let mut r = Rig::with_device(-60.0, NONE, |d| wav(&d.join("adhan.mp3"), ADHAN));
    let opens = r.opens.clone();
    r.until("first attempt", |_| opens.load(Ordering::SeqCst) == 1);
    r.tick();
    assert!(r.engine.sh.beat.age().is_some());
    assert!(r.engine.sh.status.output_down_for().is_some());
    // Commands do not block without a device either.
    r.tx.send(AudioCmd::Calibrate).unwrap();
    r.tx.send(AudioCmd::Stop).unwrap();
    r.tick();
    r.device.store(WORKS, Ordering::SeqCst);
    r.until("open", up);
    assert!(r.engine.sh.status.output_down_for().is_none());
}

/// PipeWire restarts in the middle of the adhan. `event_drifted` then seeks on a dead device, which
/// must not block the engine.
#[test]
fn adhan_continues_at_the_expected_position_after_the_device_dies() {
    let mut r = Rig::new(2.0);
    r.until("adhan playing", playing);
    r.dead.store(true, Ordering::SeqCst);
    r.until("failure detected", |e| !up(e));
    let opens = r.opens.clone();
    r.until("reopened", move |e| {
        up(e) && opens.load(Ordering::SeqCst) == 2
    });
    r.tick();
    let (is, want) = (pos(&r.engine.out.events), r.now() - r.base + 2.0);
    assert!(
        playing(&r.engine) && (is - want).abs() < 0.6,
        "{is} instead of {want}"
    );
}

/// A device that opens but never plays does not count as present.
#[test]
fn mute_device_does_not_count_as_open() {
    let mut r = Rig::with_device(-60.0, MUTE, |_| {});
    let opens = r.opens.clone();
    r.until("second attempt", |e| {
        assert!(!up(e));
        opens.load(Ordering::SeqCst) == 2
    });
}

/// Without a music file nothing is playing even if the source is selected: neither after switching
/// nor during or after a call to prayer.
#[test]
fn source_without_a_file_never_counts_as_playing() {
    let mut r = Rig::new(-60.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.0);
    let now = |r: &Rig| {
        let n = r.engine.sh.now_shared.read();
        (n.source.clone(), n.file.clone())
    };
    assert_eq!(now(&r).0, "p");
    {
        let mut p = r.engine.sh.plan.write();
        p.source = "local".into();
        p.files = vec![r.dir.path().join("ambient.mp3")];
        p.version += 1;
    }
    let none = (String::new(), String::new());
    r.tick();
    r.tick();
    assert_eq!(now(&r), none, "switched");
    r.jump(62.0);
    r.until("adhan playing", playing);
    r.tick();
    assert_eq!(now(&r), none, "during the call");
    r.jump(ADHAN + 30.0);
    r.tick();
    r.tick();
    assert_eq!(now(&r), none, "afterwards");
    wav(&r.dir.path().join("ambient.mp3"), 120.0);
    r.jump(700.0);
    r.until("file present", |e| pos(&e.out.ambient) > 0.0);
    assert_eq!(now(&r), ("local".into(), "ambient.mp3".into()));
}

/// The feed of the `livetv:` sources.
fn live_feed(e: &Engine) -> &Arc<Feed> {
    &e.sh.feeds[0].1
}

/// Switches the plan to live TV and creates a pipeline.
fn live_tv(r: &mut Rig, id: &str) -> std::sync::mpsc::SyncSender<Vec<f32>> {
    let mut p = r.engine.sh.plan.write();
    p.source = format!("livetv:{id}");
    p.stream = Some(format!("livetv:{id}"));
    p.files.clear();
    p.version += 1;
    drop(p);
    live_feed(&r.engine).install(true).1
}

/// Switched, or pipeline restarted, during the call to prayer: if nobody pulled, the supervisor
/// would consider it hung and give up.
#[test]
fn live_tv_is_drained_during_the_adhan_even_after_a_pipeline_restart() {
    let mut r = Rig::new(2.0);
    r.until("adhan playing", playing);
    for id in ["gCNeDWCI0vo", "gCNeDWCI0vo", "bNyUyrR0PHo"] {
        let tx = live_tv(&mut r, id);
        while tx.try_send(vec![0.0; 9600]).is_ok() {}
        let mut taken = 0;
        let t0 = r.mono();
        while r.mono() - t0 < 1.0 {
            r.tick();
            taken += usize::from(tx.try_send(vec![0.0; 9600]).is_ok());
        }
        assert!(taken >= 5, "{id}: only {taken} chunks pulled");
        assert!(playing(&r.engine), "adhan plays on");
    }
    assert_eq!(
        r.engine.sh.now_shared.read().source,
        "livetv:bNyUyrR0PHo".to_string()
    );
}

/// Stop on live TV puts the previous source back and pauses. The engine may still report the
/// channel once in between, and must not leave it there.
#[test]
fn a_source_switched_while_paused_is_the_one_shown() {
    let mut r = Rig::new(-600.0);
    let tx = live_tv(&mut r, "dQw4w9WgXcQ");
    tx.try_send(vec![0.0; 9600]).unwrap();
    r.until("TV plays", |e| {
        e.sh.now_shared.read().source.starts_with("livetv:")
    });
    let mut p = r.engine.sh.plan.write();
    p.source = "radio:srf1".into();
    p.stream = Some("http://127.0.0.1:9/none".into());
    p.version += 1;
    drop(p);
    r.tx.send(AudioCmd::AmbientStop).unwrap();
    r.tick();
    r.tick();
    let now = r.engine.sh.now_shared.read().clone();
    assert_eq!((now.source.as_str(), now.paused), ("radio:srf1", true));
}

/// What the engine tells the pipeline in each situation: plays, holds, drains, has ended.
#[test]
fn feed_is_played_held_drained_and_marked_as_ended() {
    fn fill(tx: &std::sync::mpsc::SyncSender<Vec<f32>>) {
        while tx.try_send(vec![0.0; 8192]).is_ok() {}
    }
    /// Chunks the engine takes within `secs`.
    fn taken(r: &mut Rig, tx: &std::sync::mpsc::SyncSender<Vec<f32>>, secs: f64) -> usize {
        fill(tx);
        let (t0, mut n) = (r.mono(), 0);
        while r.mono() - t0 < secs {
            r.tick();
            n += usize::from(tx.try_send(vec![0.0; 8192]).is_ok());
        }
        n
    }
    let mut r = Rig::new(-600.0);
    let tap = live_feed(&r.engine).clone();

    // A live stream plays: taken at once, not held, and the engine says where it is.
    let tx = live_tv(&mut r, "dQw4w9WgXcQ");
    let gen = tap.generation();
    fill(&tx);
    r.until("anchor", |e| live_feed(e).anchor().is_some());
    assert_eq!(tap.anchor().unwrap().gen, gen);
    assert!(!tap.held() && !tap.drained());
    assert_eq!(r.engine.sh.now_shared.read().source, "livetv:dQw4w9WgXcQ");
    // Paused: a live stream is not held but thrown away at the pace of the clock (4096 frames a
    // chunk, 48 kHz: about 12 a second).
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("paused", |e| e.out.ambient.is_paused());
    let n = taken(&mut r, &tx, 1.0);
    assert!((8..=14).contains(&n), "{n} chunks in a second");
    assert!(!tap.held());
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("plays again", |e| !e.out.ambient.is_paused());

    // The pipeline starts again as a regular video: a new generation, taken while it plays.
    drop(tx);
    let (gen2, tx) = tap.install(false);
    assert!(gen2 > gen && tap.anchor().is_none());
    fill(&tx);
    r.until("anchor of the video", |e| live_feed(e).anchor().is_some());
    assert_eq!(tap.anchor().unwrap().gen, gen2);
    // Paused: a video is held, nothing is taken.
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("held", |e| live_feed(e).held());
    assert_eq!(taken(&mut r, &tx, 0.5), 0);
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("released", |e| !live_feed(e).held());
    // During the call to prayer it is held too, and released afterwards.
    r.jump(602.0);
    r.until("adhan playing", playing);
    r.until("held for the call", |e| live_feed(e).held());
    assert_eq!(taken(&mut r, &tx, 0.5), 0);
    r.jump(ADHAN + 30.0);
    r.until("released after the call", |e| !live_feed(e).held());
    // The video ends: said once everything was played.
    assert!(!tap.drained());
    drop(tx);
    r.until("ended", |e| live_feed(e).drained());
    assert_eq!(tap.generation(), gen2);
}

#[test]
fn stop_during_the_adhan_ends_it_without_reporting_a_fault() {
    let mut r = Rig::cold(2.0, |d| {
        wav(&d.join("adhan.mp3"), ADHAN);
        wav(&d.join("salawat.mp3"), ADHAN);
    });
    r.until("adhan playing", |e| up(e) && playing(e));
    let t0 = r.mono();
    r.until("heard", |e| {
        e.mono_origin.elapsed().as_secs_f64() > t0 + 2.0
    });
    r.tx.send(AudioCmd::Stop).unwrap();
    r.until("ended", |e| e.sh.now_shared.read().event.is_none());
    assert!(!playing(&r.engine));
    r.jump(ADHAN + GAP); // in the middle of the salawat
    r.tick();
    assert!(!playing(&r.engine), "the salawat is skipped too");
    assert!(r
        .records
        .iter()
        .all(|x| !matches!(x.outcome, Outcome::Failed(_))));
}

/// Adhan and salawat are one sequence: five seconds of real silence between them, the speakers stay
/// at the volume of the call, and only then does the music come back.
#[test]
fn salawat_follows_the_adhan_after_five_seconds_of_silence() {
    const SALAWAT: f64 = 12.0;
    let mut r = Rig::cold(-60.0, |d| {
        wav(&d.join("adhan.mp3"), ADHAN);
        wav(&d.join("salawat.mp3"), SALAWAT);
    });
    r.until("music playing", |e| up(e) && pos(&e.out.ambient) > 0.3);
    r.jump(62.0 - r.mono());
    assert!(playing(&r.engine));
    assert_eq!(r.duck.try_recv(), Ok(true));
    r.tick();
    let music = pos(&r.engine.out.ambient);

    r.jump(ADHAN); // 2 s after the end
    r.tick();
    assert!(r.engine.sh.now_shared.read().event.is_none());
    assert!(!playing(&r.engine));
    assert_eq!(r.engine.out.ambient.volume(), 0.0, "silence in the gap");
    assert!(r.duck.try_recv().is_err(), "ducking spans the gap");

    r.jump(4.0); // 1 s into the salawat
    assert_eq!(
        r.engine.sh.now_shared.read().event.as_deref(),
        Some("Salawat")
    );
    assert!(playing(&r.engine));
    let at = pos(&r.engine.out.events);
    assert!((0.5..2.5).contains(&at), "from the beginning: {at}");
    assert!(r.engine.out.ambient.is_paused());

    r.jump(SALAWAT);
    r.tick();
    assert!(!playing(&r.engine) && !r.engine.out.ambient.is_paused());
    let v = r.engine.out.ambient.volume();
    assert!(v > 0.0 && v < 0.5, "fading in: {v}");
    assert_eq!(r.duck.try_recv(), Ok(false));
    let after = pos(&r.engine.out.ambient);
    assert!((music..music + 1.5).contains(&after), "{music} -> {after}");
    let labels: Vec<&str> = r.records.iter().map(|x| x.label.as_str()).collect();
    assert_eq!(labels, ["Dhuhr", "Dhuhr", "Salawat", "Salawat"]);
}

/// The music gets quieter in a straight line over the ten seconds before the call.
#[test]
fn music_fades_out_evenly_over_ten_seconds() {
    let mut r = Rig::new(-60.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.1);
    for left in [12.0, 10.0, 7.5, 5.0, 2.5, 0.5] {
        r.base += event(&Settings::default(), "Dhuhr") as f64 - left - r.now();
        let want = (left / 10.0_f64).min(1.0) * 0.8;
        let (now, mono) = (r.now(), r.mono());
        r.engine.tick_at(now, mono);
        let v = f64::from(r.engine.out.ambient.volume());
        assert!((v - want).abs() < 0.01, "{left} s before: {v}, not {want}");
        assert!(!r.engine.out.ambient.is_paused());
    }
}

#[test]
fn restart_during_the_adhan_joins_at_the_right_position() {
    let mut r = Rig::new(8.0);
    r.until("adhan playing", playing);
    r.tick();
    let (at, want) = (pos(&r.engine.out.events), 8.0 + r.mono());
    assert!((at - want).abs() < 0.6, "{at} instead of {want}");
    // The music has not been heard yet and starts only afterwards.
    assert_eq!(r.engine.out.ambient.volume(), 0.0);
    r.jump(ADHAN + 15.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.1);
}

#[test]
fn test_adhan_plays_at_once_without_ducking_or_a_record() {
    let mut r = Rig::new(-3600.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.3);
    let epoch = r.now() as i64 + 1;
    *r.engine.sh.test_event.write() = Some(Announcement {
        epoch,
        file: "adhan.mp3",
        label: "dhuhr".into(),
        then: None,
    });
    r.until("test playing", playing);
    let np = r.engine.sh.now_shared.read().clone();
    assert_eq!(
        (np.event.as_deref(), np.event_test, np.paused),
        (Some("dhuhr"), true, true)
    );
    r.jump(ADHAN + 15.0);
    r.until("music again", |e| !e.out.ambient.is_paused());
    assert!(r.duck.try_recv().is_err());
    assert!(r.records.is_empty());
    // No salawat after a test.
    assert!(r.engine.sh.now_shared.read().event.is_none());
}

#[test]
fn changed_settings_apply_within_two_seconds() {
    let mut r = Rig::new(-60.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.1);
    r.engine.sh.settings.write().enable_dhuhr = false;
    r.jump(62.0);
    r.tick();
    assert!(!playing(&r.engine), "turned off: silent");
    assert!((r.engine.out.ambient.volume() - 0.8).abs() < 1e-6);
    r.engine.sh.settings.write().enable_dhuhr = true;
    let t0 = r.mono();
    r.until("playing after all", playing);
    let took = r.mono() - t0;
    assert!(took < 2.5, "{took} s");
}

/// The clock is set back when the network returns: the call plays at its new time.
#[test]
fn clock_set_back_plays_the_call_again_at_its_time() {
    let mut r = Rig::new(60.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.1);
    assert!(!playing(&r.engine));
    r.jump(-59.0);
    r.until("adhan playing", playing);
}

#[test]
fn stop_ends_only_the_running_call() {
    let mut r = Rig::new(2.0);
    r.until("adhan playing", playing);
    r.tx.send(AudioCmd::Stop).unwrap();
    r.until("ended", |e| e.sh.now_shared.read().event.is_none());
    let s = Settings::default();
    r.jump((event(&s, "Asr") - event(&s, "Dhuhr")) as f64);
    r.until("the next one plays", playing);
    assert_eq!(r.engine.sh.now_shared.read().event.as_deref(), Some("Asr"));
}

#[test]
fn pause_during_the_adhan_applies_afterwards() {
    let mut r = Rig::new(2.0);
    r.until("adhan playing", playing);
    assert!(!r.engine.sh.now_shared.read().user_paused);
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("remembered", |e| e.sh.now_shared.read().user_paused);
    r.jump(ADHAN + 30.0);
    r.tick();
    assert!(r.engine.out.ambient.is_paused());
}

#[test]
fn next_while_paused_plays_the_next_track() {
    let mut r = Rig::new(-600.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.1);
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("paused", |e| e.out.ambient.is_paused());
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("next", |e| {
        let n = e.sh.now_shared.read();
        n.file == "b.mp3" && !n.paused
    });
}

#[test]
fn stop_after_this_track() {
    let mut r = Rig::new(-600.0);
    r.until("music playing", |e| pos(&e.out.ambient) > 0.1);
    // Shortly before the end, the next track is already buffered.
    r.tx.send(AudioCmd::AmbientSeek(118_000)).unwrap();
    r.until("preloaded", |e| e.list.buffered.len() == 2);
    r.tx.send(AudioCmd::StopAfterCurrent(true)).unwrap();
    r.until("stopped", |e| e.sh.now_shared.read().user_paused);
    r.tick();
    let n = r.engine.sh.now_shared.read().clone();
    assert_eq!((n.file.as_str(), n.stop_after_current), ("b.mp3", false));
    assert!(pos(&r.engine.out.ambient) < 0.3);
    // Whoever picks a track wants to hear it.
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.tx.send(AudioCmd::StopAfterCurrent(true)).unwrap();
    r.tick();
    let a = r.dir.path().join("a.mp3");
    r.tx.send(AudioCmd::AmbientJump(a)).unwrap();
    r.until("selected", |e| {
        let n = e.sh.now_shared.read();
        n.file == "a.mp3" && !n.paused && !n.stop_after_current
    });
}

#[test]
fn without_repeat_the_list_stops_at_the_end_and_starts_over() {
    let mut r = Rig::new(-600.0);
    r.tx.send(AudioCmd::AmbientLoop(false)).unwrap();
    for f in ["a.mp3", "b.mp3"] {
        r.until(f, |e| {
            e.sh.now_shared.read().file == f && pos(&e.out.ambient) > 0.1
        });
        r.tx.send(AudioCmd::AmbientSeek(119_500)).unwrap();
    }
    r.until("at the end", |e| e.sh.now_shared.read().user_paused);
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("from the beginning", |e| {
        e.sh.now_shared.read().file == "a.mp3" && pos(&e.out.ambient) > 0.1
    });
}

/// Reads like snapserver: a 20 ms chunk at a time, at its own pace. Collects the audio.
struct FakeSnapserver {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Vec<i16>>,
}

impl FakeSnapserver {
    fn start(fifo: &Path) -> Self {
        use std::io::Read;
        let stop = Arc::new(AtomicBool::new(false));
        let (done, fifo) = (stop.clone(), fifo.to_path_buf());
        let thread = std::thread::spawn(move || {
            let mut file = File::open(fifo).unwrap();
            let (mut heard, mut chunk) = (Vec::new(), [0u8; 48 * 20 * 4]);
            let mut next = Instant::now();
            while !done.load(Ordering::SeqCst) && file.read_exact(&mut chunk).is_ok() {
                let samples = chunk.as_chunks::<2>().0.iter();
                heard.extend(samples.map(|b| i16::from_le_bytes(*b)));
                next += Duration::from_millis(20);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            heard
        });
        Self { stop, thread }
    }

    fn stop(self) -> Vec<i16> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.join().unwrap()
    }
}

#[test]
fn call_to_prayer_goes_directly_to_snapserver_and_survives_its_restart() {
    const LEVEL: i16 = 10_000;
    let pipe = tempfile::tempdir().unwrap();
    let path = pipe.path().join("fifo");
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    let output: Opener = {
        let path = path.clone();
        Opener::new("fifo", move |q: &Arc<Queues>| {
            crate::plugins::snapcast_open_fifo(&path, q)
        })
    };
    let files = |d: &Path| wav_at(&d.join("adhan.mp3"), ADHAN, LEVEL);
    let mut r = Rig::with_output(2.0, WORKS, files, Some(output));
    // No snapserver yet: the engine runs and the missing device is reported.
    r.until("adhan plays without a reader", playing);
    assert!(!up(&r.engine));

    let server = FakeSnapserver::start(&path);
    let t0 = Instant::now();
    r.until("snapserver receives audio", up);
    r.until("some audio", move |_| t0.elapsed() > Duration::from_secs(3));
    let secs = t0.elapsed().as_secs_f64();
    let heard = server.stop();
    // 48 kHz, stereo, at the reader's pace and with the configured level.
    let frames = heard.len() as f64 / 2.0;
    assert!(
        frames > 48_000.0 && frames < 48_000.0 * (secs + 0.1),
        "{frames} in {secs} s"
    );
    let want = f32::from(LEVEL) * 0.8;
    let loud = heard
        .iter()
        .filter(|s| (f32::from(**s) - want).abs() < 50.0);
    assert!(loud.count() > heard.len() / 2, "level");

    r.until("failure noticed", |e| !up(e));
    let server = FakeSnapserver::start(&path);
    r.until("playing again", up);
    let (at, clock) = (pos(&r.engine.out.events), r.now() - (r.base - 2.0));
    assert!(
        (at - clock).abs() < 1.5,
        "at the right position: {at} instead of {clock}"
    );
    assert!(server.stop().iter().any(|s| *s != 0));
}

#[test]
fn a_regular_file_is_not_an_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fifo");
    std::fs::write(&file, "").unwrap();
    let mut r = Rig::with_output(
        -60.0,
        WORKS,
        |_| {},
        Some({
            let file = file.clone();
            Opener::new("file", move |q: &Arc<Queues>| {
                crate::plugins::snapcast_open_fifo(&file, q)
            })
        }),
    );
    let t0 = Instant::now();
    r.until("attempts", move |_| {
        t0.elapsed() > Duration::from_millis(300)
    });
    assert!(!up(&r.engine));
    assert_eq!(std::fs::metadata(&file).unwrap().len(), 0);
}
