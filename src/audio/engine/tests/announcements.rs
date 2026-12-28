//! Announcements that meet each other, a test or a clock that nobody trusts any more, and the
//! exact length of their files.

use super::*;

const SALAWAT: f64 = 6.0;
const FRIDAY: f64 = 8.0;

fn every_sound(dir: &Path) {
    wav(&dir.join("adhan.mp3"), ADHAN);
    wav(&dir.join("adhan_fajr.mp3"), FAJR);
    wav(&dir.join("salawat.mp3"), SALAWAT);
    wav(&dir.join("friday_morning.mp3"), FRIDAY);
}

/// A Friday `offset` seconds away from Fajr, with the Friday sound `minutes` after Fajr.
fn friday(offset: f64, minutes: i64) -> Rig {
    let mut r = Rig::cold(0.0, every_sound);
    let noon = chrono::DateTime::parse_from_rfc3339("2026-11-06T12:00:00Z").unwrap();
    let noon = noon.with_timezone(&chrono::Utc);
    let mut settings = r.engine.sh.settings.read().clone();
    let day = every_plugin().announcements(&settings, noon);
    let near = noon.timestamp() - 43_200..noon.timestamp();
    let fajr = day
        .iter()
        .find(|e| e.label == "Fajr" && near.contains(&e.epoch));
    let fajr = fajr.unwrap().epoch;
    let at = chrono::DateTime::from_timestamp(fajr + minutes * 60, 0).unwrap();
    let at = at.with_timezone(&settings.tz());
    settings.friday_morning_time = at.format("%H:%M").to_string();
    *r.engine.sh.settings.write() = settings;
    r.base = fajr as f64 + offset - r.mono();
    r
}

fn now_playing(r: &Rig) -> crate::audio::NowPlaying {
    r.engine.sh.now_shared.read().clone()
}

/// Ticks until `cond` holds and returns the wall clock, counted from `from`.
#[track_caller]
fn when(r: &mut Rig, from: f64, what: &str, cond: impl Fn(&Engine) -> bool) -> f64 {
    r.until(what, cond);
    r.now() - from
}

fn event_is(label: &'static str) -> impl Fn(&Engine) -> bool {
    move |e| e.sh.now_shared.read().event.as_deref() == Some(label)
}

/// Both due at the same minute: the call is heard to its end, then the salawat, then the Friday
/// sound, each from its beginning.
#[test]
fn friday_sound_due_with_the_call_plays_after_it() {
    let mut r = friday(2.0, 0);
    let fajr = r.now() - 2.0;
    r.until("Fajr", |e| up(e) && playing(e));
    assert_eq!(now_playing(&r).event.as_deref(), Some("Fajr"));
    r.jump(FAJR - 4.0);
    assert_eq!(now_playing(&r).event.as_deref(), Some("Fajr"), "not cut");
    let at = when(&mut r, fajr, "salawat", event_is("Salawat"));
    assert!((FAJR + 4.0..FAJR + 6.5).contains(&at), "{at}");
    let at = when(&mut r, fajr, "Friday sound", event_is("Friday morning"));
    let want = FAJR + SALAWAT + 2.0 * GAP;
    assert!((want - 1.0..want + 1.5).contains(&at), "{at}");
    assert!(playing(&r.engine) && pos(&r.engine.out.events) < 1.0);
    r.until("over", |e| !e.sh.now_shared.read().announcing());
    let all: Vec<_> = r
        .records
        .iter()
        .map(|x| (x.label.as_str(), x.outcome))
        .collect();
    let of = |label| [(label, Outcome::Started), (label, Outcome::Played)];
    assert_eq!(
        all,
        [of("Fajr"), of("Salawat"), of("Friday morning")].concat()
    );
}

/// The Friday sound would still play when the call is due: it waits as well.
#[test]
fn friday_sound_never_plays_into_the_call() {
    let mut r = Rig::cold(0.0, |dir| {
        every_sound(dir);
        wav(&dir.join("friday_morning.mp3"), 90.0);
    });
    let base = friday(-58.0, -1);
    r.base = base.base;
    *r.engine.sh.settings.write() = base.engine.sh.settings.read().clone();
    r.until("device open", up);
    r.tick();
    assert_eq!(now_playing(&r).event, None);
    r.jump(60.0);
    assert_eq!(now_playing(&r).event.as_deref(), Some("Fajr"));
}

/// Stop in the seconds between the call and the salawat ends the whole announcement.
#[test]
fn stop_in_the_pause_skips_the_salawat() {
    let mut r = Rig::cold(2.0, every_sound);
    r.until("adhan playing", |e| up(e) && playing(e));
    to(&mut r, ADHAN + 1.0);
    let np = now_playing(&r);
    assert_eq!(
        (np.event, np.event_next.as_deref()),
        (None, Some("Salawat"))
    );
    assert!(np_announcing(&r), "the pause belongs to the announcement");
    assert!(r.engine.out.ambient.is_paused(), "the music waits");
    r.tx.send(AudioCmd::Stop).unwrap();
    r.tick();
    r.tick();
    assert!(!np_announcing(&r));
    r.jump(GAP);
    assert!(!playing(&r.engine) && !np_announcing(&r));
}

/// Stop in the seconds before a sound of its own silences that sound for good, not only until the
/// order is computed again.
#[test]
fn stop_in_the_pause_before_the_friday_sound_silences_it() {
    let mut r = friday(2.0, 0);
    let fajr = r.now() - 2.0;
    r.until("Fajr", |e| up(e) && playing(e));
    r.jump(fajr + FAJR + GAP + SALAWAT + 1.0 - r.now());
    let next = now_playing(&r).event_next;
    assert_eq!(next.as_deref(), Some("Friday morning"));
    r.tx.send(AudioCmd::Stop).unwrap();
    for secs in [2.0, 3.0, 5.0, 8.0] {
        r.jump(fajr + FAJR + GAP + SALAWAT + secs - r.now());
        r.engine.event.line_calc = f64::NEG_INFINITY;
        r.tick();
        assert!(!np_announcing(&r) && !playing(&r.engine), "{secs}");
    }
}

fn np_announcing(r: &Rig) -> bool {
    r.engine.sh.now_shared.read().announcing()
}

/// The salawat that was cancelled with the call leaves no silence behind.
#[test]
fn music_plays_on_through_the_time_of_a_cancelled_salawat() {
    let mut r = Rig::cold(2.0, every_sound);
    r.until("adhan playing", |e| up(e) && playing(e));
    r.tx.send(AudioCmd::Stop).unwrap();
    r.until("ended", |e| !e.sh.now_shared.read().announcing());
    for left in [6.0, 3.0, 1.0, -1.0] {
        to(&mut r, ADHAN + GAP - left);
        let volume = r.engine.out.ambient.volume();
        assert!((volume - 0.8).abs() < 1e-6, "{left} s before: {volume}");
    }
}

/// Start of Dhuhr on the day of the rig.
fn call(r: &Rig) -> f64 {
    event(&r.engine.sh.settings.read(), "Dhuhr") as f64
}

/// Moves the clock to `secs` after the start of Dhuhr.
fn to(r: &mut Rig, secs: f64) {
    r.jump(call(r) + secs - r.now());
}

/// The owner corrects the time of the call that plays: it goes on, with its salawat, and is not
/// heard again at the new time.
#[test]
fn a_correction_during_the_call_neither_cuts_nor_repeats_it() {
    // Longer than the correction, which comes in whole minutes.
    const LONG: f64 = 100.0;
    for minutes in [1, -1] {
        let mut r = Rig::cold(2.0, |dir| {
            every_sound(dir);
            wav(&dir.join("adhan.mp3"), LONG);
        });
        r.until("adhan playing", |e| up(e) && playing(e));
        let old = call(&r);
        let to = |r: &mut Rig, secs: f64| r.jump(old + secs - r.now());
        r.engine.sh.settings.write().adj_dhuhr += minutes;
        for secs in [10.0, 40.0, 70.0, LONG - 2.0] {
            to(&mut r, secs);
            r.tick();
            assert_eq!(now_playing(&r).event.as_deref(), Some("Dhuhr"));
            let at = pos(&r.engine.out.events);
            assert!((at - secs).abs() < 1.0, "{minutes}: {at} instead of {secs}");
        }
        to(&mut r, LONG + GAP + 2.0);
        assert_eq!(now_playing(&r).event.as_deref(), Some("Salawat"));
        for secs in [LONG + GAP + SALAWAT + 2.0, 200.0] {
            to(&mut r, secs);
            assert!(!np_announcing(&r) && !playing(&r.engine), "{minutes}");
        }
        let began = r.records.iter().filter(|x| x.outcome == Outcome::Started);
        let began: Vec<_> = began.map(|x| x.label.as_str()).collect();
        assert_eq!(began, ["Dhuhr", "Salawat"]);
    }
}

/// Stopped by hand it stays silent, whatever happens to the settings or the service.
#[test]
fn a_stopped_call_stays_silent_after_a_correction_and_a_restart() {
    let mut r = Rig::cold(2.0, every_sound);
    r.until("adhan playing", |e| up(e) && playing(e));
    r.tx.send(AudioCmd::Stop).unwrap();
    r.until("ended", |e| !e.sh.now_shared.read().announcing());
    let old = call(&r);
    r.engine.sh.settings.write().adj_dhuhr += 1;
    for secs in [5.0, 61.0, 70.0] {
        r.jump(old + secs - r.now());
        assert!(!np_announcing(&r) && !playing(&r.engine), "{secs}");
    }

    let stopped = r.engine.sh.status.stopped().expect("noted");
    let mut r = Rig::cold(4.0, every_sound);
    let sounds = r.engine.sh.plugins.sounds();
    r.engine.event.begun = Begun::after_restart(Some(stopped), &sounds);
    r.until("device open", up);
    for secs in [6.0, ADHAN + 1.0, ADHAN + GAP + 2.0] {
        to(&mut r, secs);
        assert!(!np_announcing(&r) && !playing(&r.engine), "{secs}");
    }
    assert!(r.duck.try_recv().is_err(), "the speaker keeps its level");
    let s = Settings::default();
    r.jump((event(&s, "Asr") - event(&s, "Dhuhr")) as f64 - ADHAN - GAP);
    r.until("the next one plays", playing);
    assert_eq!(now_playing(&r).event.as_deref(), Some("Asr"));
}

/// A test that is still playing when the call is due ends for good; the call starts on time and
/// only the call is recorded.
#[test]
fn a_test_gives_way_to_the_call() {
    let mut r = Rig::new(-10.0);
    let test = Announcement {
        epoch: r.now() as i64,
        file: "adhan_fajr.mp3",
        label: "fajr".into(),
        then: None,
    };
    *r.engine.sh.test_event.write() = Some(test);
    r.until("test playing", playing);
    assert!(now_playing(&r).event_test);
    r.until("the call", event_is("Dhuhr"));
    r.tick();
    let (at, want) = (pos(&r.engine.out.events), r.now() - call(&r));
    assert!((at - want).abs() < 0.6, "{at} instead of {want}");
    assert!(!now_playing(&r).event_test);
    assert!(
        r.engine.sh.test_event.read().is_none(),
        "it does not return"
    );
    to(&mut r, ADHAN + 1.0);
    assert!(r.records.iter().all(|x| x.label == "Dhuhr"));
    assert_eq!(r.last(), Some(Outcome::Played));
}

/// The clock is lost during a call: it is heard to its end, and then it is over for the pages, the
/// updates and the speaker too.
#[test]
fn a_call_ends_even_if_the_clock_is_lost_during_it() {
    let mut r = Rig::cold(-60.0, |d| wav(&d.join("adhan.mp3"), 4.0));
    r.until("device open", up);
    to(&mut r, 0.0);
    r.until("adhan playing", |e| pos(&e.out.events) > 0.5);
    assert_eq!(r.duck.try_recv(), Ok(true));
    r.engine.sh.clock_ok = || false;
    r.tick();
    assert!(playing(&r.engine) && np_announcing(&r));
    r.until("over", |e| !e.sh.now_shared.read().announcing());
    assert!(!playing(&r.engine));
    assert_eq!(r.duck.try_recv(), Ok(false));
    assert_eq!(r.last(), Some(Outcome::Played));
}

/// Restarted during a call: the song that was playing stays the one to resume, at its position.
#[test]
fn restart_during_the_call_keeps_the_song_to_resume() {
    let mut r = Rig::cold(2.0, every_sound);
    let file = r.dir.path().join("b.mp3");
    let resume = AudioCmd::AmbientResume {
        file,
        position_ms: 60_000,
    };
    r.tx.send(resume).unwrap();
    r.until("adhan playing", |e| up(e) && playing(e));
    let np = now_playing(&r);
    assert_eq!((np.file.as_str(), np.position_ms), ("b.mp3", 60_000));
    r.jump(120.0);
    r.until("resumed", |e| pos(&e.out.ambient) > 60.0);
    assert_eq!(now_playing(&r).file, "b.mp3");
}

/// Silent MP3 of `frames` frames (1152 samples at 44.1 kHz each). `stated`: number of frames
/// according to its header, if it has one.
fn mp3(path: &Path, frames: usize, stated: Option<u32>) {
    let frame = |fill: &[u8]| {
        let mut f = vec![0u8; 417];
        f[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
        f[36..36 + fill.len()].copy_from_slice(fill);
        f
    };
    let header = stated.map(|n| [b"Info".as_slice(), &[0, 0, 0, 1], &n.to_be_bytes()].concat());
    let mut bytes = header.map_or(Vec::new(), |h| frame(&h));
    bytes.extend(frame(&[]).repeat(frames));
    std::fs::write(path, bytes).unwrap();
}

/// The end of a call is where its sound ends: not at a rounded length, and not after three minutes
/// because the file states none.
#[test]
fn the_length_of_a_sound_is_measured() {
    const FRAMES: usize = 216; // 5.64 s
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    mp3(&path("adhan.mp3"), FRAMES, Some(FRAMES as u32));
    mp3(&path("adhan_fajr.mp3"), FRAMES, None);
    // Most of this one is missing: that must still be noticed as a fault.
    mp3(&path("salawat.mp3"), FRAMES, Some(40 * FRAMES as u32));
    let dirs = [dir.path().into(), path("supplied")];
    let mut files = SoundFiles::new(every_plugin().sounds(), dirs);
    files.check(0.0);
    let t0 = Instant::now();
    let want = FRAMES as f64 * 1152.0 / 44_100.0;
    let right = |secs: f64| (secs - want).abs() < 0.06;
    while !right(files.secs("adhan.mp3")) || !right(files.secs("adhan_fajr.mp3")) {
        let known = ["adhan.mp3", "adhan_fajr.mp3"].map(|f| files.secs(f));
        assert!(t0.elapsed() < Duration::from_secs(10), "{known:?}");
        std::thread::sleep(Duration::from_millis(10));
        files.take_measured();
    }
    std::thread::sleep(Duration::from_millis(200));
    files.take_measured();
    assert!(files.secs("salawat.mp3") > 200.0);
}
