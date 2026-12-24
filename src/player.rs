//! Everything around the music player that runs next to the engine (`audio.rs`).
//!
//! - **Resume after a restart or update:** [`run_player_state`] stores source, track and position
//!   in the kv table (`resume`) every [`RESUME_EVERY`]; [`resume_command`] jumps back there at
//!   startup.
//! - **Recently played:** the same task writes every newly started track to `play_history`.
//! - **Sleep timer:** [`sleep_set`]; the engine fades out
//!   ([`crate::audio::AudioCmd::FadeOutPause`]) or stops after the current track.
//! - **Loudness leveling:** [`loudness_worker`] measures each library file once with ffmpeg
//!   `ebur128` (EBU R128, integrated loudness + peak). The engine levels during playback (gain +
//!   limiter, `audio::leveled`); the MP3s are not modified.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::db;
use crate::process::{self, RunOpts};
use crate::AppState;

// ------------------------------ Resume + history ------------------------------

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

// ------------------------------ Sleep timer -----------------------------------

/// Duration of the fade-out at the end of the sleep timer.
pub const SLEEP_FADE_SECS: u32 = 30;

/// kv key: end of the running minute timer (epoch seconds), empty = none.
const SLEEP_KEY: &str = "sleep_until";
/// A stored timer further in the past than this is meaningless (clock changed, off for a long
/// time).
const SLEEP_MAX_SECS: i64 = 12 * 3600;

/// State of the sleep timer (minutes; the engine handles "end of track").
#[derive(Debug, Default)]
struct SleepState {
    /// End (epoch seconds) of the running minute timer.
    until: Option<i64>,
}

static SLEEP: Mutex<SleepState> = Mutex::new(SleepState { until: None });
/// Generation: every new request makes older timer tasks ineffective.
static SLEEP_GEN: AtomicU64 = AtomicU64::new(0);

/// Sleep timer request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepCmd {
    Off,
    Minutes(u32),
    EndOfTrack,
}

/// State for the UI (fields in alphabetical order).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SleepStatus {
    pub end_of_track: bool,
    /// Seconds left on the minute timer.
    pub remaining_secs: Option<i64>,
}

pub fn sleep_status(state: &AppState) -> SleepStatus {
    let until = SLEEP.lock().until;
    SleepStatus {
        end_of_track: state.now_playing.read().stop_after_current,
        remaining_secs: until.map(|u| (u - db::now()).max(0)),
    }
}

/// Sets the sleep timer and returns the new state, taken from the request itself because the engine
/// adopts "end of track" only on its next tick.
pub fn sleep_set(state: &Arc<AppState>, cmd: SleepCmd) -> SleepStatus {
    let gen = SLEEP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    SLEEP.lock().until = None;
    remember_sleep(state, None);
    // A fade-out that is already running belongs to the old request: cancel it.
    state.audio.fade_cancel();
    let status = SleepStatus {
        end_of_track: cmd == SleepCmd::EndOfTrack,
        remaining_secs: match cmd {
            SleepCmd::Minutes(m) => Some(i64::from(m) * 60),
            _ => None,
        },
    };
    match cmd {
        SleepCmd::Off => state.audio.stop_after_current(false),
        SleepCmd::EndOfTrack => state.audio.stop_after_current(true),
        SleepCmd::Minutes(min) => {
            state.audio.stop_after_current(false);
            sleep_arm(state, gen, u64::from(min) * 60);
        }
    }
    status
}

fn remember_sleep(state: &AppState, until: Option<i64>) {
    let v = until.map(|u| u.to_string()).unwrap_or_default();
    db::kv_set(&state.db, SLEEP_KEY, &v);
}

fn sleep_arm(state: &Arc<AppState>, gen: u64, total: u64) {
    let until = db::now() + total as i64;
    SLEEP.lock().until = Some(until);
    remember_sleep(state, Some(until));
    let st = Arc::clone(state);
    tokio::spawn(async move {
        let fade = u64::from(SLEEP_FADE_SECS).min(total);
        tokio::time::sleep(Duration::from_secs(total - fade)).await;
        if SLEEP_GEN.load(Ordering::SeqCst) != gen {
            return;
        }
        st.audio.fade_out_pause(fade as u32);
        tokio::time::sleep(Duration::from_secs(fade)).await;
        if SLEEP_GEN.load(Ordering::SeqCst) == gen {
            SLEEP.lock().until = None;
            remember_sleep(&st, None);
            sleep_end(&st);
            st.notify_playlists_changed("sleep");
        }
    });
}

/// Time is up: the picture goes off too, not just the sound.
fn sleep_end(state: &Arc<AppState>) {
    if let Err(e) = crate::playback::stop_feed(state, None) {
        tracing::warn!(error = %e, "Sleep timer: could not stop the picture");
    }
    state.plugins.stop(state);
}

/// At startup: a timer set before the restart continues; if it has expired in the meantime, it
/// stays silent.
pub fn sleep_restore(state: &Arc<AppState>) {
    let Some(until) = db::kv_get(&state.db, SLEEP_KEY).and_then(|v| v.parse::<i64>().ok()) else {
        return;
    };
    let left = until - db::now();
    if left > 0 && left <= SLEEP_MAX_SECS {
        let gen = SLEEP_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        sleep_arm(state, gen, left as u64);
        return;
    }
    remember_sleep(state, None);
    if (-SLEEP_MAX_SECS..=0).contains(&left) {
        state.audio.ambient_pause(true);
        sleep_end(state);
    }
}

// ------------------------------ Loudness leveling -----------------------------

/// Reads integrated loudness (LUFS) and peak (dBFS) from the summary of ffmpeg `ebur128=peak=true`
/// (format checked with ffmpeg 7.1.5: "Summary:", followed by "I: … LUFS" and "Peak: … dBFS").
pub fn parse_ebur128(stderr: &str) -> Option<(f64, f64)> {
    let summary = &stderr[stderr.rfind("Summary:")?..];
    let mut lufs = None;
    let mut peak = None;
    for line in summary.lines() {
        let l = line.trim();
        if let Some(v) = l.strip_prefix("I:") {
            lufs = v
                .trim()
                .strip_suffix("LUFS")
                .and_then(|x| x.trim().parse::<f64>().ok());
        } else if let Some(v) = l.strip_prefix("Peak:") {
            peak = v
                .trim()
                .strip_suffix("dBFS")
                .and_then(|x| x.trim().parse::<f64>().ok());
        }
    }
    Some((lufs?, peak?))
}

/// Measures a file (at low priority, so that playback and downloads go first).
pub async fn measure_loudness(ffmpeg: &Path, file: &Path) -> Result<(f64, f64), String> {
    let mut cmd = tokio::process::Command::new("nice");
    cmd.arg("-n")
        .arg("19")
        .arg(ffmpeg)
        .args(["-hide_banner", "-nostats", "-i"])
        .arg(file)
        .args(["-af", "ebur128=peak=true:framelog=quiet", "-f", "null", "-"]);
    let out = process::run(
        cmd,
        RunOpts::new(Duration::from_secs(30 * 60)).max_output(256 * 1024),
    )
    .await
    .map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&out.stderr);
    match parse_ebur128(&err) {
        Some((l, p)) if l.is_finite() && p.is_finite() => Ok((l, p)),
        Some(_) => Err("silence (no measurement)".into()),
        None => Err("no ebur128 summary".into()),
    }
}

/// Library files without a measurement (yt_id), sorted.
pub fn unmeasured(names: &[String], measured: &HashMap<String, (f64, f64)>) -> Vec<String> {
    let mut v: Vec<String> = names
        .iter()
        .filter_map(|n| n.strip_suffix(".mp3"))
        .filter(|s| db::YtId::parse(s).is_ok() && !measured.contains_key(*s))
        .map(str::to_string)
        .collect();
    v.sort();
    v
}

/// Background task: measures new library files one after another and then rebuilds the plan (the
/// engine uses the gain from the next track on). Runs forever.
pub async fn loudness_worker(state: Arc<AppState>) {
    let media = crate::audio::media_dir();
    let lib = crate::library::library_dir(&media);
    let ffmpeg = crate::tools::Tools::from_env().ffmpeg();
    // Do not retry failed measurements in a loop (again after 6 h).
    let mut failed: HashMap<String, std::time::Instant> = HashMap::new();
    loop {
        // Reading the directory blocks: keep it off the async worker.
        let dir = lib.clone();
        let names: Vec<String> = tokio::task::spawn_blocking(move || {
            std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter_map(|e| e.file_name().to_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        let measured = db::try_loudness_all(&state.db).unwrap_or_default();
        failed.retain(|_, at| at.elapsed() < Duration::from_secs(6 * 3600));
        let next = unmeasured(&names, &measured)
            .into_iter()
            .find(|y| !failed.contains_key(y));
        let Some(yt) = next else {
            tokio::time::sleep(Duration::from_secs(60)).await;
            continue;
        };
        let file = lib.join(format!("{yt}.mp3"));
        match measure_loudness(&ffmpeg, &file).await {
            Ok((lufs, peak)) => {
                if let Err(e) = db::try_loudness_set(&state.db, &yt, lufs, peak, db::now()) {
                    tracing::warn!(error = %e, "Loudness not saved");
                } else {
                    tracing::info!(yt_id = %yt, lufs, peak, gain = crate::audio::loudness_gain(lufs), "Loudness measured");
                    if let Err(e) = crate::audio::try_rebuild_plan(&state.db, &state.plan) {
                        tracing::warn!(error = %e, "Plan not rebuilt after the loudness measurement");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(yt_id = %yt, error = %e, "Loudness could not be measured");
                failed.insert(yt, std::time::Instant::now());
            }
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Library path of a video if the file exists (for the queue).
pub fn library_file(yt_id: &str) -> Option<PathBuf> {
    let media = crate::audio::media_dir();
    crate::library::file_path(&media, &format!("{yt_id}.mp3")).filter(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The measurement runs the given ffmpeg at the lowest priority with exactly these arguments.
    #[tokio::test]
    async fn loudness_is_measured_with_these_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (tool, seen) = (dir.path().join("ffmpeg"), dir.path().join("seen"));
        let script = format!(
            "#!/bin/sh\necho \"$@\" > {}\necho 'Summary:' >&2\necho '    I:         -27.7 LUFS' >&2\necho '    Peak:      -23.5 dBFS' >&2\n",
            seen.display()
        );
        std::fs::write(&tool, script).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let measured = measure_loudness(&tool, Path::new("/music/a.mp3")).await;
        assert_eq!(measured, Ok((-27.7, -23.5)));
        assert_eq!(
            std::fs::read_to_string(seen).unwrap().trim(),
            "-hide_banner -nostats -i /music/a.mp3 -af ebur128=peak=true:framelog=quiet -f null -"
        );
    }

    #[test]
    fn ebur128_summary_is_read() {
        // Excerpt of real output (ffmpeg 7.1.5).
        let s = "[Parsed_ebur128_0 @ 0x7f] Summary:\n\n  Integrated loudness:\n    I:         -27.7 LUFS\n    Threshold: -37.7 LUFS\n\n  Loudness range:\n    LRA:         0.0 LU\n\n  True peak:\n    Peak:      -23.5 dBFS\n[out#0/null @ 0x55] video:0KiB";
        assert_eq!(parse_ebur128(s), Some((-27.7, -23.5)));
        assert_eq!(parse_ebur128("nothing here"), None);
        assert_eq!(
            parse_ebur128("Summary:\n I: -5 LUFS\n"),
            None,
            "peak is missing"
        );
    }

    /// A restart in the middle of the night: what was silent stays silent.
    #[tokio::test]
    async fn pause_and_expired_sleep_timer_survive_the_restart() {
        let mut a = crate::test_support::TestApp::new();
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

        let mut paused = |at: i64| {
            remember_sleep(&a.state, Some(db::now() + at));
            sleep_restore(&a.state);
            std::iter::from_fn(|| a.audio_rx.try_recv().ok())
                .any(|c| matches!(c, crate::audio::AudioCmd::AmbientPause(true)))
        };
        assert!(paused(-600), "expired in the meantime");
        assert!(!paused(-SLEEP_MAX_SECS - 60), "too long ago");
        assert!(!paused(SLEEP_MAX_SECS + 60), "clock was changed");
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

    #[test]
    fn unmeasured_files() {
        let names = vec![
            "bbbbbbbbbbb.mp3".to_string(),
            "aaaaaaaaaaa.mp3".to_string(),
            ".incoming".to_string(),
            "x.txt".to_string(),
        ];
        let mut m = HashMap::new();
        m.insert("bbbbbbbbbbb".to_string(), (-14.0, -1.0));
        assert_eq!(unmeasured(&names, &m), vec!["aaaaaaaaaaa".to_string()]);
    }
}
