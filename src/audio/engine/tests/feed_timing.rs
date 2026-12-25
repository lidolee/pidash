//! What the engine does with the sound of a pipeline, tick by tick, as a list that must not
//! change: `feed_timing.txt`. Rewritten only on purpose, with `PIDASH_BLESS=1`.
//!
//! Unlike the other engine tests this one does not depend on how fast the machine is: the clock
//! is counted in ticks, and the device takes the music only between two ticks, exactly as much
//! as the tick lasted.

use std::sync::mpsc::{channel, Receiver, Sender, SyncSender};

use parking_lot::Mutex;

use super::*;
use crate::media::feed::Feed;
use crate::media::CHUNK_FRAMES;

const VIDEO: &str = "dQw4w9WgXcQ";
const OTHER: &str = "bNyUyrR0PHo";
/// One tick of the engine in seconds.
const TICK: f64 = 0.1;
/// The engine checks this slowly while the clock cannot be trusted (`UNSYNCED_TICK`).
const SLOW: f64 = 0.5;
/// Ticks before a scene begins.
const WARM_UP: usize = 19;
/// How many samples of rodio's silence are left when a scene begins: they decide when the first
/// sound starts. Any value will do, but always the same.
const SILENCE_LEFT: usize = 210;
/// Length of the call to prayer here.
const CALL: f64 = 3.0;

/// A device that takes the calls to prayer in real time (the engine waits for it when it seeks)
/// but the music only when asked.
struct Stepped {
    /// Take this many hundredths of a second of music.
    ask: Sender<u32>,
    done: Receiver<()>,
    /// Take the music in real time until nothing is queued: the engine is about to empty its
    /// queue and waits for the device to do so.
    free: Arc<AtomicBool>,
    /// The music of the device, to take some of it by hand.
    music: Receiver<Tap>,
}

fn stepped() -> (Opener, Stepped) {
    let (ask, asked) = channel::<u32>();
    let (done_tx, done) = channel();
    let (music_tx, music) = channel();
    let asked = Arc::new(Mutex::new(asked));
    let free = Arc::new(AtomicBool::new(false));
    let opener = {
        let free = free.clone();
        Opener::new("test", move |q: &Arc<Queues>| {
            let closed = Arc::new(AtomicBool::new(false));
            let (stop, [mut calls, mut music]) = (closed.clone(), q.taps());
            let (asked, done, free) = (asked.clone(), done_tx.clone(), free.clone());
            let [_, by_hand] = q.taps();
            let _ = music_tx.send(by_hand);
            std::thread::spawn(move || {
                let take = |t: &mut Tap| {
                    let n = t.sample_rate() as usize * t.channels() as usize / 100;
                    t.take(n).for_each(drop);
                };
                let mut next = Instant::now();
                while !stop.load(Ordering::SeqCst) {
                    take(&mut calls);
                    if free.load(Ordering::SeqCst) {
                        // Frame by frame, to stop exactly where the queue is empty: what follows
                        // is rodio's silence, and how much of that has passed decides when the
                        // next sound starts.
                        let silence = |t: &Tap| (t.channels(), t.sample_rate()) == (1, 44_100);
                        let n = music.sample_rate() as usize * music.channels() as usize / 100;
                        (0..n).find(|_| silence(&music) || music.next().is_none());
                        if silence(&music) {
                            free.store(false, Ordering::SeqCst);
                        }
                    }
                    next += Duration::from_millis(10);
                    loop {
                        let left = next.saturating_duration_since(Instant::now());
                        let Ok(n) = asked.lock().recv_timeout(left) else {
                            break;
                        };
                        (0..n).for_each(|_| take(&mut music));
                        let _ = done.send(());
                    }
                }
            });
            Ok(Box::new(FakeDevice(closed)) as Box<dyn std::any::Any>)
        })
    };
    let stepped = Stepped {
        ask,
        done,
        free,
        music,
    };
    (opener, stepped)
}

struct Scene {
    r: Rig,
    device: Stepped,
    feed: Arc<Feed>,
    /// The pipeline's end of the channel.
    tx: Option<SyncSender<Vec<f32>>>,
    mono: f64,
    lines: Vec<String>,
}

impl Scene {
    /// Nothing selected, the device open; the call to prayer is `until_call` seconds away.
    fn new(name: &str, until_call: f64) -> Self {
        let (opener, device) = stepped();
        let files = |dir: &Path| wav(&dir.join("adhan.mp3"), CALL);
        let r = Rig::with_output(0.0, WORKS, files, Some(opener));
        {
            let mut p = r.engine.sh.plan.write();
            p.source.clear();
            p.files.clear();
        }
        r.engine.sh.settings.write().enable_salawat = false;
        let feed = live_feed(&r.engine).clone();
        let mut s = Self {
            r,
            device,
            feed,
            tx: None,
            mono: 0.0,
            lines: vec![format!("# {name}")],
        };
        s.r.base -= 3600.0;
        let t0 = Instant::now();
        for _ in 0..WARM_UP {
            s.tick_quietly(TICK, false);
        }
        while !up(&s.r.engine) {
            assert!(t0.elapsed() < Duration::from_secs(20), "no device");
            std::thread::sleep(Duration::from_millis(10));
        }
        // Until the device counts as open, the engine discards the silence, on a busy machine more
        // of it.
        let mut music = s.device.music.recv().unwrap();
        while music.current_frame_len() != Some(SILENCE_LEFT) {
            music.next();
        }
        s.r.base += 3600.0 - s.mono - until_call;
        s
    }

    fn tick_quietly(&mut self, secs: f64, free: bool) -> usize {
        self.device.free.store(free, Ordering::SeqCst);
        self.r.engine.tick_at(self.r.base + self.mono, self.mono);
        self.device.free.store(false, Ordering::SeqCst);
        // The channel is kept full, so what fits now is what the engine took.
        let mut took = 0;
        if let Some(tx) = &self.tx {
            while tx.try_send(vec![0.0; CHUNK_FRAMES * 2]).is_ok() {
                took += 1;
            }
        }
        self.device.ask.send((secs * 100.0).round() as u32).unwrap();
        self.device.done.recv().unwrap();
        self.mono += secs;
        took
    }

    /// One tick and its line.
    fn tick(&mut self, secs: f64, free: bool) {
        let took = self.tick_quietly(secs, free);
        let n = self.r.engine.sh.now_shared.read().clone();
        let anchor = self.feed.anchor();
        let anchor = anchor.map_or("-".into(), |a| format!("{}/{}", a.gen, a.head_frames));
        self.lines.push(format!(
            "took={took} held={} anchor={anchor} ended={} gen={} source={} paused={} event={} volume={:.3}",
            u8::from(self.feed.held()),
            u8::from(self.feed.drained()),
            self.feed.generation(),
            if n.source.is_empty() { "-" } else { &n.source },
            u8::from(n.paused),
            n.event.as_deref().unwrap_or("-"),
            self.r.engine.out.ambient.volume(),
        ));
    }

    fn ticks(&mut self, what: &str, n: usize) {
        self.lines.push(format!("## {what}"));
        (0..n).for_each(|_| self.tick(TICK, false));
    }

    /// Like [`Scene::ticks`], but the first tick empties a queue that is not empty.
    fn ticks_after_switch(&mut self, what: &str, n: usize) {
        self.lines.push(format!("## {what}"));
        self.tick(TICK, true);
        (1..n).for_each(|_| self.tick(TICK, false));
    }

    fn select(&mut self, source: &str, stream: Option<&str>, files: &[&str]) {
        let dir = self.r.dir.path();
        let mut p = self.r.engine.sh.plan.write();
        p.source = source.into();
        p.stream = stream.map(Into::into);
        p.files = files.iter().map(|f| dir.join(f)).collect();
        p.version += 1;
    }

    fn tv(&mut self, id: &str) {
        let source = format!("livetv:{id}");
        self.select(&source, Some(&source), &[]);
    }

    /// The pipeline starts and fills its channel.
    fn pipeline(&mut self, is_live: bool) {
        let tx = self.feed.install(is_live).1;
        while tx.try_send(vec![0.0; CHUNK_FRAMES * 2]).is_ok() {}
        self.tx = Some(tx);
    }

    fn pause(&mut self, on: bool) {
        self.r.tx.send(AudioCmd::AmbientPause(on)).unwrap();
    }
}

fn live_plays() -> Scene {
    let mut s = Scene::new("live plays", 600.0);
    s.tv(VIDEO);
    s.ticks("selected, no pipeline yet", 3);
    s.pipeline(true);
    s.ticks("the pipeline runs", 25);
    s
}

fn call_over_a_live_stream() -> Scene {
    let mut s = Scene::new("a call to prayer over a live stream", 1.5);
    s.tv(VIDEO);
    s.pipeline(true);
    s.ticks("plays, lowered already", 15);
    s.ticks("the call", (CALL / TICK) as usize);
    s.ticks("afterwards", 25);
    s
}

fn call_over_a_video() -> Scene {
    let mut s = Scene::new("a call to prayer over a video", 1.5);
    s.tv(VIDEO);
    s.pipeline(false);
    s.ticks("plays, lowered already", 15);
    s.ticks("the call", (CALL / TICK) as usize);
    s.ticks("afterwards", 25);
    s
}

fn pause() -> Scene {
    let mut s = Scene::new("pause", 600.0);
    s.tv(VIDEO);
    s.pipeline(true);
    s.ticks("a live stream plays", 8);
    s.pause(true);
    s.ticks("paused", 25);
    s.pause(false);
    s.ticks("plays again", 8);
    s.tx = None;
    s.pipeline(false);
    s.ticks("the same as a video", 40);
    s.pause(true);
    s.ticks("paused", 12);
    s.pause(false);
    s.ticks("plays again", 8);
    s
}

fn pipeline_restart() -> Scene {
    let mut s = Scene::new("pipeline restart", 600.0);
    s.tv(VIDEO);
    s.pipeline(true);
    s.ticks("plays", 8);
    s.tx = None;
    s.ticks("ffmpeg is gone", 4);
    s.feed.clear();
    s.ticks("its supervisor has noticed", 8);
    s.pipeline(true);
    s.ticks("the next one runs", 40);
    s.pause(true);
    s.ticks("paused", 5);
    s.tx = None;
    s.feed.clear();
    s.ticks("gone while paused", 5);
    s.pipeline(true);
    s.ticks("the next one while paused", 12);
    s.pause(false);
    s.ticks("plays again", 8);
    s
}

fn video_ends() -> Scene {
    let mut s = Scene::new("video ends", 600.0);
    s.tv(VIDEO);
    s.pipeline(false);
    s.ticks("plays", 8);
    s.tx = None;
    s.ticks("the pipeline has ended, the rest plays out", 110);
    s
}

fn clock_untrusted() -> Scene {
    let mut s = Scene::new("clock untrusted", 600.0);
    s.tv(VIDEO);
    s.pipeline(true);
    s.ticks("plays", 8);
    s.r.engine.sh.clock_ok = || false;
    s.lines.push("## the clock cannot be trusted".into());
    (0..6).for_each(|_| s.tick(SLOW, false));
    s.r.engine.sh.clock_ok = || true;
    s.ticks("trusted again", 10);
    s
}

fn switching() -> Scene {
    let mut s = Scene::new("radio, TV, playlist, TV", 600.0);
    // Nobody listens on this port: the station stays silent.
    s.select("radio:none", Some("http://127.0.0.1:9/none"), &[]);
    s.ticks("radio", 8);
    s.tv(VIDEO);
    s.ticks("TV, no pipeline yet", 4);
    s.pipeline(true);
    s.ticks("its pipeline runs", 10);
    s.select("p", None, &["a.mp3"]);
    s.tx = None;
    s.feed.clear();
    s.ticks_after_switch("playlist", 8);
    s.tv(OTHER);
    s.ticks_after_switch("TV, no pipeline yet", 4);
    s.pipeline(true);
    s.ticks("its pipeline runs", 10);
    s
}

/// The whole list. Every scene starts a fresh engine.
#[test]
fn feed_timing_is_unchanged() {
    let scenes: [fn() -> Scene; 8] = [
        live_plays,
        call_over_a_live_stream,
        call_over_a_video,
        pause,
        pipeline_restart,
        video_ends,
        clock_untrusted,
        switching,
    ];
    let scenes: Vec<_> = scenes.map(std::thread::spawn).into_iter().collect();
    let lists = scenes
        .into_iter()
        .map(|s| s.join().unwrap().lines.join("\n"));
    let actual = lists.collect::<Vec<_>>().join("\n\n") + "\n";
    crate::test_support::assert_golden("src/audio/engine/tests/feed_timing.txt", &actual);
}
