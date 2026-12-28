//! The user's own songs between those of the playlist, and what must not carry over from one song
//! to the next.

use super::*;

pub(super) fn now(r: &Rig) -> (String, bool) {
    let n = r.engine.sh.now_shared.read();
    (n.file.clone(), n.user_paused)
}

/// Songs of the playlist, two minutes each.
pub(super) fn playlist(r: &mut Rig, songs: &[&str]) {
    let paths: Vec<_> = songs.iter().map(|n| r.dir.path().join(n)).collect();
    for p in paths.iter().filter(|p| !p.exists()) {
        wav(p, 120.0);
    }
    let mut p = r.engine.sh.plan.write();
    p.files = paths;
    p.version += 1;
}

pub(super) fn queue(r: &Rig, song: &str) {
    let file = r.dir.path().join(song);
    wav(&file, 120.0);
    r.tx.send(AudioCmd::QueueAdd { file, next: true }).unwrap();
}

pub(super) fn plays(song: &'static str) -> impl Fn(&Engine) -> bool {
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

/// Picked while paused, e.g. the song to resume after a restart: the player names it, and the
/// preview shows what plays after it.
#[test]
fn the_preview_names_a_picked_song_before_the_queue() {
    let mut r = Rig::new(-3600.0);
    playlist(&mut r, &["a.mp3", "b.mp3"]);
    r.until("a", |e| pos(&e.out.ambient) > 0.5);
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    queue(&r, "x.mp3");
    let file = r.dir.path().join("b.mp3");
    r.tx.send(AudioCmd::AmbientJump(file)).unwrap();
    r.tick();
    let next = r.engine.sh.now_shared.read().upcoming.clone();
    let next: Vec<_> = next.iter().map(|u| (u.file.as_str(), u.queued)).collect();
    assert_eq!(now(&r).0, "b.mp3");
    let at = r.engine.sh.now_shared.read().position_ms;
    assert_eq!(at, 0, "b has not begun: not where a was");
    assert_eq!(next[..2], [("x.mp3", true), ("a.mp3", false)]);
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

/// Another source is chosen: `stream` for a station, otherwise the songs of a playlist.
fn choose(r: &mut Rig, source: &str, stream: Option<&str>, songs: &[&str]) {
    r.engine.sh.plan.write().source = source.into();
    r.engine.sh.plan.write().stream = stream.map(str::to_string);
    playlist(r, songs);
}

/// What waits in the user's queue belonged to the old source: the new one starts with its own
/// first song, and a station has no queue at all.
#[test]
fn the_queue_does_not_outlive_its_source() {
    // Nobody listens on this port.
    let station = Some("http://127.0.0.1:9/none");
    for preloaded in [false, true] {
        let mut r = Rig::new(-3600.0);
        r.until("a", plays("a.mp3"));
        queue(&r, "x.mp3");
        if preloaded {
            r.tx.send(AudioCmd::AmbientSeek(115_000)).unwrap();
            r.until("preloaded", |e| e.list.buffered.len() == 2);
        }
        choose(&mut r, "jazz", None, &["c.mp3", "d.mp3"]);
        r.until("c", plays("c.mp3"));
        assert!(
            r.engine.list.user_queue.is_empty(),
            "preloaded: {preloaded}"
        );
        r.tx.send(AudioCmd::AmbientSkip).unwrap();
        r.until("d", plays("d.mp3"));

        queue(&r, "x.mp3");
        choose(&mut r, "radio:none", station, &[]);
        r.tick();
        r.tick();
        assert!(r.engine.list.user_queue.is_empty(), "station");
        assert!(r.engine.sh.now_shared.read().upcoming.is_empty());
    }
}

/// A playlist whose only file is not there yet does not count as played to its end: its first
/// song plays as soon as it arrives, also without repeat.
#[test]
fn a_list_without_a_playable_song_waits_for_its_first() {
    let mut r = Rig::new(-3600.0);
    r.tx.send(AudioCmd::AmbientLoop(false)).unwrap();
    {
        let mut p = r.engine.sh.plan.write();
        p.source = "new".into();
        p.files = vec![r.dir.path().join("ambient.mp3")];
        p.version += 1;
    }
    for _ in 0..5 {
        r.tick();
    }
    assert!(!now(&r).1, "nothing was played, so nothing has ended");
    playlist(&mut r, &["x.mp3"]);
    r.until("x", plays("x.mp3"));
}

/// Not one song of the list can be played, e.g. the music folder is not there: the engine goes on
/// waiting, but it does not look at every file on every tick, and the player does not say that
/// music plays. With and without repeat.
#[test]
fn a_list_that_cannot_be_played_is_looked_at_rarely_and_not_shown_as_playing() {
    for looping in [false, true] {
        let mut r = Rig::new(-3600.0);
        r.tx.send(AudioCmd::AmbientLoop(looping)).unwrap();
        let gone = ["g1.mp3", "g2.mp3", "g3.mp3"].map(|n| r.dir.path().join("away").join(n));
        {
            let mut p = r.engine.sh.plan.write();
            p.source = "jazz".into();
            p.files = gone.to_vec();
            p.version += 1;
        }
        r.until("looked", |e| e.list.retry_at.is_some());
        let again = r.engine.list.retry_at;
        for _ in 0..5 {
            r.tick();
        }
        assert_eq!(r.engine.list.retry_at, again, "no further look so soon");
        let n = r.engine.sh.now_shared.read().clone();
        assert!(n.paused && n.file.is_empty(), "nothing plays: {looping}");
        assert!(!n.user_paused, "and nobody paused: it goes on by itself");
        // The folder is there: the music starts without anybody's help.
        std::fs::create_dir(r.dir.path().join("away")).unwrap();
        wav(&gone[1], 120.0);
        r.until("g2", plays("g2.mp3"));
        let n = r.engine.sh.now_shared.read().clone();
        assert!(!n.paused && r.engine.list.retry_at.is_none());
    }
}

/// While the list waits for a file, a song from the queue plays, and the player says so at once.
#[test]
fn a_queued_song_plays_while_the_list_has_nothing() {
    let mut r = Rig::new(-3600.0);
    {
        let mut p = r.engine.sh.plan.write();
        p.source = "jazz".into();
        p.files = vec![r.dir.path().join("away").join("g1.mp3")];
        p.version += 1;
    }
    r.until("looked", |e| e.list.retry_at.is_some());
    queue(&r, "x.mp3");
    r.until("x loaded", |e| !e.list.buffered.is_empty());
    let n = r.engine.sh.now_shared.read().clone();
    assert_eq!((n.file.as_str(), n.paused), ("x.mp3", false));
}

/// "End of this song" armed while nothing is loaded waits for the song that play starts.
#[test]
fn the_end_of_the_song_waits_for_a_song() {
    let mut r = Rig::cold(-3600.0, |_| {});
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("device open", up);
    r.tick();
    r.tx.send(AudioCmd::StopAfterCurrent(true)).unwrap();
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
    r.until("a", plays("a.mp3"));
    assert!(r.engine.sh.now_shared.read().stop_after_current);
    r.tx.send(AudioCmd::AmbientSeek(119_500)).unwrap();
    r.until("stopped at its end", |e| e.sh.now_shared.read().user_paused);
    assert!(!r.engine.sh.now_shared.read().stop_after_current);
}
