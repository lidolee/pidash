//! What the player remembers across a restart or update, next to the engine (`audio.rs`).
//!
//! - **Resume:** [`run_player_state`] stores source, track and position in the kv table (`resume`)
//!   every [`RESUME_EVERY`]; [`resume_command`] jumps back there at startup. What was paused stays
//!   paused ([`saved_pause`]).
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
        if np.user_paused != paused
            && db::try_kv_set(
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
        let resumable = !np.file.is_empty()
            && !np.source.is_empty()
            && crate::radio::name_of(&np.source).is_none();
        let moved = np.paused != was_paused
            || last_saved
                .as_ref()
                .is_none_or(|p| p.source != np.source || p.file != np.file);
        if resumable && since_save >= if moved { RESUME_MOVED } else { RESUME_EVERY } {
            was_paused = np.paused;
            since_save = Duration::ZERO;
            let p = ResumePoint {
                source: np.source.clone(),
                file: np.file.clone(),
                position_ms: np.position_ms,
            };
            if last_saved.as_ref() != Some(&p) {
                match serde_json::to_string(&p) {
                    Ok(js) => match db::try_kv_set(&state.db, RESUME_KEY, &js) {
                        Ok(()) => last_saved = Some(p),
                        Err(e) => tracing::warn!(error = %e, "Playback position not saved"),
                    },
                    Err(e) => tracing::warn!(error = %e, "Playback position not serialized"),
                }
            }
        }
    }
}

/// Was playback paused in the last run?
pub fn saved_pause(db: &db::Db) -> bool {
    db::kv_get(db, PAUSED_KEY).as_deref() == Some("1")
}

/// At startup: command to resume at the stored position, if it belongs to the active source and the
/// track is in the plan. Sent to the engine channel as an initial command, before the engine first
/// fills the sink.
pub fn resume_command(
    db: &db::Db,
    plan: &Arc<parking_lot::RwLock<crate::audio::AmbientPlan>>,
) -> Option<crate::audio::AudioCmd> {
    let js = db::try_kv_get(db, RESUME_KEY).ok()??;
    let p = serde_json::from_str::<ResumePoint>(&js).ok()?;
    let path = {
        let plan = plan.read();
        if plan.source != p.source {
            return None;
        }
        plan.files
            .iter()
            .find(|f| f.file_name().and_then(|s| s.to_str()) == Some(p.file.as_str()))
            .cloned()?
    };
    tracing::info!(source = %p.source, file = %p.file, position_ms = p.position_ms, "Resuming at the stored position");
    Some(crate::audio::AudioCmd::AmbientResume {
        file: path,
        position_ms: p.position_ms,
    })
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
