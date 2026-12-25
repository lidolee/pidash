//! The user's own songs between those of the playlist, and what must not carry over from one song
//! to the next.

use super::*;

fn now(r: &Rig) -> (String, bool) {
    let n = r.engine.sh.now_shared.read();
    (n.file.clone(), n.user_paused)
}

/// Songs of the playlist, two minutes each.
fn playlist(r: &mut Rig, songs: &[&str]) {
    let paths: Vec<_> = songs.iter().map(|n| r.dir.path().join(n)).collect();
    for p in paths.iter().filter(|p| !p.exists()) {
        wav(p, 120.0);
    }
    let mut p = r.engine.sh.plan.write();
    p.files = paths;
    p.version += 1;
}

fn queue(r: &Rig, song: &str) {
    let file = r.dir.path().join(song);
    wav(&file, 120.0);
    r.tx.send(AudioCmd::QueueAdd { file, next: true }).unwrap();
}

fn plays(song: &'static str) -> impl Fn(&Engine) -> bool {
    move |e| e.sh.now_shared.read().file == song && pos(&e.out.ambient) > 0.1
}

/// The playlist is edited while a song from the user's queue plays: that one plays on, and the
/// playlist continues where it was.
#[test]
fn a_queued_song_survives_a_change_of_the_playlist() {
    let mut r = Rig::new(-3600.0);
    playlist(&mut r, &["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
    r.until("a", plays("a.mp3"));
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("b", plays("b.mp3"));
    queue(&r, "x.mp3");
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("x", plays("x.mp3"));
    let before = pos(&r.engine.out.ambient);
    playlist(&mut r, &["b.mp3", "c.mp3", "d.mp3"]);
    r.tick();
    r.tick();
    assert_eq!(now(&r).0, "x.mp3");
    assert!(pos(&r.engine.out.ambient) >= before, "without a restart");
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("c", plays("c.mp3"));
}

/// A song from the queue that is only preloaded is not lost when the sink has to be emptied.
#[test]
fn a_preloaded_queued_song_is_not_lost() {
    let mut r = Rig::new(-3600.0);
    playlist(&mut r, &["a.mp3", "b.mp3", "c.mp3"]);
    r.until("a", plays("a.mp3"));
    queue(&r, "x.mp3");
    r.tx.send(AudioCmd::AmbientSeek(115_000)).unwrap();
    r.until("preloaded", |e| e.list.buffered.len() == 2);
    // The song that plays is removed: its place takes the queue, then the playlist.
    playlist(&mut r, &["b.mp3", "c.mp3"]);
    r.until("x", plays("x.mp3"));
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("b", plays("b.mp3"));
}

/// "Play this song" means at once: the songs waiting in the user's queue come after it, whether one
/// of them is preloaded already or not.
#[test]
fn a_picked_song_plays_before_the_queue() {
    for preloaded in [false, true] {
        let mut r = Rig::new(-3600.0);
        playlist(&mut r, &["a.mp3", "b.mp3", "c.mp3", "d.mp3"]);
        r.until("a", plays("a.mp3"));
        queue(&r, "x.mp3");
        if preloaded {
            r.tx.send(AudioCmd::AmbientSeek(115_000)).unwrap();
            r.until("preloaded", |e| e.list.buffered.len() == 2);
        }
        let file = r.dir.path().join("c.mp3");
        r.tx.send(AudioCmd::AmbientJump(file)).unwrap();
        r.tick();
        for song in ["c.mp3", "x.mp3", "d.mp3"] {
            r.until(song, |e| pos(&e.out.ambient) > 0.1);
            r.tick();
            assert_eq!(now(&r).0, song, "preloaded: {preloaded}");
            r.tx.send(AudioCmd::AmbientSkip).unwrap();
            r.tick();
        }
    }
}

/// Picked while paused, e.g. the song to resume after a restart: the preview shows the order in
/// which the songs will play.
#[test]
fn the_preview_names_a_picked_song_before_the_queue() {
    let mut r = Rig::new(-3600.0);
    playlist(&mut r, &["a.mp3", "b.mp3"]);
    r.until("a", plays("a.mp3"));
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    queue(&r, "x.mp3");
    let file = r.dir.path().join("b.mp3");
    r.tx.send(AudioCmd::AmbientJump(file)).unwrap();
    r.tick();
    let next = r.engine.sh.now_shared.read().upcoming.clone();
    let next: Vec<_> = next.iter().map(|u| (u.file.as_str(), u.queued)).collect();
    assert_eq!(next[..2], [("b.mp3", false), ("x.mp3", true)]);
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("b", plays("b.mp3"));
}

/// The end of a hold resumes only what the hold has paused.
#[test]
fn a_hold_ends_without_overriding_another_pause() {
    use AudioCmd::{AmbientHold, AmbientPause, AmbientRelease, AmbientStop};
    let cases = [
        (vec![AmbientHold], true),
        (vec![AmbientHold, AmbientRelease], false),
        (vec![AmbientPause(true), AmbientHold, AmbientRelease], true),
        (vec![AmbientHold, AmbientPause(false)], false),
        (
            vec![
                AmbientHold,
                AmbientPause(false),
                AmbientPause(true),
                AmbientRelease,
            ],
            true,
        ),
        (vec![AmbientHold, AmbientStop, AmbientRelease], true),
    ];
    for (case, (cmds, paused)) in cases.into_iter().enumerate() {
        let mut r = Rig::new(-3600.0);
        cmds.into_iter().for_each(|c| r.tx.send(c).unwrap());
        r.tick();
        assert_eq!(now(&r).1, paused, "case {case}");
    }
}

/// Paused since the last run, then the user picks another song: the saved position belongs to
/// nobody any more.
#[test]
fn a_saved_position_does_not_outlive_another_choice() {
    let mut r = Rig::cold(-3600.0, |_| {});
    let path = |r: &Rig, n: &str| r.dir.path().join(n);
    let (file, position_ms) = (path(&r, "b.mp3"), 60_000);
    r.tx.send(AudioCmd::AmbientResume { file, position_ms })
        .unwrap();
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("device open", up);
    r.tick();
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    let file = path(&r, "a.mp3");
    r.tx.send(AudioCmd::AmbientJump(file)).unwrap();
    r.until("a", plays("a.mp3"));
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("b", plays("b.mp3"));
    assert!(pos(&r.engine.out.ambient) < 5.0, "from the beginning");
}

/// Dragging the slider after the list has ended moves nothing, not even the next song.
#[test]
fn seeking_without_a_song_does_not_hit_the_next_one() {
    let mut r = Rig::new(-3600.0);
    playlist(&mut r, &["a.mp3"]);
    r.tx.send(AudioCmd::AmbientLoop(false)).unwrap();
    r.until("a", plays("a.mp3"));
    r.tx.send(AudioCmd::AmbientSeek(119_500)).unwrap();
    r.until("at the end", |e| e.sh.now_shared.read().user_paused);
    r.tx.send(AudioCmd::AmbientSeek(60_000)).unwrap();
    r.tick();
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("a again from its beginning", |e| {
        (0.1..5.0).contains(&pos(&e.out.ambient))
    });
}

/// The last thing heard before the sleep timer pauses is silence, not a burst at the full level.
#[test]
fn the_sleep_timer_pauses_in_silence() {
    let mut r = Rig::new(-3600.0);
    r.until("a", plays("a.mp3"));
    r.tx.send(AudioCmd::FadeOutPause(0)).unwrap();
    r.until("paused", |e| e.out.ambient.is_paused());
    assert_eq!(r.engine.out.ambient.volume(), 0.0);
    // The next play is heard.
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("plays", |e| !e.out.ambient.is_paused());
    assert!((r.engine.out.ambient.volume() - 0.8).abs() < 1e-6);
}

/// A station has no end: "end of this song" must not look armed all night.
#[test]
fn the_end_of_the_song_is_not_awaited_on_the_radio() {
    let mut r = Rig::new(-3600.0);
    {
        let mut p = r.engine.sh.plan.write();
        p.source = "radio:none".into();
        // Nobody listens on this port.
        p.stream = Some("http://127.0.0.1:9/none".into());
        p.files.clear();
        p.version += 1;
    }
    r.tick();
    r.tx.send(AudioCmd::StopAfterCurrent(true)).unwrap();
    r.tick();
    r.tick();
    assert!(!r.engine.sh.now_shared.read().stop_after_current);
}
