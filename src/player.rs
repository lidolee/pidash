//! What the player remembers across a restart or update, next to the engine (`audio.rs`).
//!
//! - **Resume:** [`run_player_state`] stores source, track and position in the kv table (`resume`)
//!   every [`RESUME_EVERY`], and [`save_at_shutdown`] once more when the service is stopped;
//!   [`resume_command`] jumps back there at startup. What was paused stays paused
//!   ([`saved_pause`]).
//! - **Recently played:** the same task writes every newly started track to `play_history`.
//!
//! The sleep timer and the measuring of loudness are modules of their own.

mod loudness;
mod sleep;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use self::loudness::loudness_worker;
#[cfg(test)]
pub use self::loudness::parse_ebur128;
pub use self::sleep::{sleep_restore, sleep_set, sleep_status, SleepCmd, SleepTimer};
use crate::db;
use crate::AppState;

/// How often the position in the current track is stored.
pub const RESUME_EVERY: Duration = Duration::from_secs(60);
/// How soon after the last store when the track changes or playback is paused.
const RESUME_MOVED: Duration = Duration::from_secs(10);
/// Tick of the watcher (track changes for the history).
const WATCH_EVERY: Duration = Duration::from_secs(2);
/// kv key of the stored position.
pub const RESUME_KEY: &str = "resume";

/// kv key: paused? Without it, music would start by itself after a restart (nightly update, power
/// failure).
pub const PAUSED_KEY: &str = "ambient_paused";

/// Stored playback position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumePoint {
    pub source: String,
    pub file: String,
    pub position_ms: u64,
    /// Only if `file` is not a song of the playlist (it came from the user's queue, which does not
    /// outlive a restart): the song of the playlist that would have followed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

fn name_of(path: &Path) -> Option<&str> {
    path.file_name().and_then(|s| s.to_str())
}

/// What to store for this now-playing state; `None` if there is nothing to resume (no song, or a
/// station). `files` are those of the plan.
pub fn resume_point(np: &crate::audio::NowPlaying, files: &[PathBuf]) -> Option<ResumePoint> {
    if np.file.is_empty() || np.source.is_empty() || crate::radio::name_of(&np.source).is_some() {
        return None;
    }
    let planned = |name: &str| files.iter().any(|f| name_of(f) == Some(name));
    let mut follows = np.upcoming.iter().filter(|u| !u.queued && planned(&u.file));
    let next = follows.next().filter(|_| !planned(&np.file));
    Some(ResumePoint {
        source: np.source.clone(),
        file: np.file.clone(),
        position_ms: np.position_ms,
        next: next.map(|u| u.file.clone()),
    })
}

/// Stores `point`; an error is logged.
fn store_point(db: &db::Db, point: &ResumePoint) -> bool {
    let stored = serde_json::to_string(point)
        .map_err(|e| e.to_string())
        .and_then(|js| db::try_kv_set(db, RESUME_KEY, &js).map_err(|e| e.to_string()));
    if let Err(e) = &stored {
        tracing::warn!(error = %e, "Playback position not saved");
    }
    stored.is_ok()
}

/// The service is being stopped: stores where the song is and whether it is paused, instead of
/// what the watcher saw up to a minute ago. On the disk when this returns.
pub fn save_at_shutdown(state: &AppState) {
    let np = state.now_playing.read().clone();
    if let Some(point) = resume_point(&np, &state.plan.read().files) {
        store_point(&state.db, &point);
    }
    // Last and durable: the sync covers the position written before it.
    let paused = if np.user_paused { "1" } else { "0" };
    db::kv_set_durable(&state.db, PAUSED_KEY, paused);
}

/// What should the history do with this now-playing state? An entry (yt_id) only for a NEW track of
/// a playlist or the favorites that is currently playing (radio and local ambient do not count).
pub fn history_entry(
    source: &str,
    file: &str,
    paused: bool,
    last: Option<&(String, String)>,
) -> Option<String> {
    if paused || file.is_empty() || source.is_empty() || source == "local" {
        return None;
    }
    if crate::radio::name_of(source).is_some() {
        return None;
    }
    if last.is_some_and(|(s, f)| s == source && f == file) {
        return None;
    }
    let stem = Path::new(file).file_stem()?.to_str()?;
    db::YtId::parse(stem).ok().map(|y| y.as_str().to_string())
}

/// Background task: history + playback position. Runs forever (restarted by the supervisor).
pub async fn run_player_state(state: Arc<AppState>) {
    let mut tick = tokio::time::interval(WATCH_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Last track from the history: a restart that resumes the same track does not create a
    // duplicate entry.
    let mut last: Option<(String, String)> = db::try_history_recent(&state.db, 1)
        .ok()
        .and_then(|v| v.into_iter().next())
        .map(|h| (h.source, format!("{}.mp3", h.yt_id)));
    let mut last_saved: Option<ResumePoint> = None;
    let mut was_paused = false;
    let mut since_save = Duration::ZERO;
    let mut paused = saved_pause(&state.db);
    loop {
        tick.tick().await;
        since_save += WATCH_EVERY;
        let np = state.now_playing.read().clone();
        // Durable: after a power cut, what was silent stays silent.
        if np.user_paused != paused
            && db::try_kv_set_durable(
                &state.db,
                PAUSED_KEY,
                if np.user_paused { "1" } else { "0" },
            )
            .is_ok()
        {
            paused = np.user_paused;
        }
        if let Some(yt) = history_entry(&np.source, &np.file, np.paused, last.as_ref()) {
            if let Err(e) = db::try_history_add(&state.db, &yt, &np.source, db::now()) {
                tracing::warn!(error = %e, "History: entry not saved");
            }
            last = Some((np.source.clone(), np.file.clone()));
        }
        let moved = np.paused != was_paused
            || last_saved
                .as_ref()
                .is_none_or(|p| p.source != np.source || p.file != np.file);
        if since_save < if moved { RESUME_MOVED } else { RESUME_EVERY } {
            continue;
        }
        let Some(p) = resume_point(&np, &state.plan.read().files) else {
            continue;
        };
        was_paused = np.paused;
        since_save = Duration::ZERO;
        if last_saved.as_ref() != Some(&p) && store_point(&state.db, &p) {
            last_saved = Some(p);
        }
    }
}

/// Was playback paused in the last run?
pub fn saved_pause(db: &db::Db) -> bool {
    db::kv_get(db, PAUSED_KEY).as_deref() == Some("1")
}

/// Where the stored point continues in `files`: its song at its position, or, if that song is not
/// one of the playlist, the one that was to follow from its beginning.
fn resume_in(p: &ResumePoint, files: &[PathBuf]) -> Option<(PathBuf, u64)> {
    let planned = |name: &str| files.iter().find(|f| name_of(f) == Some(name)).cloned();
    let same = planned(&p.file).map(|f| (f, p.position_ms));
    same.or_else(|| Some((planned(p.next.as_deref()?)?, 0)))
}

/// At startup: command to resume at the stored position, if it belongs to the active source and the
/// track is in the plan ([`resume_in`]). Sent to the engine channel as an initial command, before
/// the engine first fills the sink.
pub fn resume_command(
    db: &db::Db,
    plan: &Arc<parking_lot::RwLock<crate::audio::AmbientPlan>>,
) -> Option<crate::audio::AudioCmd> {
    let js = db::try_kv_get(db, RESUME_KEY).ok()??;
    let p = serde_json::from_str::<ResumePoint>(&js).ok()?;
    let (file, position_ms) = {
        let plan = plan.read();
        if plan.source != p.source {
            return None;
        }
        resume_in(&p, &plan.files)?
    };
    tracing::info!(source = %p.source, file = %file.display(), position_ms, "Resuming at the stored position");
    Some(crate::audio::AudioCmd::AmbientResume { file, position_ms })
}

/// Library path of a video if the file exists (for the queue).
pub fn library_file(yt_id: &str) -> Option<PathBuf> {
    let media = crate::audio::media_dir();
    crate::library::file_path(&media, &format!("{yt_id}.mp3")).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A restart in the middle of the night: what was silent stays silent.
    #[tokio::test]
    async fn pause_survives_the_restart() {
        let a = crate::test_support::TestApp::new();
        assert!(!saved_pause(&a.state.db));
        a.state.now_playing.write().user_paused = true;
        let watch = tokio::spawn(run_player_state(a.state.clone()));
        for _ in 0..100 {
            if saved_pause(&a.state.db) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        watch.abort();
        assert!(saved_pause(&a.state.db));
    }

    /// Once a minute within a track, after 10 s on a track change or pause.
    #[tokio::test(start_paused = true)]
    async fn position_is_saved_rarely_but_soon_after_a_change() {
        let a = crate::test_support::TestApp::new();
        let set = |file: &str, ms: u64, paused: bool| {
            let mut np = a.state.now_playing.write();
            np.source = "jazz".into();
            np.file = file.into();
            np.position_ms = ms;
            np.paused = paused;
        };
        let saved = || {
            db::kv_get(&a.state.db, RESUME_KEY)
                .map(|js| serde_json::from_str::<ResumePoint>(&js).unwrap())
                .map(|p| (p.file, p.position_ms))
        };
        let wait = |s: u64| tokio::time::sleep(Duration::from_secs(s));
        set("aaaaaaaaaaa.mp3", 1, false);
        let watch = tokio::spawn(run_player_state(a.state.clone()));
        wait(11).await;
        let first = Some(("aaaaaaaaaaa.mp3".to_string(), 1));
        assert_eq!(saved(), first);
        set("aaaaaaaaaaa.mp3", 2, false);
        wait(45).await;
        assert_eq!(saved(), first, "rarely within a track");
        wait(20).await;
        assert_eq!(saved(), Some(("aaaaaaaaaaa.mp3".into(), 2)));
        set("aaaaaaaaaaa.mp3", 3, true);
        wait(13).await;
        assert_eq!(saved(), Some(("aaaaaaaaaaa.mp3".into(), 3)), "pause");
        set("bbbbbbbbbbb.mp3", 4, false);
        wait(13).await;
        assert_eq!(saved(), Some(("bbbbbbbbbbb.mp3".into(), 4)), "track change");
        watch.abort();
    }

    /// The plan of the playlist "jazz" with these songs.
    fn jazz(a: &crate::test_support::TestApp, songs: &[&str]) {
        let mut plan = a.state.plan.write();
        plan.source = "jazz".into();
        plan.files = songs.iter().map(|s| Path::new("/m").join(s)).collect();
    }

    /// What the start would tell the engine, as `(file name, position)`.
    fn resumed(a: &crate::test_support::TestApp, stored: Option<&str>) -> Option<(String, u64)> {
        if let Some(js) = stored {
            db::kv_set(&a.state.db, RESUME_KEY, js);
        }
        match resume_command(&a.state.db, &a.state.plan)? {
            crate::audio::AudioCmd::AmbientResume { file, position_ms } => {
                let name = file.file_name().unwrap().to_str().unwrap();
                assert_eq!(file, Path::new("/m").join(name), "the path of the plan");
                Some((name.to_string(), position_ms))
            }
            _ => panic!("not a resume"),
        }
    }

    #[test]
    fn the_start_resumes_only_what_the_plan_still_holds() {
        let a = crate::test_support::TestApp::new();
        jazz(
            &a,
            &["aaaaaaaaaaa.mp3", "bbbbbbbbbbb.mp3", "ccccccccccc.mp3"],
        );
        let b = Some(("bbbbbbbbbbb.mp3".to_string(), 42_000));
        let stored = r#"{"source":"jazz","file":"bbbbbbbbbbb.mp3","position_ms":42000}"#;
        assert_eq!(resumed(&a, None), None, "nothing stored");
        assert_eq!(resumed(&a, Some("{")), None, "not readable");
        assert_eq!(resumed(&a, Some(stored)), b);
        // The song was removed meanwhile, or another source is the active one.
        jazz(&a, &["aaaaaaaaaaa.mp3"]);
        assert_eq!(resumed(&a, None), None, "removed");
        jazz(&a, &["aaaaaaaaaaa.mp3", "bbbbbbbbbbb.mp3"]);
        a.state.plan.write().source = "rock".into();
        assert_eq!(resumed(&a, None), None, "another source");
    }

    /// The power went during a song from the user's queue, which is gone with it: the playlist
    /// goes on with the song that would have followed, from its beginning.
    #[test]
    fn the_start_after_a_queued_song_goes_on_with_the_playlist() {
        let a = crate::test_support::TestApp::new();
        jazz(
            &a,
            &["aaaaaaaaaaa.mp3", "bbbbbbbbbbb.mp3", "ccccccccccc.mp3"],
        );
        let stored = |next: &str| {
            format!(r#"{{"source":"jazz","file":"xxxxxxxxxxx.mp3","position_ms":42000{next}}}"#)
        };
        let after = |next: &str| resumed(&a, Some(&stored(next)));
        let c = Some(("ccccccccccc.mp3".to_string(), 0));
        assert_eq!(after(r#","next":"ccccccccccc.mp3""#), c);
        assert_eq!(after(r#","next":"ddddddddddd.mp3""#), None, "removed");
        assert_eq!(after(""), None, "nothing was to follow");
    }

    #[test]
    fn a_queued_song_is_stored_with_the_song_of_the_playlist_that_follows() {
        use crate::audio::{NowPlaying, UpNext};
        let a = crate::test_support::TestApp::new();
        jazz(
            &a,
            &["aaaaaaaaaaa.mp3", "bbbbbbbbbbb.mp3", "ccccccccccc.mp3"],
        );
        let up = |file: &str, queued| UpNext {
            file: file.into(),
            queued,
        };
        let playing = |file: &str| NowPlaying {
            source: "jazz".into(),
            file: file.into(),
            position_ms: 7,
            // Another queued song (preloaded ones do not say so), then the playlist.
            upcoming: vec![
                up("yyyyyyyyyyy.mp3", false),
                up("zzzzzzzzzzz.mp3", true),
                up("ccccccccccc.mp3", false),
                up("aaaaaaaaaaa.mp3", false),
            ],
            ..NowPlaying::default()
        };
        let files = a.state.plan.read().files.clone();
        let point = |file: &str| resume_point(&playing(file), &files).unwrap();
        assert_eq!(
            point("xxxxxxxxxxx.mp3").next.as_deref(),
            Some("ccccccccccc.mp3")
        );
        assert_eq!(
            point("bbbbbbbbbbb.mp3").next,
            None,
            "a song of the playlist"
        );
        let js = serde_json::to_string(&point("bbbbbbbbbbb.mp3")).unwrap();
        assert!(!js.contains("next"), "{js}");
        // Nothing to resume: no song, no source, or a station.
        let mut np = playing("");
        assert_eq!(resume_point(&np, &files), None);
        np = playing("SRF 1");
        np.source = "radio:srf1".into();
        assert_eq!(resume_point(&np, &files), None);
        np.source.clear();
        assert_eq!(resume_point(&np, &files), None);
    }

    /// An orderly stop (update, restart of the service) stores where the song is and whether it is
    /// paused, at once: the next start continues there, not up to a minute earlier.
    #[tokio::test]
    async fn a_shutdown_stores_the_position_and_the_pause() {
        let a = crate::test_support::TestApp::new();
        jazz(&a, &["aaaaaaaaaaa.mp3", "bbbbbbbbbbb.mp3"]);
        {
            let mut np = a.state.now_playing.write();
            np.source = "jazz".into();
            np.file = "bbbbbbbbbbb.mp3".into();
            np.position_ms = 93_500;
            np.user_paused = true;
        }
        save_at_shutdown(&a.state);
        let b = Some(("bbbbbbbbbbb.mp3".to_string(), 93_500));
        assert_eq!(resumed(&a, None), b);
        assert!(saved_pause(&a.state.db));
        // A station: the song stored before stays, as the watcher leaves it.
        a.state.now_playing.write().source = "radio:srf1".into();
        a.state.now_playing.write().user_paused = false;
        save_at_shutdown(&a.state);
        assert_eq!(resumed(&a, None), b);
        assert!(!saved_pause(&a.state.db));
    }

    #[test]
    fn history_only_for_a_new_track_of_a_playlist() {
        let last = ("jazz".to_string(), "aaaaaaaaaaa.mp3".to_string());
        assert_eq!(
            history_entry("jazz", "bbbbbbbbbbb.mp3", false, Some(&last)).as_deref(),
            Some("bbbbbbbbbbb")
        );
        assert_eq!(
            history_entry("jazz", "aaaaaaaaaaa.mp3", false, Some(&last)),
            None,
            "same track"
        );
        assert_eq!(
            history_entry("jazz", "bbbbbbbbbbb.mp3", true, None),
            None,
            "paused"
        );
        assert_eq!(history_entry("local", "ambient.mp3", false, None), None);
        assert_eq!(history_entry("radio:srf1", "SRF 1", false, None), None);
        assert_eq!(
            history_entry("favorites", "ccccccccccc.mp3", false, None).as_deref(),
            Some("ccccccccccc")
        );
    }
}
