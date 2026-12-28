//! After a restart in the paused state: the remembered song is only named, not loaded, until
//! someone presses play.

use super::playlist::{now, playlist, plays};
use super::*;

const SONGS: [&str; 5] = ["a.mp3", "b.mp3", "c.mp3", "d.mp3", "e.mp3"];
/// Where `c.mp3` was when the power went.
const AT_MS: u64 = 60_000;

/// The engine as it starts after a restart that found `c.mp3` paused at one minute.
fn restarted_paused(shuffle: bool) -> Rig {
    let mut r = Rig::cold(-3600.0, |_| {});
    r.engine.sh.plan.write().shuffle = shuffle;
    playlist(&mut r, &SONGS);
    let file = r.dir.path().join("c.mp3");
    let position_ms = AT_MS;
    r.tx.send(AudioCmd::AmbientResume { file, position_ms })
        .unwrap();
    r.tx.send(AudioCmd::AmbientPause(true)).unwrap();
    r.until("device open", up);
    r.tick();
    r
}

fn play(r: &mut Rig) {
    r.tx.send(AudioCmd::AmbientPause(false)).unwrap();
}

fn resumes_c_where_it_was(r: &mut Rig, case: &str) {
    play(r);
    r.until(case, |e| pos(&e.out.ambient) > 0.1);
    r.tick();
    assert_eq!(now(r).0, "c.mp3", "{case}");
    let at = pos(&r.engine.out.ambient);
    assert!(at >= AT_MS as f64 / 1000.0, "{case}: at {at} s");
}

#[test]
fn play_resumes_the_remembered_song() {
    for shuffle in [false, true] {
        let mut r = restarted_paused(shuffle);
        resumes_c_where_it_was(&mut r, "untouched");
    }
}

/// Switching shuffle while paused changes what follows, not the song that waits.
#[test]
fn shuffle_keeps_the_remembered_song() {
    for shuffle in [false, true] {
        let mut r = restarted_paused(shuffle);
        r.engine.sh.plan.write().shuffle = !shuffle;
        playlist(&mut r, &SONGS);
        r.tick();
        resumes_c_where_it_was(&mut r, &format!("shuffle was {shuffle}"));
    }
}

/// Reordering or removing other songs while paused: the song that waits stays the next one.
#[test]
fn a_reordered_list_keeps_the_remembered_song() {
    let orders: [&[&str]; 3] = [
        &["c.mp3", "a.mp3", "b.mp3", "d.mp3", "e.mp3"],
        &["a.mp3", "d.mp3", "e.mp3", "c.mp3", "b.mp3"],
        &["a.mp3", "c.mp3", "d.mp3", "e.mp3"],
    ];
    for shuffle in [false, true] {
        for order in orders {
            let mut r = restarted_paused(shuffle);
            playlist(&mut r, order);
            r.tick();
            resumes_c_where_it_was(&mut r, &format!("{order:?}, shuffle {shuffle}"));
        }
    }
}

/// The remembered song is removed while paused: the one after it plays, from its beginning.
#[test]
fn a_removed_remembered_song_gives_way_to_its_successor() {
    let mut r = restarted_paused(false);
    playlist(&mut r, &["a.mp3", "b.mp3", "d.mp3", "e.mp3"]);
    r.tick();
    play(&mut r);
    r.until("d", plays("d.mp3"));
    assert!(pos(&r.engine.out.ambient) < 5.0, "from the beginning");
}

/// "Next" skips the song that waits, as it would if that song were loaded.
#[test]
fn next_skips_the_remembered_song() {
    let mut r = restarted_paused(false);
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("d", plays("d.mp3"));
    assert!(!now(&r).1, "next also plays");
    assert!(pos(&r.engine.out.ambient) < 5.0, "from the beginning");
    // And only once.
    r.tx.send(AudioCmd::AmbientSkip).unwrap();
    r.until("e", plays("e.mp3"));
}

/// The player names the song and where it will continue before the first play.
#[test]
fn the_remembered_song_is_shown_while_paused() {
    let r = restarted_paused(false);
    let n = r.engine.sh.now_shared.read().clone();
    assert_eq!((n.source.as_str(), n.file.as_str()), ("p", "c.mp3"));
    assert_eq!((n.paused, n.position_ms), (true, AT_MS));
}
