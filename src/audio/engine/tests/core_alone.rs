//! The core alone in the engine: radio on a device with every plugin switched off and without
//! yt-dlp. The reader is the real one; only ffmpeg is a script that writes a tone.

use std::sync::atomic::AtomicU64;

use super::*;

/// The plugins of a device where every switch is off and yt-dlp is not installed.
fn no_plugin() -> Plugins {
    let db = crate::db::open_in_memory();
    let off = |p: Arc<dyn plugins::Plugin>| (p.id().to_string(), false.into());
    let off: serde_json::Map<_, _> = plugins::all().into_iter().map(off).collect();
    crate::db::kv_set(&db, "plugins", &serde_json::Value::from(off).to_string());
    let none = crate::tools::Tools::for_test("/nonexistent/yt-dlp".into(), "/nonexistent".into());
    let plugins = Plugins::new(plugins::all(), &db, &none);
    assert_eq!(plugins.off().split(' ').count(), plugins::all().len());
    plugins
}

/// A speaker that pulls in real time and counts the samples that are not silence.
fn speaker(heard: Arc<AtomicU64>) -> Opener {
    struct Open(Arc<AtomicBool>);
    impl Drop for Open {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    Opener::new("test", move |queues: &Arc<Queues>| {
        let closed = Arc::new(AtomicBool::new(false));
        let (stop, heard, mut taps) = (closed.clone(), heard.clone(), queues.taps());
        std::thread::spawn(move || {
            let mut next = Instant::now();
            while !stop.load(Ordering::SeqCst) {
                for tap in &mut taps {
                    let n = tap.sample_rate() as usize * tap.channels() as usize / 100;
                    let loud = tap.take(n).filter(|sample| sample.abs() > 0.01).count();
                    heard.fetch_add(loud as u64, Ordering::SeqCst);
                }
                next += Duration::from_millis(10);
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
        Ok(Box::new(Open(closed)) as Box<dyn std::any::Any>)
    })
}

/// Stands in for ffmpeg: notes its process and how it was called in `calls`, then writes a tone
/// as the engine asks for it (f32, little-endian). The first one ends after two seconds, like a
/// station that hangs up, unless the file `again` is there; every later one plays until it is
/// ended.
fn fake_ffmpeg(dir: &Path) -> PathBuf {
    let tone: Vec<u8> = std::iter::repeat_n(0.25f32.to_le_bytes(), 48_000)
        .flatten()
        .collect();
    std::fs::write(dir.join("tone"), tone).unwrap();
    let script = format!(
        "#!/bin/sh\ncd '{}' || exit 1\necho \"$$ $*\" >> calls\n\
         if [ ! -e again ]; then : > again; cat tone tone tone tone; exit 0; fi\n\
         while cat tone; do :; done\n",
        dir.display()
    );
    let path = dir.join("ffmpeg");
    crate::test_support::write_script(&path, &script);
    path
}

/// Process id and arguments of every start of the stand-in.
fn calls(dir: &Path) -> Vec<(u32, String)> {
    let text = std::fs::read_to_string(dir.join("calls")).unwrap_or_default();
    let call = |line: &str| {
        let (pid, args) = line.split_once(' ')?;
        Some((pid.parse().ok()?, args.to_string()))
    };
    text.lines().filter_map(call).collect()
}

fn runs(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// A device with every plugin off and no yt-dlp that has just selected a station: the engine
/// with the real reader and the stand-in for ffmpeg, and what its speaker has heard so far.
/// `steady`: the station never hangs up.
fn tuned_in(steady: bool) -> (Rig, Arc<AtomicU64>, &'static str) {
    let heard = Arc::new(AtomicU64::new(0));
    let out = Some(speaker(heard.clone()));
    let mut r = Rig::with_plugins(700.0, WORKS, |_| {}, out, no_plugin(), Vec::new());
    r.until("device open", up);
    assert!(r.engine.sh.plugins.sounds().is_empty() && r.engine.sh.feeds.is_empty());
    r.engine.stream.ffmpeg = fake_ffmpeg(r.dir.path());
    if steady {
        std::fs::write(r.dir.path().join("again"), "").unwrap();
    }
    let url = crate::radio::stream_url("radio:srf1").unwrap();
    {
        let mut plan = r.engine.sh.plan.write();
        plan.source = "radio:srf1".into();
        plan.stream = Some(url.into());
        plan.files.clear();
        plan.version += 1;
    }
    (r, heard, url)
}

/// A second of stereo sound.
const SECOND: u64 = 2 * 48_000;

/// Has the speaker heard this much more since now?
fn sound(heard: &Arc<AtomicU64>, more: u64) -> impl Fn(&Engine) -> bool {
    let (heard, from) = (heard.clone(), heard.load(Ordering::SeqCst));
    move |_: &Engine| heard.load(Ordering::SeqCst) >= from + more
}

/// Radio is the core's own source: with every plugin off and no yt-dlp, the engine starts its
/// ffmpeg with the address of the station, the sound reaches the speaker, a station that hangs
/// up is called again, and another source ends the process without leaving it behind.
#[test]
fn radio_plays_with_every_plugin_off_and_without_ytdlp() {
    let (mut r, heard, url) = tuned_in(false);
    let dir = r.dir.path().to_path_buf();
    r.until("the station is heard", sound(&heard, SECOND));
    let first = calls(&dir);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(
        first[0].1,
        crate::audio::radio::radio_ffmpeg_args(url).join(" ")
    );
    let now = r.engine.sh.now_shared.read().clone();
    assert_eq!((now.source.as_str(), now.paused), ("radio:srf1", false));

    // The station hangs up: the engine calls again after its pause, and the sound is back.
    r.until("called again", |_| calls(&dir).len() == 2);
    assert!(!runs(first[0].0), "the first reader was not reaped");
    r.until("heard again", sound(&heard, SECOND));
    let reader = calls(&dir)[1].0;
    assert!(runs(reader));

    // Another source: the reader is ended and reaped at once, not left as a zombie.
    {
        let mut plan = r.engine.sh.plan.write();
        plan.source = "p".into();
        plan.stream = None;
        plan.files = vec![dir.join("a.mp3")];
        plan.version += 1;
    }
    r.until("the reader is gone", |e| e.stream.radio_reader.is_none());
    assert!(
        !runs(reader),
        "ffmpeg still runs after the station was left"
    );
    assert_eq!(calls(&dir).len(), 2, "nothing was started for the songs");
}

/// Nobody listens after stop, pause or the sleep timer, so the reader ends within two seconds and
/// with it the connection to the station; it leaves no process behind. The next play calls the
/// station at once and the sound is back.
#[test]
fn a_station_nobody_listens_to_has_no_reader_and_play_calls_it_again_at_once() {
    use crate::audio::command::AudioCmd;
    let stops = [
        ("stop", AudioCmd::AmbientStop),
        ("pause", AudioCmd::AmbientPause(true)),
        ("sleep timer", AudioCmd::FadeOutPause(0)),
    ];
    for (what, stop) in stops {
        let (mut r, heard, _) = tuned_in(true);
        let dir = r.dir.path().to_path_buf();
        r.until("the station is heard", sound(&heard, SECOND));
        let reader = calls(&dir)[0].0;
        assert!(runs(reader), "{what}");

        r.tx.send(stop).unwrap();
        let t0 = Instant::now();
        while runs(reader) {
            assert!(
                t0.elapsed() < Duration::from_secs(2),
                "{what}: ffmpeg runs on"
            );
            r.tick();
        }
        assert!(r.engine.stream.radio_reader.is_none(), "{what}");
        assert!(r.engine.sh.now_shared.read().paused, "{what}");
        // Silence, and nothing is started while it lasts.
        let quiet = heard.load(Ordering::SeqCst);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(700) {
            r.tick();
        }
        assert_eq!(heard.load(Ordering::SeqCst), quiet, "{what}");
        assert_eq!(calls(&dir).len(), 1, "{what}");

        r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
        let t0 = Instant::now();
        r.until("called again", |_| calls(&dir).len() == 2);
        assert!(t0.elapsed() < Duration::from_secs(1), "{what}: play waited");
        r.until("heard again", sound(&heard, SECOND));
        assert!(!r.engine.sh.now_shared.read().paused, "{what}");
        let second = calls(&dir)[1].0;
        drop(r);
        assert!(!runs(second), "{what}: the engine left its reader behind");
    }
}
